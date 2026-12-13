// Viewer orchestrator: connection, scene store, case loading, rendering loop, virtual hands,
// simulated peripheral, input-script player and the DOM panels of index.html.

import handPoses from '../../contracts/vectors/hand-poses.json';
import { CaseBundleError } from './case/bundle.ts';
import { loadCase, type LoadedCase } from './case/loader.ts';
import { poseLibraryFromVector, type HandPoseVector, type PoseLibrary } from './hands/model.ts';
import { CompiledScript, ScriptError, validateScript, type TimedEvent } from './hands/script-player.ts';
import { VirtualHands } from './hands/virtual-hands.ts';
import { InputControls, KEY_BINDINGS } from './input/controls.ts';
import { RuntimeConnection, type ConnectionStatus } from './net/connection.ts';
import { latencyReportProblem, sceneStateProblem } from './protocol/guards.ts';
import { cmd, failSafePeripheral, performanceClockNs, skippedPlan } from './protocol/messages.ts';
import {
  TOOLS,
  isDestructiveTool,
  type ConnectionRole,
  type Hand,
  type PeripheralInputs,
  type Plan,
  type RuntimeCommand,
  type SceneStateData,
  type ServerEventData,
  type ServerMessage,
} from './protocol/types.ts';
import { QuiltPreview } from './render/quilt.ts';
import { SceneView } from './render/scene.ts';
import { SceneStore } from './state/store.ts';
import { peripheralRows, toolIndicator } from './ui/hud.ts';
import { getLang, setLang, t, type Lang, type MessageKey } from './ui/i18n.ts';

const SCRIPT_EXAMPLES = import.meta.glob('../../contracts/examples/valid/input-script/*.json', { eager: true, import: 'default' }) as Record<string, unknown>;

export interface AppConfig {
  wsUrl: string;
  caseBaseUrl: string;
  role: ConnectionRole;
  handRateHz: number;
  lang: Lang;
}

export function configFromLocation(loc: Location): AppConfig {
  const q = new URLSearchParams(loc.search);
  const rate = Number(q.get('hand_rate') ?? '60');
  const lang = q.get('lang') === 'en' ? 'en' : 'es';
  return {
    wsUrl: `${loc.protocol === 'https:' ? 'wss' : 'ws'}://${loc.host}/ws/v1`,
    caseBaseUrl: '',
    role: q.get('role') === 'observer' ? 'observer' : 'controller',
    handRateHz: Number.isFinite(rate) ? Math.min(200, Math.max(1, rate)) : 60,
    lang,
  };
}

function el<T extends HTMLElement = HTMLElement>(id: string): T {
  const e = document.getElementById(id);
  if (!e) throw new Error(`missing element #${id}`);
  return e as T;
}

function setText(e: HTMLElement, s: string): void {
  if (e.textContent !== s) e.textContent = s;
}

interface ScriptRun {
  compiled: CompiledScript;
  k: number;
  t0: number;
  tPrev: number;
  timer: ReturnType<typeof setInterval>;
}

export class App {
  readonly cfg: AppConfig;
  readonly store = new SceneStore();
  readonly conn: RuntimeConnection;
  readonly view: SceneView;
  readonly quilt: QuiltPreview;
  readonly hands: VirtualHands;
  readonly controls: InputControls;
  private readonly lib: PoseLibrary;
  private status: ConnectionStatus = { state: 'stopped' };
  private frameId = 0;
  private handTimer: ReturnType<typeof setInterval> | null = null;
  private periphTimer: ReturnType<typeof setInterval> | null = null;
  private scriptPeripheral: PeripheralInputs | null = null;
  private script: ScriptRun | null = null;
  private loaded: LoadedCase | null = null;
  /** manifest_sha256 of the case in `loaded` (the geometry on screen). */
  private loadedSha: string | null = null;
  private loadingSha: string | null = null;
  private caseMessage = '';
  private identityShownFor: string | null = null;
  private scene: SceneStateData | null = null;
  private sceneAtMs = 0;
  private lastHud = 0;
  private planStage: 'baseline' | 'final' = 'baseline';
  private eventLines: string[] = [];
  private handFramesSent = 0;
  private peripheralSent = 0;
  private consoleOperator = '';
  private lastSessionState: string | null = null;
  /** Server messages dropped by the structural checks, and exceptions caught in the loop. */
  private clientErrors = 0;
  private readonly loggedClientErrors = new Set<string>();

  constructor(cfg: AppConfig) {
    this.cfg = cfg;
    setLang(cfg.lang);
    this.lib = poseLibraryFromVector(handPoses as unknown as HandPoseVector);
    this.hands = new VirtualHands(this.lib);
    this.view = new SceneView(el('viewport'));
    this.quilt = new QuiltPreview(el<HTMLCanvasElement>('quilt-canvas'), el<HTMLCanvasElement>('observer-canvas'));
    this.controls = new InputControls(this.hands, this.view, el('viewport'), {
      onPeripheralChange: () => this.sendPeripheral(),
      onHelp: () => this.openDialog('help-dialog'),
      onStateChange: () => undefined,
    });
    this.conn = new RuntimeConnection({
      url: cfg.wsUrl,
      role: cfg.role,
      events: {
        onStatus: (s) => this.onStatus(s),
        onMessage: (m) => this.onMessage(m),
        onBinary: (b) => this.store.onBinary(b),
        onProtocolError: (d) => this.logEvent(`protocol: ${d}`),
      },
    });
  }

