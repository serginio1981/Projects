// Minimal scene of the mock runtime. It is NOT the edge runtime and does not simulate tissue:
// the block wobbles with an analytic function, a pinch with the retract tool drags nearby
// nodes, an armed resect/incise removes the tetrahedra around the pinch point (counting their
// volume) and the other tools add a measurement, a marker or a clip plane. The command table
// of contracts/specs/ws-protocol.md section 7.4 is implemented in its three groups, so the
// viewer can be driven end to end. Values here are for testing only.

import { createHash, randomUUID } from 'node:crypto';
import { tetBoundaryFaces } from '../../src/case/bundle.ts';
import type {
  Annotation,
  CommandRejectReason,
  GestureEvent,
  Hand,
  HandFrame,
  Measurement,
  Mode,
  PeripheralInputs,
  Plane,
  RiskEvent,
  RuntimeCommand,
  SceneStateData,
  ServerEventData,
  SessionUser,
  SupervisorReason,
  SupervisorState,
  Tool,
  Transform,
  Vec3,
  Warning,
} from '../../src/protocol/types.ts';
import type { MockBundle } from './bundle.ts';

export const MOCK_AUTHORIZED_USERS: SessionUser[] = [
  { user_id: 'operator-1', role: 'surgeon' },
  { user_id: 'operator-2', role: 'case_engineer' },
];

const DEFAULT_TRANSFORM: Transform = { translation: [0, 0.15, 0], rotation: [0, 0, 0, 1], scale: 1 };
const LOST: PeripheralInputs = { connected: false, clutch_pressed: false, stop_asserted: true, aux_pressed: false };
const PINCH_START_M = 0.02;
const PINCH_END_M = 0.035;
const HAND_TIMEOUT_MS = 250;
const RESECT_RADIUS_M = 0.005;
const INCISE_RADIUS_M = 0.0025;
const RETRACT_SIGMA_M = 0.008;

export interface MockSceneOptions {
  tickRateHz: number;
  peripheralTimeoutMs: number;
  auxLongPressMs: number;
  disarmAfterClutchReleasedMs: number;
}

interface Snapshot {
  tick: number;
  removed: Uint8Array;
  offsets: Float32Array;
  removedVolume: number;
  transform: Transform;
  clip: Plane | null;
  measurements: Measurement[];
  annotations: Annotation[];
}

interface PinchState {
  id: number;
  start: Vec3;
  last: Vec3;
  startedActing: boolean;
  frameId: number;
  tCapture: number;
}

function clone<T>(v: T): T {
  return JSON.parse(JSON.stringify(v)) as T;
}

function sub(a: Vec3, b: Vec3): Vec3 {
  return [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
}

function round6(v: number): number {
  return Math.round(v * 1e6) / 1e6;
}

export class MockScene {
  readonly bundle: MockBundle;
  readonly opts: MockSceneOptions;
  tick = 0;
  frame = 0;
  private startMs: number;
  private lastStepMs: number;
  mode: Mode = 'function';
  tool: Tool = 'navigate';
  toolArmed = false;
  playback = { playing: true, phase: 0, speed: 1 };
  sessionState: 'authorized' | 'active' = 'authorized';
  sessionId: string | null = null;
  identityConfirmed = false;
  operator: string | null = null;
  planBaseline = false;
  planFinal = false;
  private handover = false;
  peripheral: PeripheralInputs = { ...LOST };
  private lastPeripheralMs = Number.NEGATIVE_INFINITY;
  private hands: Hand[] = [];
  private handsMs = Number.NEGATIVE_INFINITY;
  private inputRef: { frame_id: number; t_capture_ns: number } | null = null;
  transform: Transform = clone(DEFAULT_TRANSFORM);
  clip: Plane | null = null;
  measurements: Measurement[] = [];
  annotations: Annotation[] = [];
  private nextMeasurementId = 1;
  private nextAnnotationId = 1;
  private nextRiskId = 1;
  private nextTakeId = 1;
  private nextGestureId = 1;
  pendingRisks: RiskEvent[] = [];
  recording: { active: boolean; take_id: number | null; label: string | null } = { active: false, take_id: null, label: null };
  private snapshots = new Map<'a' | 'b', Snapshot>();
  private undoStack: (() => void)[] = [];
  removed: Uint8Array;
  offsets: Float32Array;
  positions: Float32Array;
  removedVolume = 0;
  topologyVersion = 0;
  topology: Uint32Array;
  /** Set when the surface changed since the last call to takeTopologyChange(). */
  private topologyDirty = false;
  private pinch: PinchState | null = null;
  private gestureState: GestureEvent | null = null;
  private auxDownMs: number | null = null;
  private clutchReleasedMs: number | null = null;
  private supervisorState: SupervisorState = 'ready';
  private warningMap = new Map<string, Warning>();
  private events: ServerEventData[] = [];
  private commandsInSession = 0;
  stepTimeMs = 0;
  private readonly ymin: number;
  private readonly height: number;
  private readonly fixed: Uint8Array;

  constructor(bundle: MockBundle, opts: MockSceneOptions, nowMs: number) {
    this.bundle = bundle;
    this.opts = opts;
    this.startMs = nowMs;
    this.lastStepMs = nowMs;
    const tetCount = bundle.tets.length / 4;
    this.removed = new Uint8Array(tetCount);
    this.offsets = new Float32Array(bundle.nodes.length);
    this.positions = new Float32Array(bundle.nodes);
    this.topology = tetBoundaryFaces(bundle.tets);
    let ymin = Infinity;
    let ymax = -Infinity;
    for (let i = 1; i < bundle.nodes.length; i += 3) {
      ymin = Math.min(ymin, bundle.nodes[i] as number);
      ymax = Math.max(ymax, bundle.nodes[i] as number);
    }
    this.ymin = ymin;
    this.height = ymax - ymin;
    this.fixed = new Uint8Array(bundle.nodes.length / 3);
    for (const n of bundle.fixedNodes) this.fixed[n] = 1;
  }

  /** Runtime clock: nanoseconds since the mock started. */
  runtimeNs(nowMs: number): number {
    return Math.max(0, Math.round((nowMs - this.startMs) * 1e6));
  }

  get particleCount(): number {
    return this.bundle.nodes.length / 3;
  }

  get simActive(): boolean {
    return this.mode === 'rehearsal' && this.sessionState === 'active';
  }

  takeEvents(): ServerEventData[] {
    const e = this.events;
    this.events = [];
    return e;
  }

  takeTopologyChange(): boolean {
    const d = this.topologyDirty;
    this.topologyDirty = false;
    return d;
  }

  // ------------------------------------------------------------------------------------------
  // Inputs

  applyPeripheral(p: PeripheralInputs, nowMs: number): void {
    this.lastPeripheralMs = nowMs;
    const eff = p.connected ? { ...p } : { ...LOST };
    // Auxiliary pedal: the runtime, not the node, tells a short press from a long one.
    if (eff.aux_pressed && !this.peripheral.aux_pressed) this.auxDownMs = nowMs;
    if (!eff.aux_pressed && this.peripheral.aux_pressed && this.auxDownMs !== null) {
      const held = nowMs - this.auxDownMs;
      this.auxDownMs = null;
      if (held >= this.opts.auxLongPressMs) {
        if (this.tool === 'resect' || this.tool === 'incise') this.evaluateCommand({ name: 'arm_tool', params: { tool: this.tool } }, 'pedal', null);
      } else {
        const enabled = this.bundle.toolsEnabled as Tool[];
        const allowed = enabled.filter((t) => this.mode === 'rehearsal' || !['retract', 'resect', 'incise'].includes(t));
        const next = allowed[(allowed.indexOf(this.tool) + 1) % allowed.length] ?? 'navigate';
        this.evaluateCommand({ name: 'set_tool', params: { tool: next } }, 'pedal', null);
      }
    }
    this.peripheral = eff;
  }

  /** The controller connection closed: simulated peripheral lost and hands absent. */
  controllerGone(): void {
    this.lastPeripheralMs = Number.NEGATIVE_INFINITY;
    this.hands = [];
    this.handsMs = Number.NEGATIVE_INFINITY;
  }

  applyHandFrame(f: HandFrame, tCaptureRuntimeNs: number, nowMs: number): void {
    this.hands = f.hands.map((h) => clone(h));
    this.handsMs = nowMs;
    this.inputRef = { frame_id: f.frame_id, t_capture_ns: tCaptureRuntimeNs };
  }

  private currentHands(nowMs: number): Hand[] {
    return nowMs - this.handsMs <= HAND_TIMEOUT_MS ? this.hands : [];
  }

  // ------------------------------------------------------------------------------------------
  // Frames

  private toCase(p: Vec3): Vec3 {
    // Inverse of p_table = translation + rotate(rotation, scale x p_case); the mock never
    // rotates the model, so only translation and scale are undone.
    const t = this.transform.translation;
    const s = this.transform.scale;
    return [(p[0] - t[0]) / s, (p[1] - t[1]) / s, (p[2] - t[2]) / s];
  }

  private supervisor(nowMs: number): { state: SupervisorState; reasons: SupervisorReason[]; interaction: boolean } {
    const reasons: SupervisorReason[] = [];
    const p = this.peripheral;
    if (!p.connected) reasons.push('peripheral_lost');
    else if (p.stop_asserted) reasons.push('stop_asserted');
    const session = this.sessionState === 'active';
    if (session && p.connected && p.clutch_pressed && !p.stop_asserted && this.currentHands(nowMs).length === 0) reasons.push('tracking_lost');
    if (session && this.handover) reasons.push('operator_handover');
    let state: SupervisorState;
    if (!session) state = 'ready';
    else if (reasons.includes('peripheral_lost') || reasons.includes('stop_asserted')) state = 'stopped';
    else if (reasons.includes('tracking_lost') || reasons.includes('operator_handover')) state = 'paused';
    else state = 'active';
    const interaction = session && p.connected && p.clutch_pressed && !p.stop_asserted && state === 'active';
    return { state, reasons, interaction };
  }

  private disarm(cause: 'command' | 'tool_changed' | 'mode_changed' | 'stop_asserted' | 'peripheral_lost' | 'clutch_released_timeout' | 'operator_change' | 'reset' | 'session_end'): void {
    if (!this.toolArmed) return;
    this.toolArmed = false;
    if (this.tool === 'resect' || this.tool === 'incise') {
      this.events.push({ kind: 'tool_arming', tick: this.tick, tool: this.tool, armed: false, cause });
    }
  }

  /** Advances the scene to `nowMs`. */
  step(nowMs: number): void {
    const t0 = performance.now();
    const dtMs = Math.max(0, nowMs - this.lastStepMs);
    this.lastStepMs = nowMs;
    this.tick = Math.floor(((nowMs - this.startMs) * this.opts.tickRateHz) / 1000);
    if (nowMs - this.lastPeripheralMs > this.opts.peripheralTimeoutMs && this.peripheral.connected) {
      this.peripheral = { ...LOST };
      this.auxDownMs = null;
    }
    if (!this.peripheral.clutch_pressed) this.handover = false; // latched until the clutch is released
    const sup = this.supervisor(nowMs);
    if (sup.state !== this.supervisorState) {
      this.events.push({ kind: 'supervisor_transition', tick: this.tick, from: this.supervisorState, to: sup.state, reasons: [...sup.reasons] });
      if (sup.state === 'stopped') {
        this.disarm(this.peripheral.connected ? 'stop_asserted' : 'peripheral_lost');
        this.endPinch('cancelled');
      }
      if (sup.state === 'paused') this.endPinch('cancelled');
      this.supervisorState = sup.state;
    }
    // Clutch released for too long disarms the destructive tool.
    if (this.peripheral.clutch_pressed) this.clutchReleasedMs = null;
    else if (this.clutchReleasedMs === null) this.clutchReleasedMs = nowMs;
    if (this.toolArmed && this.clutchReleasedMs !== null && nowMs - this.clutchReleasedMs >= this.opts.disarmAfterClutchReleasedMs) {
      this.disarm('clutch_released_timeout');
    }

    const frozen = sup.state === 'stopped';
    if (!frozen && this.mode === 'function' && this.playback.playing) {
      const P = this.bundle.phaseCount;
      this.playback.phase = (this.playback.phase + (dtMs * this.playback.speed * P) / this.bundle.cycleDurationMs) % P;
      if (this.playback.phase >= P) this.playback.phase = 0;
    }
    this.handleGesture(nowMs, sup.interaction);
    if (!frozen) this.updateParticles(nowMs);
    this.updateWarnings(nowMs, sup.reasons);
    this.frame += 1;
    this.stepTimeMs = performance.now() - t0;
  }

  private pinchPoint(h: Hand): { pos: Vec3; aperture: number } {
    const a = h.joints[5] as Vec3;
    const b = h.joints[10] as Vec3;
    return {
      pos: [round6((a[0] + b[0]) / 2), round6((a[1] + b[1]) / 2), round6((a[2] + b[2]) / 2)],
      aperture: Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]),
    };
  }

  private endPinch(reason: 'released' | 'tracking_lost' | 'cancelled'): void {
    if (!this.pinch || !this.gestureState) {
      this.pinch = null;
      this.gestureState = null;
      return;
    }
    const g: GestureEvent = { ...this.gestureState, phase: 'end', tick: this.tick, end_reason: reason };
    this.events.push({ kind: 'gesture', gesture: g });
    if (reason === 'released' && this.pinch.startedActing && this.tool === 'measure') {
      const a = this.toCase(this.pinch.start);
      const b = this.toCase(this.pinch.last);
      const value = Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]) * 1000;
      const m: Measurement = {
        id: this.nextMeasurementId++,
        kind: 'distance',
        label: null,
        definition_id: 'free_distance',
        landmark_id: null,
        points: [a, b],
        value: round6(value),
        unit: 'mm',
        mode: this.mode,
        phase: this.playback.phase,
        topology_version: this.topologyVersion,
        tick: this.tick,
        stale: false,
      };
      this.measurements.push(m);
      this.undoStack.push(() => {
        this.measurements = this.measurements.filter((x) => x.id !== m.id);
      });
    }
    this.pinch = null;
    this.gestureState = null;
  }

  private handleGesture(nowMs: number, interaction: boolean): void {
    const right = this.currentHands(nowMs).find((h) => h.handedness === 'right');
    if (!right) {
      if (this.pinch) this.endPinch('tracking_lost');
      return;
    }
    const { pos, aperture } = this.pinchPoint(right);
    const ref = this.inputRef ?? { frame_id: 0, t_capture_ns: 0 };
    if (!this.pinch) {
      if (aperture >= PINCH_START_M) return;
      this.pinch = { id: this.nextGestureId++, start: pos, last: pos, startedActing: interaction, frameId: ref.frame_id, tCapture: ref.t_capture_ns };
      this.gestureState = {
        gesture_id: this.pinch.id,
        gesture: 'pinch',
        phase: 'start',
        hand: 'right',
        tick: this.tick,
        frame_id: ref.frame_id,
        t_capture_ns: ref.t_capture_ns,
        confidence: right.confidence,
        acting: interaction,
        position: pos,
        params: { aperture_m: round6(Math.min(1, aperture)), strength: round6(Math.max(0, Math.min(1, 1 - aperture / PINCH_END_M))) },
      };
      this.events.push({ kind: 'gesture', gesture: { ...this.gestureState } });
      if (interaction) this.onPinchStart(pos);
      return;
    }
    if (aperture > PINCH_END_M) {
      this.endPinch('released');
      return;
    }
    const prev = this.pinch.last;
    this.pinch.last = pos;
    if (this.gestureState) {
      this.gestureState = {
        ...this.gestureState,
        phase: 'update',
        tick: this.tick,
        frame_id: ref.frame_id,
        t_capture_ns: ref.t_capture_ns,
        acting: interaction,
        position: pos,
        params: { aperture_m: round6(Math.min(1, aperture)), strength: round6(Math.max(0, Math.min(1, 1 - aperture / PINCH_END_M))) },
      };
    }
    if (!interaction) return;
    if (this.tool === 'navigate') {
      const d = sub(pos, prev);
      const t = this.transform.translation;
      this.transform = {
        ...this.transform,
        translation: [
          round6(Math.max(-0.3, Math.min(0.3, t[0] + d[0]))),
          round6(Math.max(0.05, Math.min(0.5, t[1] + d[1]))),
          round6(Math.max(-0.3, Math.min(0.3, t[2] + d[2]))),
        ],
      };
    } else if (this.mode === 'rehearsal' && (this.tool === 'resect' || this.tool === 'incise') && this.toolArmed && this.pendingRisks.length === 0) {
      this.removeAround(this.toCase(pos), this.tool === 'resect' ? RESECT_RADIUS_M : INCISE_RADIUS_M);
    }
  }

  private onPinchStart(pos: Vec3): void {
    const c = this.toCase(pos);
    if (this.tool === 'annotate') {
      const a: Annotation = {
        id: this.nextAnnotationId,
        kind: 'marker',
        label: `Marker ${this.nextAnnotationId}`,
        text: null,
        position: c,
        points: [],
        mode: this.mode,
        phase: this.playback.phase,
        topology_version: this.topologyVersion,
        tick: this.tick,
        visible: true,
      };
      this.nextAnnotationId += 1;
      this.annotations.push(a);
      this.undoStack.push(() => {
        this.annotations = this.annotations.filter((x) => x.id !== a.id);
      });
    } else if (this.tool === 'clip') {
      const previous = this.clip;
      this.clip = { point: [round6(c[0]), round6(c[1]), round6(c[2])], normal: [0, 0, 1] };
      this.undoStack.push(() => {
        this.clip = previous;
      });
    }
  }

  private tetVolume(t: number): { v: number; c: Vec3 } {
    const n = this.bundle.nodes;
    const P = (k: number): Vec3 => {
      const i = this.bundle.tets[4 * t + k] as number;
      return [n[3 * i] as number, n[3 * i + 1] as number, n[3 * i + 2] as number];
    };
    const a = P(0);
    const u = sub(P(1), a);
    const v = sub(P(2), a);
    const w = sub(P(3), a);
    const det = (u[1] * v[2] - u[2] * v[1]) * w[0] + (u[2] * v[0] - u[0] * v[2]) * w[1] + (u[0] * v[1] - u[1] * v[0]) * w[2];
    const b = P(1);
    const c = P(2);
    const d = P(3);
    return { v: det / 6, c: [(a[0] + b[0] + c[0] + d[0]) / 4, (a[1] + b[1] + c[1] + d[1]) / 4, (a[2] + b[2] + c[2] + d[2]) / 4] };
  }

  private removeAround(center: Vec3, radius: number): void {
    const removedNow: number[] = [];
    let volume = 0;
    let violated: Vec3 | null = null;
    const hl = this.bundle.hardLimit;
    for (let t = 0; t < this.removed.length; t++) {
      if (this.removed[t]) continue;
      const { v, c } = this.tetVolume(t);
      if (Math.hypot(c[0] - center[0], c[1] - center[1], c[2] - center[2]) <= radius) {
        this.removed[t] = 1;
        removedNow.push(t);
        volume += v;
        if (!violated && Math.hypot(c[0] - hl.center[0], c[1] - hl.center[1], c[2] - hl.center[2]) <= hl.radius) violated = c;
      }
    }
    if (removedNow.length === 0) return;
    const mm3 = volume * 1e9;
    this.removedVolume += mm3;
    this.bumpTopology();
    this.undoStack.push(() => {
      for (const t of removedNow) this.removed[t] = 0;
      this.removedVolume = Math.max(0, this.removedVolume - mm3);
      this.bumpTopology();
    });
    if (violated && (this.tool === 'resect' || this.tool === 'incise')) {
      const risk: RiskEvent = {
        risk_id: this.nextRiskId++,
        kind: 'hard_limit_violated',
        severity: 'high',
        tick: this.tick,
        tool: this.tool,
        region: { center: [round6(violated[0]), round6(violated[1]), round6(violated[2])], radius_m: 0.005 },
        landmark_id: hl.id,
      };
      this.pendingRisks.push(risk);
      this.events.push({ kind: 'risk', action: 'raised', tick: this.tick, risk, acknowledged_by: null });
    }
  }

  private bumpTopology(): void {
    this.topology = tetBoundaryFaces(this.bundle.tets, (t) => this.removed[t] === 1);
    this.topologyVersion = (this.topologyVersion + 1) >>> 0;
    this.topologyDirty = true;
  }

  private updateParticles(nowMs: number): void {
    const n = this.bundle.nodes;
    const t = (nowMs - this.startMs) / 1000;
    const pinchCase = this.pinch && this.tool === 'retract' && this.mode === 'rehearsal' && this.supervisorState === 'active' && this.peripheral.clutch_pressed
      ? { start: this.toCase(this.pinch.start), now: this.toCase(this.pinch.last) }
      : null;
    for (let i = 0; i < n.length / 3; i++) {
      const x = n[3 * i] as number;
      const y = n[3 * i + 1] as number;
      const z = n[3 * i + 2] as number;
      if (pinchCase && !this.fixed[i]) {
        const d = Math.hypot(x - pinchCase.start[0], y - pinchCase.start[1], z - pinchCase.start[2]);
        const wgt = Math.exp(-(d * d) / (RETRACT_SIGMA_M * RETRACT_SIGMA_M));
        for (let k = 0; k < 3; k++) {
          const target = ((pinchCase.now[k] as number) - (pinchCase.start[k] as number)) * wgt;
          this.offsets[3 * i + k] = target;
        }
      } else {
        for (let k = 0; k < 3; k++) this.offsets[3 * i + k] = (this.offsets[3 * i + k] as number) * 0.9;
      }
      const h = this.height > 0 ? (y - this.ymin) / this.height : 0;
      const wobble = this.mode === 'rehearsal' ? 0.0012 * Math.sin(2 * Math.PI * 0.5 * t + 60 * x) * h : 0;
      this.positions[3 * i] = x + (this.offsets[3 * i] as number);
      this.positions[3 * i + 1] = y + wobble + (this.offsets[3 * i + 1] as number);
      this.positions[3 * i + 2] = z + (this.offsets[3 * i + 2] as number);
    }
  }

  private updateWarnings(nowMs: number, reasons: SupervisorReason[]): void {
    const active = new Map<string, Omit<Warning, 'since_tick'>>();
    if (reasons.includes('peripheral_lost')) {
      active.set('peripheral_lost:', { code: 'peripheral_lost', severity: 'critical', message: 'Peripheral lost: treated as stop asserted.', subject: null });
    }
    if (reasons.includes('stop_asserted')) {
      active.set('stop_asserted:', { code: 'stop_asserted', severity: 'critical', message: 'Stop asserted.', subject: null });
    }
    if (reasons.includes('tracking_lost')) {
      active.set('tracking_lost:', { code: 'tracking_lost', severity: 'warning', message: 'No tracked hand with the clutch pressed.', subject: null });
    }
    const right = this.currentHands(nowMs).find((h) => h.handedness === 'right');
    if (right && this.sessionState === 'active') {
      const a = this.toCase(this.pinchPoint(right).pos);
      for (const l of this.bundle.landmarks) {
        if (l.distance(a) <= l.margin) {
          active.set(`landmark_margin_violated:${l.id}`, {
            code: 'landmark_margin_violated',
            severity: 'warning',
            message: 'Tool action point within the uncertainty margin of a landmark.',
            subject: l.id,
          });
        }
      }
    }
    for (const [key, w] of this.warningMap) {
      if (!active.has(key)) {
        this.warningMap.delete(key);
        this.events.push({ kind: 'warning', action: 'cleared', warning: w });
      }
    }
    for (const [key, w] of active) {
      if (!this.warningMap.has(key)) {
        const full: Warning = { ...w, since_tick: this.tick };
        this.warningMap.set(key, full);
        this.events.push({ kind: 'warning', action: 'raised', warning: full });
      }
    }
  }

  // ------------------------------------------------------------------------------------------
  // Commands (ws-protocol section 7.4: case and session, supervisor, rest)

  evaluateCommand(cmd: RuntimeCommand, origin: 'ws' | 'pedal' | 'script' | 'local', refSeq: number | null): void {
    let reason: CommandRejectReason | null = null;
    let result: Extract<ServerEventData, { kind: 'command_result' }>['result'] = null;
    const session = this.sessionState === 'active';
    const sup = this.supervisorState;
    const blocked = sup === 'stopped' || sup === 'fault';
    // Group 1: case and session. The mock always has a case and a development permit.
    const needsNoSession = cmd.name === 'confirm_case_identity' || cmd.name === 'start_session';
    const preSession = needsNoSession || cmd.name === 'set_operator';
    if (needsNoSession && session) reason = 'session_active';
    else if (!preSession && !session) reason = 'no_session';
    // Group 2: supervisor.
    if (!reason) {
      const sf: Record<string, [boolean, boolean]> = {
        confirm_case_identity: [true, true],
        set_operator: [true, true],
        start_session: [true, false],
        end_session: [true, true],
        set_tool: [false, false],
        set_mode: [false, false],
        playback: [false, false],
        undo: [false, false],
        reset: [false, true],
        snapshot: [false, false],
        start_recording: [true, true],
        stop_recording: [true, true],
        disarm_tool: [true, true],
        acknowledge_risk: [true, true],
        submit_plan: [true, true],
      };
      if (cmd.name === 'arm_tool') {
        if (sup !== 'active' && sup !== 'degraded') reason = 'supervisor_blocked';
      } else if (blocked) {
        const [s, f] = sf[cmd.name] ?? [true, true];
        if ((sup === 'stopped' && !s) || (sup === 'fault' && !f)) reason = 'supervisor_blocked';
      }
    }
    // Group 3: the rest, and the effects.
    if (!reason) {
      const r = this.applyCommand(cmd, origin);
      if (typeof r === 'string') reason = r;
      else result = r;
    }
    if (session) this.commandsInSession += 1;
    this.events.push({
      kind: 'command_result',
      tick: this.tick,
      origin,
      ref_seq: refSeq,
      name: cmd.name,
      status: reason ? 'rejected' : 'applied',
      reason,
      result: reason ? null : result,
    });
  }

  private stateSha(): string {
    return createHash('sha256').update(new Uint8Array(this.positions.buffer.slice(0))).update(this.removed).digest('hex');
  }

  private applyCommand(cmd: RuntimeCommand, origin: string): CommandRejectReason | Extract<ServerEventData, { kind: 'command_result' }>['result'] {
    switch (cmd.name) {
      case 'confirm_case_identity': {
        const p = cmd.params;
        if (p.case_id !== this.bundle.caseId || p.case_version !== this.bundle.caseVersion || p.manifest_sha256 !== this.bundle.manifestSha256) {
          return 'case_mismatch';
        }
        this.identityConfirmed = true;
        return null;
      }
      case 'set_operator': {
        const user = cmd.params.user_id;
        if (!MOCK_AUTHORIZED_USERS.some((u) => u.user_id === user)) return 'unauthorized_user';
        if (user === this.operator) return null;
        const from = this.operator;
        this.operator = user;
        if (this.sessionState === 'active') {
          this.endPinch('cancelled');
          this.disarm('operator_change');
          this.handover = true;
        }
        this.events.push({ kind: 'operator_changed', tick: this.tick, from, to: user });
        return null;
      }
      case 'start_session': {
        if (!this.identityConfirmed) return 'identity_not_confirmed';
        if (!this.operator) return 'no_operator';
        this.resetScope('all');
        this.sessionState = 'active';
        this.sessionId = randomUUID();
        this.commandsInSession = 0;
        this.events.push({ kind: 'session', action: 'started', tick: this.tick, session_id: this.sessionId, reason: null });
        return { session_id: this.sessionId };
      }
      case 'end_session': {
        const sid = this.sessionId ?? randomUUID();
        this.endPinch('cancelled');
        this.disarm('session_end');
        this.recording = { active: false, take_id: null, label: null };
        this.sessionState = 'authorized';
        this.sessionId = null;
        this.identityConfirmed = false;
        this.operator = null;
        this.planBaseline = false;
        this.planFinal = false;
        this.handover = false;
        this.events.push({ kind: 'session', action: 'ended', tick: this.tick, session_id: sid, reason: 'completed' });
        return {
          session_id: sid,
          record_count: this.commandsInSession + 2,
          last_record_sha256: createHash('sha256').update(`mock-session-${sid}`).digest('hex'),
        };
      }
      case 'set_tool': {
        const tool = cmd.params.tool;
        if (!this.bundle.toolsEnabled.includes(tool)) return 'tool_not_enabled';
        if (['retract', 'resect', 'incise'].includes(tool) && this.mode !== 'rehearsal') return 'invalid_in_mode';
        this.endPinch('cancelled');
        this.disarm('tool_changed');
        this.tool = tool;
        return null;
      }
      case 'set_mode': {
        const mode = cmd.params.mode;
        if (mode === this.mode) return null;
        if (mode === 'rehearsal') {
          this.mode = 'rehearsal';
          this.playback.playing = false;
          this.playback.phase = this.bundle.restPhaseIndex;
        } else {
          this.endPinch('cancelled');
          this.disarm('mode_changed');
          if (['retract', 'resect', 'incise'].includes(this.tool)) this.tool = 'navigate';
          this.mode = 'function';
        }
        return null;
      }
      case 'playback': {
        if (this.mode !== 'function') return 'invalid_in_mode';
        const p = cmd.params;
        if (p.phase !== undefined && p.phase >= this.bundle.phaseCount) return 'out_of_range';
        if (p.playing !== undefined) this.playback.playing = p.playing;
        if (p.phase !== undefined) this.playback.phase = p.phase;
        if (p.speed !== undefined) this.playback.speed = p.speed;
        return null;
      }
      case 'undo': {
        const u = this.undoStack.pop();
        if (!u) return 'nothing_to_undo';
        u();
        for (const m of this.measurements) m.stale = true;
        return null;
      }
      case 'reset':
        this.resetScope(cmd.params.scope);
        return null;
      case 'snapshot': {
        const slot = cmd.params.slot;
        if (cmd.params.action === 'save') {
          this.snapshots.set(slot, {
            tick: this.tick,
            removed: new Uint8Array(this.removed),
            offsets: new Float32Array(this.offsets),
            removedVolume: this.removedVolume,
            transform: clone(this.transform),
            clip: clone(this.clip),
            measurements: clone(this.measurements),
            annotations: clone(this.annotations),
          });
          return { state_sha256: this.stateSha() };
        }
        const s = this.snapshots.get(slot);
        if (!s) return 'unknown_snapshot';
        this.removed.set(s.removed);
        this.offsets.set(s.offsets);
        this.removedVolume = s.removedVolume;
        this.transform = clone(s.transform);
        this.clip = clone(s.clip);
        this.measurements = clone(s.measurements);
        this.annotations = clone(s.annotations);
        this.disarm('command');
        this.bumpTopology();
        return null;
      }
      case 'start_recording': {
        if (this.recording.active) return 'already_recording';
        this.recording = { active: true, take_id: this.nextTakeId++, label: cmd.params.label };
        return { take_id: this.recording.take_id as number };
      }
      case 'stop_recording': {
        if (!this.recording.active || this.recording.take_id === null) return 'not_recording';
        const id = this.recording.take_id;
        this.recording = { active: false, take_id: null, label: null };
        return { take_id: id };
      }
      case 'arm_tool': {
        if (this.tool !== 'resect' && this.tool !== 'incise') return 'tool_not_destructive';
        if (cmd.params.tool !== this.tool) return 'tool_mismatch';
        if (!this.toolArmed) {
          this.toolArmed = true;
          this.events.push({ kind: 'tool_arming', tick: this.tick, tool: this.tool, armed: true, cause: origin === 'pedal' ? 'aux_long_press' : 'command' });
        }
        return null;
      }
      case 'disarm_tool':
        this.disarm('command');
        return null;
      case 'acknowledge_risk': {
        const i = this.pendingRisks.findIndex((r) => r.risk_id === cmd.params.risk_id);
        if (i < 0) return 'unknown_risk';
        const [risk] = this.pendingRisks.splice(i, 1);
        if (risk) this.events.push({ kind: 'risk', action: 'acknowledged', tick: this.tick, risk, acknowledged_by: this.operator });
        return null;
      }
      case 'submit_plan': {
        const stage = cmd.params.stage;
        if ((stage === 'baseline' && this.planBaseline) || (stage === 'final' && this.planFinal)) return 'already_submitted';
        if (stage === 'baseline') this.planBaseline = true;
        else this.planFinal = true;
        return null;
      }
    }
  }

  private resetScope(scope: 'view' | 'rehearsal' | 'all'): void {
    if (scope === 'view' || scope === 'all') {
      this.transform = clone(DEFAULT_TRANSFORM);
      this.clip = null;
    }
    if (scope === 'rehearsal' || scope === 'all') {
      const hadRemoved = this.removed.some((x) => x === 1);
      this.removed.fill(0);
      this.offsets.fill(0);
      this.removedVolume = 0;
      this.pendingRisks = [];
      this.disarm('reset');
      if (hadRemoved) this.bumpTopology();
    }
    if (scope === 'all') {
      this.measurements = [];
      this.annotations = [];
      this.tool = 'navigate';
      this.mode = 'function';
      this.playback = { playing: true, phase: 0, speed: 1 };
      this.undoStack = [];
    }
  }

  // ------------------------------------------------------------------------------------------

  sceneState(nowMs: number): SceneStateData {
    const sup = this.supervisor(nowMs);
    const session = this.sessionState === 'active';
    return {
      tick: this.tick,
      frame: this.frame,
      mode: this.mode,
      tool: this.tool,
      tool_armed: this.toolArmed && (this.tool === 'resect' || this.tool === 'incise'),
      playback: { playing: this.playback.playing, phase: this.playback.phase, speed: this.playback.speed, phase_count: this.bundle.phaseCount },
      supervisor: {
        state: this.supervisorState,
        reasons: sup.reasons,
        quality: 'high',
        configured_quality: 'high',
        interaction_enabled: sup.interaction && (this.supervisorState === 'active' || this.supervisorState === 'degraded'),
      },
      session: {
        state: this.sessionState,
        session_id: session ? this.sessionId : null,
        ticket_id: null,
        authorized_users: clone(MOCK_AUTHORIZED_USERS),
        scope_note: 'Mock runtime: development permit without a rehearsal ticket.',
        case_identity_confirmed: this.identityConfirmed,
        operator: this.operator,
        plan_baseline_submitted: session && this.planBaseline,
        plan_final_submitted: session && this.planFinal,
      },
      peripheral: { ...this.peripheral },
      hands: clone(this.currentHands(nowMs)),
      gestures: this.gestureState ? [clone(this.gestureState)] : [],
      model_transform: clone(this.transform),
      clip_plane: clone(this.clip),
      measurements: clone(this.measurements),
      annotations: clone(this.annotations),
      sim: {
        active: this.simActive,
        particle_count: this.particleCount,
        tet_count: this.removed.length,
        removed_tet_count: this.removed.reduce((a, b) => a + b, 0),
        topology_version: this.topologyVersion,
        removed_volume_mm3: round6(this.removedVolume),
        dt_ms: 1000 / this.opts.tickRateHz,
        step_time_ms: round6(this.stepTimeMs),
        substeps: 1,
        grab_count: this.pinch && this.tool === 'retract' && sup.interaction ? 1 : 0,
      },
      warnings: [...this.warningMap.values()].map((w) => clone(w)),
      pending_risks: clone(this.pendingRisks),
      recording: { ...this.recording },
      history: {
        can_undo: this.undoStack.length > 0,
        snapshots: [...this.snapshots.entries()].map(([slot, s]) => ({ slot, tick: s.tick, removed_volume_mm3: round6(s.removedVolume) })),
      },
      input_ref: this.inputRef ? { ...this.inputRef } : null,
    };
  }
}