  start(): void {
    this.buildStaticUi();
    this.applyI18n();
    this.controls.attach();
    window.addEventListener('resize', () => this.view.resize());
    new ResizeObserver(() => this.view.resize()).observe(el('viewport'));
    this.conn.start();
    // The next frame is requested first, so an exception in one frame never stops the loop
    // (the HUD and the disconnect banner keep updating).
    const loop = (): void => {
      requestAnimationFrame(loop);
      try {
        this.frame();
      } catch (e) {
        this.clientError('frame', e);
      }
    };
    requestAnimationFrame(loop);
    (window as unknown as Record<string, unknown>).__starkpelDebug = {
      snapshot: () => ({
        status: this.status.state,
        role: this.conn.hello?.granted_role ?? null,
        tick: this.scene?.tick ?? null,
        caseLoaded: this.loaded !== null,
        handFramesSent: this.handFramesSent,
        peripheralSent: this.peripheralSent,
        quiltRects: this.quilt.layout?.rectsTopLeft ?? null,
        quiltSize: this.quilt.layout ? [this.quilt.layout.width, this.quilt.layout.height] : null,
        counters: { ...this.store.counters },
        clientErrors: this.clientErrors,
        caseMessage: this.caseMessage,
        surfaces: this.view.surfaceCount,
        simVisible: this.view.simVisible,
        clip: this.view.clipState(),
      }),
      // Test hooks: the e2e tests hide the case model to prove that its pixels are drawn.
      surfaceScreenRect: () => this.view.surfaceScreenRect(),
      setModelVisible: (v: boolean) => {
        this.view.model.visible = v;
      },
    };
  }

  // ------------------------------------------------------------------------------------------
  // Connection

  private get isController(): boolean {
    return this.status.state === 'ready' && this.conn.hello?.granted_role === 'controller';
  }

  private onStatus(s: ConnectionStatus): void {
    const wasReady = this.status.state === 'ready';
    this.status = s;
    if (s.state === 'ready') {
      this.store.onHello(s.hello);
      this.scene = null;
      this.quilt.setViewSet(s.hello.display.view_set);
      this.updateObserverRange();
      const c = s.hello.case;
      el('synthetic-badge').hidden = !(c && c.synthetic);
      el('unsigned-badge').hidden = !(c && !c.signature_verified);
      this.startInputTimers();
      if (c && this.loadingSha !== c.manifest_sha256) void this.loadCase(c.manifest_sha256);
      else if (!c) {
        this.loadingSha = null;
        this.clearCase();
        this.caseMessage = t('case.none');
      }
      this.logEvent(`hello: ${s.hello.server.name} ${s.hello.server.version}, role ${s.hello.granted_role}`);
    } else if (wasReady) {
      this.store.onDisconnect();
      this.stopInputTimers();
      this.stopScript('disconnected');
      this.logEvent('disconnected');
    }
    this.refreshButtons();
  }

  /** Counts a dropped message or a caught exception; each distinct one is logged once. */
  private clientError(where: string, e: unknown): void {
    this.clientErrors += 1;
    const line = `${where}: ${e instanceof Error ? e.message : String(e)}`;
    if (this.loggedClientErrors.size < 50 && !this.loggedClientErrors.has(line)) {
      this.loggedClientErrors.add(line);
      this.logEvent(`not processed — ${line}`);
    }
  }

  private onMessage(m: ServerMessage): void {
    try {
      switch (m.type) {
        case 'scene_state': {
          const problem = sceneStateProblem(m.data);
          if (problem) this.clientError('scene_state dropped', problem);
          else this.store.onSceneState(m.seq, m.data);
          break;
        }
        case 'latency_report': {
          const problem = latencyReportProblem(m.data);
          if (problem) this.clientError('latency_report dropped', problem);
          else this.store.onLatencyReport(m.data);
          break;
        }
        case 'event':
          this.onEvent(m.data);
          break;
        case 'error':
          this.logEvent(`error ${m.data.code}${m.data.fatal ? ' (fatal)' : ''}: ${m.data.message}`);
          break;
        default:
          break;
      }
    } catch (e) {
      this.clientError(m.type, e);
    }
  }

  private onEvent(e: ServerEventData): void {
    switch (e.kind) {
      case 'command_result': {
        const s = `${e.name}: ${e.status}${e.reason ? ` (${e.reason})` : ''}`;
        setText(el('last-result'), s);
        this.logEvent(`command ${s}`);
        break;
      }
      case 'gesture':
        if (e.gesture.phase !== 'update') this.logEvent(`gesture ${e.gesture.gesture} ${e.gesture.phase} (${e.gesture.hand})`);
        break;
      case 'supervisor_transition':
        this.logEvent(`supervisor ${e.from} → ${e.to} [${e.reasons.join(', ')}]`);
        break;
      case 'warning':
        this.logEvent(`warning ${e.action}: ${e.warning.code}${e.warning.subject ? ` (${e.warning.subject})` : ''}`);
        break;
      case 'risk':
        this.logEvent(`risk ${e.action}: ${e.risk.kind} #${e.risk.risk_id}`);
        break;
      case 'session':
        this.logEvent(`session ${e.action}${e.reason ? ` (${e.reason})` : ''}`);
        break;
      case 'operator_changed':
        this.logEvent(`operator ${e.from ?? '—'} → ${e.to}`);
        break;
      case 'tool_arming':
        this.logEvent(`${e.tool} ${e.armed ? 'armed' : 'disarmed'} (${e.cause})`);
        break;
    }
  }

  private logEvent(line: string): void {
    const ts = new Date().toISOString().slice(11, 23);
    this.eventLines.unshift(`${ts} ${line}`);
    if (this.eventLines.length > 60) this.eventLines.length = 60;
    const ol = el('events');
    const li = document.createElement('li');
    li.textContent = this.eventLines[0] as string;
    ol.prepend(li);
    while (ol.children.length > 60) ol.lastElementChild?.remove();
  }

  private sendCommand(c: RuntimeCommand): void {
    if (!this.isController) return;
    this.conn.send((m) => m.command(c));
  }

  // ------------------------------------------------------------------------------------------
  // Inputs

  private effectivePeripheral(): PeripheralInputs {
    return failSafePeripheral(this.scriptPeripheral ?? this.controls.peripheral);
  }

  private sendPeripheral(): void {
    const h = this.conn.hello;
    if (!this.isController || !h?.inputs.peripheral_state_accepted) return;
    const p = this.effectivePeripheral();
    if (this.conn.send((m) => m.peripheralState(p))) this.peripheralSent += 1;
  }

  private sendHands(hands: Hand[]): void {
    const h = this.conn.hello;
    if (!this.isController || !h?.inputs.hand_frames_accepted) return;
    this.frameId += 1;
    const frame = { frame_id: this.frameId, t_capture_ns: performanceClockNs(), source: 'sim.ws', hands };
    if (this.conn.send((m) => m.handFrame(frame))) this.handFramesSent += 1;
  }

  private startInputTimers(): void {
    this.stopInputTimers();
    const h = this.conn.hello;
    if (!h || h.granted_role !== 'controller') return;
    if (h.inputs.peripheral_state_accepted) {
      // Repeat at least every peripheral_timeout_ms / 5 (ws-protocol section 7.3).
      const every = Math.max(10, Math.floor(h.inputs.peripheral_timeout_ms / 5));
      this.sendPeripheral();
      this.periphTimer = setInterval(() => this.sendPeripheral(), every);
    }
    if (h.inputs.hand_frames_accepted) {
      this.handTimer = setInterval(() => {
        if (!this.script) this.sendHands(this.hands.sample(performance.now()));
      }, 1000 / this.cfg.handRateHz);
    }
  }

  private stopInputTimers(): void {
    if (this.handTimer) clearInterval(this.handTimer);
    if (this.periphTimer) clearInterval(this.periphTimer);
    this.handTimer = null;
    this.periphTimer = null;
  }

  // ------------------------------------------------------------------------------------------
  // Case

  /** Removes the drawn case: nothing of a previous case stays on screen under a new identity. */
  private clearCase(): void {
    this.loaded = null;
    this.loadedSha = null;
    this.view.setCase(null);
  }

  private async loadCase(sha: string): Promise<void> {
    this.loadingSha = sha;
    this.caseMessage = t('case.loading');
    if (this.loadedSha !== sha) this.clearCase();
    try {
      const c = await loadCase({ baseUrl: this.cfg.caseBaseUrl, expectedManifestSha256: sha });
      if (this.loadingSha !== sha) return;
      this.loaded = c;
      this.loadedSha = sha;
      this.view.setCase(c.geometry);
      this.caseMessage = c.hashesChecked ? t('case.loaded') : `${t('case.loaded')} — ${t('case.hashes_unchecked')}`;
      this.logEvent(`case loaded: ${c.manifest.title} v${c.manifest.case_version} (${c.blobBytes} blob bytes)`);
    } catch (e) {
      if (this.loadingSha !== sha) return;
      const msg = e instanceof CaseBundleError ? `${e.code}: ${e.message}` : String(e);
      this.caseMessage = t('case.error', { msg });
      this.loadingSha = null;
      this.clearCase();
      this.logEvent(`case error: ${msg}`);
    }
  }

  // ------------------------------------------------------------------------------------------
  // Script player

  private playScript(doc: unknown): void {
    this.stopScript(null);
    let compiled: CompiledScript;
    try {
      compiled = new CompiledScript(validateScript(doc), this.lib);
    } catch (e) {
      setText(el('script-status'), t('script.error', { msg: e instanceof ScriptError ? e.message : String(e) }));
      return;
    }
    if (!this.isController) return;
    this.controls.enabled = false;
    this.controls.releaseHeld();
    // Initial peripheral of a script (specs/input-script.md section 4): connected, clutch,
    // stop and auxiliary released.
    this.scriptPeripheral = { connected: true, clutch_pressed: false, stop_asserted: false, aux_pressed: false };
    const t0 = performance.now();
    const run: ScriptRun = { compiled, k: 0, t0, tPrev: -1, timer: setInterval(() => this.scriptTick(), 1000 / compiled.frameRateHz) };
    this.script = run;
    this.scriptTick();
  }

  private scriptTick(): void {
    const run = this.script;
    if (!run) return;
    const c = run.compiled;
    const elapsed = performance.now() - run.t0;
    const tNow = Math.min(elapsed, c.durationMs);
    for (const ev of c.eventsBetween(run.tPrev, tNow)) this.applyScriptEvent(ev);
    run.tPrev = tNow;
    while (run.k < c.frameCount && c.frameTimeMs(run.k) <= elapsed) {
      this.sendHands(c.handsAtFrame(run.k));
      run.k += 1;
    }
    setText(el('script-status'), t('script.playing', { k: run.k, n: c.frameCount }));
    if (run.k >= c.frameCount && tNow >= c.durationMs) this.stopScript('done');
  }

  private applyScriptEvent(ev: TimedEvent): void {
    if (ev.kind === 'peripheral') {
      this.scriptPeripheral = { ...ev.inputs };
      this.sendPeripheral();
    } else if (ev.kind === 'command') {
      this.sendCommand(ev.command);
    } else {
      const c = this.conn.hello?.case;
      if (c) this.sendCommand(cmd.confirmCaseIdentity(c.case_id, c.case_version, c.manifest_sha256));
      const user = this.scene?.session.authorized_users[ev.operator_index];
      if (user) this.sendCommand(cmd.setOperator(user.user_id));
      this.sendCommand(cmd.startSession());
    }
  }

  private stopScript(reason: 'done' | 'disconnected' | 'user' | null): void {
    const run = this.script;
    if (!run) return;
    clearInterval(run.timer);
    this.script = null;
    // The peripheral keeps its last state when the script ends (specs/input-script.md).
    if (this.scriptPeripheral) this.controls.peripheral = { ...this.scriptPeripheral };
    this.scriptPeripheral = null;
    this.controls.enabled = true;
    if (reason) setText(el('script-status'), reason === 'done' ? t('script.done') : t('script.idle'));
  }

  // ------------------------------------------------------------------------------------------
  // Frame loop

  private frame(): void {
    const now = performance.now();
    const taken = this.store.takeScene();
    if (taken) {
      this.scene = taken.scene;
      this.sceneAtMs = now;
    }
    const s = this.status.state === 'ready' ? this.scene : null;
    let phase = s?.playback.phase ?? 0;
    const c = this.conn.hello?.case;
    if (s && c && s.mode === 'function' && s.playback.playing && s.supervisor.state !== 'stopped' && c.cycle_duration_ms > 0) {
      const dt = Math.min(200, now - this.sceneAtMs);
      phase = (phase + (dt * s.playback.speed * s.playback.phase_count) / c.cycle_duration_ms) % s.playback.phase_count;
    }
    const sending = this.isController && !!this.conn.hello?.inputs.hand_frames_accepted && !this.script;
    this.view.update({ scene: s, phase, sim: this.store.simGeometry, ghostHands: sending ? this.hands.sample(now) : [] });
    this.view.render();
    if (!el('quilt-box').hidden) this.quilt.render(this.view.scene);
    if (now - this.lastHud > 200) {
      this.lastHud = now;
      this.refreshHud(now);
    }
  }

  // ------------------------------------------------------------------------------------------
  // DOM

  private buildStaticUi(): void {
    const tools = el('tool-buttons');
    for (const tool of TOOLS) {
      const b = document.createElement('button');
      b.type = 'button';
      b.dataset.cmd = 'set_tool';
      b.dataset.tool = tool;
      b.dataset.i18n = `tool.${tool}`;
      b.addEventListener('click', () => this.sendCommand(cmd.setTool(tool)));
      tools.appendChild(b);
    }
    const snaps = el('snapshot-buttons');
    for (const slot of ['a', 'b'] as const) {
      for (const action of ['save', 'restore'] as const) {
        const b = document.createElement('button');
        b.type = 'button';
        b.dataset.cmd = 'snapshot';
        b.dataset.i18nKey = action === 'save' ? 'palette.snapshot_save' : 'palette.snapshot_restore';
        b.dataset.slot = slot.toUpperCase();
        b.addEventListener('click', () => this.sendCommand(cmd.snapshot(action, slot)));
        snaps.appendChild(b);
      }
    }
    el('mode-function').addEventListener('click', () => this.sendCommand(cmd.setMode('function')));
    el('mode-rehearsal').addEventListener('click', () => this.sendCommand(cmd.setMode('rehearsal')));
    el('play-toggle').addEventListener('click', () => this.sendCommand(cmd.playback({ playing: !(this.scene?.playback.playing ?? false) })));
    el<HTMLInputElement>('phase-input').addEventListener('change', (e) => {
      const v = Math.floor(Number((e.target as HTMLInputElement).value));
      if (Number.isInteger(v) && v >= 0) this.sendCommand(cmd.playback({ phase: v }));
    });
    el<HTMLSelectElement>('speed-select').addEventListener('change', (e) => {
      this.sendCommand(cmd.playback({ speed: Number((e.target as HTMLSelectElement).value) }));
    });
    el('undo').addEventListener('click', () => this.sendCommand(cmd.undo()));
    el('reset-view').addEventListener('click', () => this.sendCommand(cmd.reset('view')));
    el('reset-rehearsal').addEventListener('click', () => this.sendCommand(cmd.reset('rehearsal')));
    el('reset-all').addEventListener('click', () => this.sendCommand(cmd.reset('all')));
    el('record-start').addEventListener('click', () => this.sendCommand(cmd.startRecording(el<HTMLInputElement>('record-label').value)));
    el('record-stop').addEventListener('click', () => this.sendCommand(cmd.stopRecording()));

    el('identity-open').addEventListener('click', () => this.openIdentity());
    el('identity-later').addEventListener('click', () => el<HTMLDialogElement>('identity-dialog').close());
    el('identity-confirm').addEventListener('click', () => {
      const c = this.conn.hello?.case;
      if (c) this.sendCommand(cmd.confirmCaseIdentity(c.case_id, c.case_version, c.manifest_sha256));
      el<HTMLDialogElement>('identity-dialog').close();
    });
    el<HTMLSelectElement>('operator-select').addEventListener('change', (e) => {
      this.consoleOperator = (e.target as HTMLSelectElement).value;
    });
    el('operator-set').addEventListener('click', () => {
      const u = el<HTMLSelectElement>('operator-select').value;
      if (u) this.sendCommand(cmd.setOperator(u));
    });
    el('session-start').addEventListener('click', () => this.sendCommand(cmd.startSession()));
    el('session-end').addEventListener('click', () => this.sendCommand(cmd.endSession()));
    el('arm-tool').addEventListener('click', () => {
      const tool = this.scene?.tool;
      if (tool && isDestructiveTool(tool)) this.sendCommand(cmd.armTool(tool));
    });
    el('disarm-tool').addEventListener('click', () => this.sendCommand(cmd.disarmTool()));
    el('plan-baseline').addEventListener('click', () => this.openPlan('baseline'));
    el('plan-final').addEventListener('click', () => this.openPlan('final'));
    el('plan-cancel').addEventListener('click', () => el<HTMLDialogElement>('plan-dialog').close());
    el('plan-skip').addEventListener('click', () => {
      this.sendCommand(cmd.submitPlan(this.planStage, skippedPlan()));
      el<HTMLDialogElement>('plan-dialog').close();
    });
    el<HTMLFormElement>('plan-form').addEventListener('submit', (e) => {
      e.preventDefault();
      const f = new FormData(e.target as HTMLFormElement);
      const num = (k: string): number | null => {
        const v = String(f.get(k) ?? '').trim();
        return v === '' ? null : Number(v);
      };
      const plan: Plan = {
        skipped: false,
        approach: String(f.get('approach') ?? ''),
        depth_mm: num('depth_mm'),
        length_mm: num('length_mm'),
        width_mm: num('width_mm'),
        changed: this.planStage === 'final' ? f.get('changed') === 'on' : null,
      };
      this.sendCommand(cmd.submitPlan(this.planStage, plan));
      el<HTMLDialogElement>('plan-dialog').close();
    });

    const examples = el<HTMLSelectElement>('script-select');
    for (const path of Object.keys(SCRIPT_EXAMPLES).sort()) {
      const o = document.createElement('option');
      o.value = path;
      o.textContent = path.split('/').pop() ?? path;
      examples.appendChild(o);
    }
    el('script-play').addEventListener('click', () => {
      const file = el<HTMLInputElement>('script-file').files?.[0];
      if (file) {
        void file.text().then((txt) => {
          try {
            this.playScript(JSON.parse(txt));
          } catch (e) {
            setText(el('script-status'), t('script.error', { msg: String(e) }));
          }
        });
      } else {
        this.playScript(SCRIPT_EXAMPLES[examples.value]);
      }
    });
    el('script-stop').addEventListener('click', () => this.stopScript('user'));

    el<HTMLInputElement>('quilt-enable').addEventListener('change', (e) => {
      el('quilt-box').hidden = !(e.target as HTMLInputElement).checked;
    });
    el<HTMLInputElement>('observer-angle').addEventListener('input', (e) => {
      this.quilt.setObserverAngle(Number((e.target as HTMLInputElement).value));
      this.updateObserverLabel();
    });

    el('help-button').addEventListener('click', () => this.openDialog('help-dialog'));
    el('help-close').addEventListener('click', () => el<HTMLDialogElement>('help-dialog').close());
    const lang = el<HTMLSelectElement>('lang-select');
    lang.value = getLang();
    lang.addEventListener('change', () => {
      setLang(lang.value === 'en' ? 'en' : 'es');
      this.applyI18n();
      this.refreshHud(performance.now());
    });
  }

  private applyI18n(): void {
    document.documentElement.lang = getLang();
    document.title = t('app.title');
    for (const e of document.querySelectorAll<HTMLElement>('[data-i18n]')) e.textContent = t(e.dataset.i18n as MessageKey);
    for (const e of document.querySelectorAll<HTMLElement>('[data-i18n-aria]')) e.setAttribute('aria-label', t(e.dataset.i18nAria as MessageKey));
    for (const e of document.querySelectorAll<HTMLElement>('[data-i18n-key]')) e.textContent = t(e.dataset.i18nKey as MessageKey, { slot: e.dataset.slot ?? '' });
    const table = el('help-table');
    table.replaceChildren();
    for (const b of KEY_BINDINGS) {
      const tr = document.createElement('tr');
      const k = document.createElement('th');
      k.scope = 'row';
      k.textContent = b.keys;
      const d = document.createElement('td');
      d.textContent = getLang() === 'en' ? b.en : b.es;
      tr.append(k, d);
      table.appendChild(tr);
    }
    el('plan-h').textContent = t(this.planStage === 'baseline' ? 'plan.title_baseline' : 'plan.title_final');
    this.updateObserverLabel();
  }

  private openDialog(id: string): void {
    const d = el<HTMLDialogElement>(id);
    if (!d.open) d.showModal();
  }

  private openIdentity(): void {
    const c = this.conn.hello?.case;
    const dl = el('identity-fields');
    dl.replaceChildren();
    if (c) {
      const rows: [MessageKey, string][] = [
        ['identity.case_title', c.title],
        ['identity.case_id', c.case_id],
        ['identity.version', String(c.case_version)],
        ['identity.hash', c.manifest_sha256],
        ['identity.signature', c.signature_verified ? t('yes') : t('no')],
      ];
      if (c.synthetic) rows.push(['banner.synthetic', t('yes')]);
      for (const [k, v] of rows) {
        const dt = document.createElement('dt');
        dt.textContent = t(k);
        const dd = document.createElement('dd');
        dd.textContent = v;
        if (k === 'identity.hash') dd.className = 'mono';
        dl.append(dt, dd);
      }
    } else {
      const p = document.createElement('dd');
      p.textContent = t('case.none');
      dl.append(p);
    }
    (el('identity-confirm') as HTMLButtonElement).disabled = !this.isController || !c;
    this.openDialog('identity-dialog');
  }

  private openPlan(stage: 'baseline' | 'final'): void {
    this.planStage = stage;
    el<HTMLFormElement>('plan-form').reset();
    el('plan-changed-field').hidden = stage !== 'final';
    el('plan-h').textContent = t(stage === 'baseline' ? 'plan.title_baseline' : 'plan.title_final');
    this.openDialog('plan-dialog');
  }

  private updateObserverRange(): void {
    const vs = this.conn.hello?.display.view_set;
    const r = el<HTMLInputElement>('observer-angle');
    if (vs) {
      const half = vs.params.view_cone_rad / 2;
      r.min = String(-half);
      r.max = String(half);
      r.value = '0';
      this.quilt.setObserverAngle(0);
      setText(el('quilt-info'), vs.quilt ? `${vs.quilt.params.columns} × ${vs.quilt.params.rows}, ${vs.views.length} / ${vs.quilt.params.width_px} × ${vs.quilt.params.height_px} px` : t('quilt.none'));
    }
    this.updateObserverLabel();
  }

  private updateObserverLabel(): void {
    const vs = this.quilt.viewSet;
    const out = el('observer-view');
    if (!vs) {
      setText(out, '—');
      return;
    }
    const deg = (Number(el<HTMLInputElement>('observer-angle').value) * 180) / Math.PI;
    setText(out, `${deg.toFixed(1)}° — ${t('quilt.view', { i: this.quilt.observerView, n: vs.views.length })}`);
  }

  private refreshButtons(): void {
    const ctl = this.isController;
    for (const b of document.querySelectorAll<HTMLButtonElement>('button[data-cmd]')) {
      if (b.id === 'identity-confirm') continue;
      b.disabled = !ctl;
    }
    (el('script-play') as HTMLButtonElement).disabled = !ctl;
    const s = this.scene;
    if (ctl && s) {
      (el('arm-tool') as HTMLButtonElement).disabled = !isDestructiveTool(s.tool) || s.tool_armed;
      (el('disarm-tool') as HTMLButtonElement).disabled = !s.tool_armed;
    }
  }

  private refreshHud(now: number): void {
    const s = this.status.state === 'ready' ? this.scene : null;
    const st = this.status;
    // Connection status and the disconnect banner.
    const conn = el('conn-status');
    const banner = el('disconnect-banner');
    if (st.state === 'ready') {
      setText(conn, `${t('conn.ready')} — ${t('conn.role', { role: st.hello.granted_role })}`);
      banner.hidden = st.hello.granted_role === 'controller' || this.cfg.role === 'observer';
      if (!banner.hidden) setText(banner, t('conn.observer'));
      banner.classList.toggle('info', true);
    } else {
      banner.classList.toggle('info', false);
      banner.hidden = false;
      const text =
        st.state === 'connecting' ? t('conn.connecting', { n: st.attempt + 1 })
          : st.state === 'handshake' ? t('conn.handshake')
            : st.state === 'waiting' ? t('conn.waiting', { s: Math.max(0, (st.retryAtMs - now) / 1000).toFixed(1), n: st.attempt + 1 })
              : t('conn.stopped');
      setText(conn, text);
      setText(banner, text);
    }

    // Permanent tool and arming indicator (brief section 9.3): always visible in the top bar.
    const ti = toolIndicator(s);
    const toolEl = el('tool-indicator');
    setText(toolEl, ti.text);
    toolEl.classList.toggle('armed', ti.armed);
    toolEl.classList.toggle('destructive', ti.destructive && !ti.armed);

    // Key/value list.
    const lat = this.store.latency;
    const stage = (name: string): string => {
      const x = lat?.stages.find((g) => g.stage === name);
      return x ? `${(x.p95_us / 1000).toFixed(2)} ms` : '—';
    };
    const sendsPeripheral = this.isController && !!this.conn.hello?.inputs.peripheral_state_accepted;
    const onOff = (b: boolean): string => (b ? t('hud.on') : t('hud.off'));
    const rows: [MessageKey, string, string?][] = [];
    rows.push(['hud.supervisor', s ? s.supervisor.state : '—', s ? `sup-${s.supervisor.state}` : undefined]);
    rows.push(['hud.reasons', s && s.supervisor.reasons.length ? s.supervisor.reasons.join(', ') : '—']);
    rows.push(['hud.mode', s ? (s.mode === 'function' ? t('palette.function') : t('palette.rehearsal')) : '—']);
    rows.push(['hud.tool', s ? `${t(`tool.${s.tool}` as MessageKey)}${isDestructiveTool(s.tool) ? ` (${s.tool_armed ? t('hud.armed') : t('hud.disarmed')})` : ''}` : '—', s?.tool_armed ? 'armed-text' : undefined]);
    rows.push(['hud.interaction', s ? onOff(s.supervisor.interaction_enabled) : '—']);
    // Effective peripheral as the runtime reports it; what this page sends is a separate row.
    rows.push(...peripheralRows(s, sendsPeripheral ? this.effectivePeripheral() : null));
    rows.push(['hud.rtt', this.conn.rttMs === null ? '—' : `${this.conn.rttMs.toFixed(1)} ms`]);
    rows.push(['hud.runtime_p95', stage('ingress_to_frame_emit')]);
    rows.push(['hud.capture_p95', stage('capture_to_frame_emit')]);
    if (s?.input_ref) {
      // input_ref.t_capture_ns is on the runtime clock, not comparable with this page's clock:
      // show the last applied frame_id against the last one sent instead.
      rows.push(['hud.input_age', `${s.input_ref.frame_id} / ${this.frameId}`]);
    }
    rows.push(['hud.tick', s ? `${s.tick} / ${s.frame}` : '—']);
    rows.push(['hud.phase', s ? `${s.playback.phase.toFixed(2)} / ${s.playback.phase_count}${s.playback.playing ? ' ▸' : ''}` : '—']);
    rows.push(['hud.sim', s ? `${s.sim.active ? t('hud.on') : t('hud.off')} — ${s.sim.particle_count} / ${s.sim.tet_count - s.sim.removed_tet_count} tet, v${s.sim.topology_version}` : '—']);
    rows.push(['hud.removed', s ? `${s.sim.removed_volume_mm3.toFixed(1)} mm³` : '—']);
    const k = this.store.counters;
    rows.push(['hud.frames', `${k.sceneStatesReceived} / ${k.sceneStatesSuperseded + k.sceneStatesStale}`]);
    if (this.clientErrors > 0) rows.push(['hud.client_errors', String(this.clientErrors), 'bad']);
    rows.push(['hud.session', s ? `${s.session.state}${s.session.case_identity_confirmed ? '' : ` — ${t('identity.pending')}`}` : '—']);
    rows.push(['hud.operator', s?.session.operator ?? '—']);
    rows.push(['hud.recording', s?.recording.active ? `#${s.recording.take_id} ${s.recording.label ?? ''}` : '—']);
    const handsInfo = this.conn.hello && !this.conn.hello.inputs.hand_frames_accepted
      ? t('hud.hands_off')
      : `${t('hud.active_hand', { hand: t(this.controls.activeHand === 'right' ? 'hand.right' : 'hand.left') })}, ${this.hands.pose(this.controls.activeHand)}, y ${this.controls.height.toFixed(3)} m`;
    rows.push(['hud.hands', handsInfo]);
    rows.push(['hud.case', this.caseMessage || '—']);
    const dl = el('hud');
    const html: HTMLElement[] = [];
    for (const [key, value, cls] of rows) {
      const dt = document.createElement('dt');
      dt.textContent = t(key as MessageKey);
      const dd = document.createElement('dd');
      dd.textContent = value;
      if (cls) dd.className = cls;
      html.push(dt, dd);
    }
    const sig = html.map((h) => `${h.className}|${h.textContent}`).join('\n');
    if (dl.dataset.sig !== sig) {
      dl.replaceChildren(...html);
      dl.dataset.sig = sig;
    }

    // Warnings and risks.
    const wl = el('warnings');
    const wsig = JSON.stringify(s?.warnings ?? []);
    if (wl.dataset.sig !== wsig) {
      wl.dataset.sig = wsig;
      wl.replaceChildren();
      for (const w of s?.warnings ?? []) {
        const li = document.createElement('li');
        li.className = `sev-${w.severity}`;
        li.textContent = `${w.code}${w.subject ? ` (${w.subject})` : ''}: ${w.message}`;
        wl.appendChild(li);
      }
      if (!s || s.warnings.length === 0) {
        const li = document.createElement('li');
        li.className = 'muted';
        li.textContent = t('hud.no_warnings');
        wl.appendChild(li);
      }
    }
    const rl = el('risks');
    const rsig = JSON.stringify([s?.pending_risks ?? [], this.isController, getLang()]);
    if (rl.dataset.sig !== rsig) {
      rl.dataset.sig = rsig;
      rl.replaceChildren();
      for (const r of s?.pending_risks ?? []) {
        const li = document.createElement('li');
        li.className = `sev-${r.severity === 'high' ? 'critical' : 'warning'}`;
        li.textContent = `#${r.risk_id} ${r.kind}${r.landmark_id ? ` (${r.landmark_id})` : ''} `;
        const b = document.createElement('button');
        b.type = 'button';
        b.textContent = t('hud.acknowledge', { id: r.risk_id });
        b.disabled = !this.isController;
        b.addEventListener('click', () => this.sendCommand(cmd.acknowledgeRisk(r.risk_id)));
        li.appendChild(b);
        rl.appendChild(li);
      }
    }

    // Facilitator console details.
    if (s) {
      const sel = el<HTMLSelectElement>('operator-select');
      const users = s.session.authorized_users.map((u) => `${u.user_id}|${u.role}`).join(',');
      if (sel.dataset.sig !== users) {
        sel.dataset.sig = users;
        sel.replaceChildren();
        for (const u of s.session.authorized_users) {
          const o = document.createElement('option');
          o.value = u.user_id;
          o.textContent = `${u.user_id} (${u.role})`;
          sel.appendChild(o);
        }
        if (this.consoleOperator) sel.value = this.consoleOperator;
      }
      setText(el('identity-state'), s.session.case_identity_confirmed ? t('identity.confirmed') : t('identity.pending'));
      const plan = `${t('console.plan_baseline')}: ${s.session.plan_baseline_submitted ? t('console.submitted') : '—'}; ${t('console.plan_final')}: ${s.session.plan_final_submitted ? t('console.submitted') : '—'}`;
      setText(el('plan-state'), plan);
      setText(el('play-toggle'), s.playback.playing ? t('palette.pause') : t('palette.play'));
      el<HTMLInputElement>('phase-input').max = String(Math.max(0, s.playback.phase_count - 1));
      el('mode-function').setAttribute('aria-pressed', String(s.mode === 'function'));
      el('mode-rehearsal').setAttribute('aria-pressed', String(s.mode === 'rehearsal'));
      for (const b of el('tool-buttons').querySelectorAll<HTMLButtonElement>('button')) b.setAttribute('aria-pressed', String(b.dataset.tool === s.tool));
      // Identity confirmation screen before the session (controller only): once per runtime
      // boot and case, and again after every session end, because end_session clears the
      // confirmation (ws-protocol section 7.4 and contract decision 10).
      if (this.lastSessionState === 'active' && s.session.state !== 'active') this.identityShownFor = null;
      this.lastSessionState = s.session.state;
      const c = this.conn.hello?.case;
      const key = c ? `${this.conn.hello?.runtime_boot_id}:${c.manifest_sha256}` : null;
      if (this.isController && c && key && s.session.state !== 'active' && !s.session.case_identity_confirmed && this.identityShownFor !== key) {
        this.identityShownFor = key;
        this.openIdentity();
      }
    }
    if (!this.script) {
      const ss = el('script-status');
      if (!ss.textContent) setText(ss, t('script.idle'));
    }
    this.refreshButtons();
  }
}
