// Mock runtime server: HTTP endpoints and the WebSocket protocol of contracts/specs/ws-protocol.md
// over the minimal scene of scene.ts. Every text message received is checked with strict JSON
// parsing and ajv (ws-client-message); the result is kept in `received` so tests can assert on
// what the viewer really sent. Every message sent can be kept in `sent` (recordSent option) so
// tests can validate it against ws-server-message. For development and tests only.

import { randomUUID } from 'node:crypto';
import { readFile, stat } from 'node:fs/promises';
import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import type { AddressInfo, Socket } from 'node:net';
import { extname, resolve, sep } from 'node:path';
import { WebSocketServer, type RawData, type WebSocket } from 'ws';
import { encodeParticlePositions, encodeSurfaceTopology } from '../../src/protocol/binary.ts';
import { isPlainObject, parseStrictJsonBytes, StrictJsonError } from '../../src/protocol/strict-json.ts';
import type {
  ConnectionRole,
  HandFrame,
  LatencyStage,
  LatencyStageSummary,
  PeripheralInputs,
  RuntimeCommand,
  ServerErrorCode,
  ServerHelloData,
  ServerMessage,
  ViewSetDescription,
} from '../../src/protocol/types.ts';
import { loadSchemas, readContractJson, type SchemaValidator } from '../contracts.ts';
import { buildMockBundle, type MockBundle } from './bundle.ts';
import { MockScene } from './scene.ts';

export const MOCK_SERVER_NAME = 'starkpel-mock-runtime';
export const MOCK_SERVER_VERSION = '0.1.0';
export const DEFAULT_VIEW_SET_EXAMPLE = 'examples/valid/view-set-description/rig-8-views-quilt-4x2.json';
const MAX_TEXT_BYTES = 262_144;
const FATAL_CLOSE: Partial<Record<ServerErrorCode, number>> = {
  unsupported_version: 1008,
  hello_required: 1008,
  hello_timeout: 1008,
  message_too_large: 1009,
  rate_limited: 1008,
  internal: 1011,
};
const CLIENT_TYPES = new Set(['hello', 'hand_frame', 'peripheral_state', 'command', 'ping']);
const BACKPRESSURE_BYTES = 1 << 20;

export interface MockRuntimeOptions {
  /** TCP port; 0 picks a free one. */
  port?: number;
  host?: string;
  /** Directory served at `/` (for example the built viewer in `dist`). */
  staticDir?: string | null;
  viewSet?: ViewSetDescription;
  tickRateHz?: number;
  frameRateHz?: number;
  handFramesAccepted?: boolean;
  peripheralTimeoutMs?: number;
  auxLongPressMs?: number;
  disarmAfterClutchReleasedMs?: number;
  helloTimeoutMs?: number;
  /** Keep a copy of every server message sent (tests). */
  recordSent?: boolean;
  log?: (line: string) => void;
}

export interface ReceivedMessage {
  conn: number;
  /** Parsed message, or null when it was not valid JSON. */
  msg: unknown;
  /** null when the message passed strict parsing and schema validation. */
  error: ServerErrorCode | null;
  detail: string | null;
}

export interface SentMessage {
  conn: number;
  msg: ServerMessage;
}

interface Conn {
  id: number;
  ws: WebSocket;
  helloed: boolean;
  role: ConnectionRole;
  seq: number;
  wantsPositions: boolean;
  wantsTopology: boolean;
  lastFrameId: number | null;
  helloTimer: ReturnType<typeof setTimeout> | null;
  errorTimes: number[];
  handFrameTimes: number[];
  topologySent: number | null;
}

const MIME: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json',
  '.map': 'application/json',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.ico': 'image/x-icon',
};

const BLOB_NAME = /^[a-z0-9][a-z0-9_.-]{0,63}$/;

function summarize(stage: LatencyStage, samples: number[]): LatencyStageSummary {
  const s = [...samples].sort((a, b) => a - b);
  const q = (p: number): number => s[Math.min(s.length - 1, Math.max(0, Math.ceil(p * s.length) - 1))] as number;
  const mean = s.reduce((a, b) => a + b, 0) / s.length;
  const r = (v: number): number => Math.max(0, Math.round(v));
  return {
    stage,
    count: s.length,
    min_us: r(s[0] as number),
    mean_us: r(mean),
    p50_us: r(q(0.5)),
    p95_us: r(q(0.95)),
    p99_us: r(q(0.99)),
    max_us: r(s[s.length - 1] as number),
  };
}

export class MockRuntime {
  readonly opts: Required<Omit<MockRuntimeOptions, 'log' | 'staticDir' | 'viewSet'>> & {
    staticDir: string | null;
    viewSet: ViewSetDescription;
    log: (line: string) => void;
  };
  readonly bundle: MockBundle;
  readonly schemas: SchemaValidator;
  readonly received: ReceivedMessage[] = [];
  readonly sent: SentMessage[] = [];
  scene: MockScene | null = null;
  bootId = '';
  private http: Server | null = null;
  private wss: WebSocketServer | null = null;
  private sockets = new Set<Socket>();
  private conns = new Map<number, Conn>();
  private nextConnId = 1;
  private controller: number | null = null;
  private frameTimer: ReturnType<typeof setInterval> | null = null;
  private reportTimer: ReturnType<typeof setInterval> | null = null;
  private boundPort = 0;
  private samples = new Map<LatencyStage, number[]>();
  private pendingIngressMs: number | null = null;
  private windowStartNs = 0;
  private framesInWindow = 0;
  private overrunsInWindow = 0;

  constructor(options: MockRuntimeOptions = {}) {
    this.opts = {
      port: options.port ?? 0,
      host: options.host ?? '127.0.0.1',
      staticDir: options.staticDir ? resolve(options.staticDir) : null,
      viewSet: options.viewSet ?? (readContractJson(DEFAULT_VIEW_SET_EXAMPLE) as ViewSetDescription),
      tickRateHz: options.tickRateHz ?? 60,
      frameRateHz: options.frameRateHz ?? 30,
      handFramesAccepted: options.handFramesAccepted ?? true,
      peripheralTimeoutMs: options.peripheralTimeoutMs ?? 250,
      auxLongPressMs: options.auxLongPressMs ?? 800,
      disarmAfterClutchReleasedMs: options.disarmAfterClutchReleasedMs ?? 5000,
      helloTimeoutMs: options.helloTimeoutMs ?? 5000,
      recordSent: options.recordSent ?? false,
      log: options.log ?? (() => undefined),
    };
    this.bundle = buildMockBundle();
    this.schemas = loadSchemas();
  }

  get port(): number {
    return this.boundPort;
  }

  /** True while a controller connection holds the seat. */
  get hasController(): boolean {
    return this.controller !== null;
  }

  get url(): string {
    return `http://${this.opts.host}:${this.boundPort}`;
  }

  /** Starts listening. After stop(), start() reuses the port it had (a "restart"). */
  async start(): Promise<number> {
    if (this.http) return this.boundPort;
    const now = performance.now();
    this.scene = new MockScene(
      this.bundle,
      {
        tickRateHz: this.opts.tickRateHz,
        peripheralTimeoutMs: this.opts.peripheralTimeoutMs,
        auxLongPressMs: this.opts.auxLongPressMs,
        disarmAfterClutchReleasedMs: this.opts.disarmAfterClutchReleasedMs,
      },
      now,
    );
    this.bootId = randomUUID();
    this.windowStartNs = 0;
    this.samples.clear();
    const http = createServer((req, res) => {
      void this.handleHttp(req, res);
    });
    http.on('connection', (s) => {
      this.sockets.add(s);
      s.on('close', () => this.sockets.delete(s));
    });
    const wss = new WebSocketServer({ noServer: true, maxPayload: 4 * MAX_TEXT_BYTES });
    http.on('upgrade', (req, socket, head) => {
      const path = (req.url ?? '').split('?')[0];
      if (path !== '/ws/v1') {
        socket.destroy();
        return;
      }
      wss.handleUpgrade(req, socket, head, (ws) => this.onConnection(ws));
    });
    const port = this.boundPort || this.opts.port;
    await new Promise<void>((resolveListen, reject) => {
      http.once('error', reject);
      http.listen(port, this.opts.host, () => {
        http.off('error', reject);
        resolveListen();
      });
    });
    this.http = http;
    this.wss = wss;
    this.boundPort = (http.address() as AddressInfo).port;
    this.frameTimer = setInterval(() => this.frameLoop(), 1000 / this.opts.frameRateHz);
    this.reportTimer = setInterval(() => this.latencyReport(), 1000);
    this.opts.log(`mock runtime listening on ${this.url}`);
    return this.boundPort;
  }

  /** Stops the server and drops every connection abruptly (as a crashed runtime would). */
  async stop(): Promise<void> {
    if (this.frameTimer) clearInterval(this.frameTimer);
    if (this.reportTimer) clearInterval(this.reportTimer);
    this.frameTimer = null;
    this.reportTimer = null;
    for (const c of this.conns.values()) {
      if (c.helloTimer) clearTimeout(c.helloTimer);
      c.ws.terminate();
    }
    this.conns.clear();
    this.controller = null;
    const http = this.http;
    this.http = null;
    this.wss?.close();
    this.wss = null;
    for (const s of this.sockets) s.destroy();
    this.sockets.clear();
    if (http) await new Promise<void>((r) => http.close(() => r()));
  }

  /** Received messages that passed validation, optionally of one type. */
  validReceived(type?: string): Record<string, unknown>[] {
    return this.received
      .filter((r) => r.error === null && isPlainObject(r.msg) && (type === undefined || r.msg.type === type))
      .map((r) => r.msg as Record<string, unknown>);
  }

  // ------------------------------------------------------------------------------------------
  // HTTP

  private async handleHttp(req: IncomingMessage, res: ServerResponse): Promise<void> {
    const url = new URL(req.url ?? '/', 'http://localhost');
    const path = url.pathname;
    if (req.method !== 'GET' && req.method !== 'HEAD') {
      res.writeHead(405).end();
      return;
    }
    if (path === '/healthz') {
      const ok = this.frameTimer !== null;
      res.writeHead(ok ? 200 : 503, { 'content-type': 'application/json' }).end(JSON.stringify({ status: ok ? 'ok' : 'unavailable' }));
      return;
    }
    if (path === '/api/v1/case/manifest') {
      res.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store' }).end(this.bundle.manifestBytes);
      return;
    }
    if (path.startsWith('/api/v1/case/blobs/')) {
      const name = path.slice('/api/v1/case/blobs/'.length);
      const blob = BLOB_NAME.test(name) ? this.bundle.blobs.get(name) : undefined;
      if (!blob) {
        res.writeHead(404).end();
        return;
      }
      res.writeHead(200, { 'content-type': 'application/octet-stream', 'cache-control': 'no-store' }).end(blob);
      return;
    }
    if (this.opts.staticDir) {
      await this.serveStatic(path, res);
      return;
    }
    res.writeHead(404).end();
  }

  private async serveStatic(path: string, res: ServerResponse): Promise<void> {
    const root = this.opts.staticDir as string;
    let rel: string;
    try {
      rel = decodeURIComponent(path);
    } catch {
      res.writeHead(400).end();
      return;
    }
    if (rel.includes('\0')) {
      res.writeHead(400).end();
      return;
    }
    if (rel.endsWith('/')) rel += 'index.html';
    const file = resolve(root, `.${rel}`);
    if (file !== root && !file.startsWith(root + sep)) {
      res.writeHead(404).end();
      return;
    }
    try {
      const st = await stat(file);
      if (!st.isFile()) throw new Error('not a file');
      const body = await readFile(file);
      res.writeHead(200, { 'content-type': MIME[extname(file)] ?? 'application/octet-stream', 'cache-control': 'no-store' }).end(body);
    } catch {
      res.writeHead(404).end();
    }
  }

  // ------------------------------------------------------------------------------------------
  // WebSocket

  private onConnection(ws: WebSocket): void {
    const conn: Conn = {
      id: this.nextConnId++,
      ws,
      helloed: false,
      role: 'observer',
      seq: 0,
      wantsPositions: false,
      wantsTopology: false,
      lastFrameId: null,
      helloTimer: null,
      errorTimes: [],
      handFrameTimes: [],
      topologySent: null,
    };
    this.conns.set(conn.id, conn);
    conn.helloTimer = setTimeout(() => {
      if (!conn.helloed) this.sendError(conn, 'hello_timeout', 'No hello within the timeout.', null, true);
    }, this.opts.helloTimeoutMs);
    ws.on('message', (data: RawData, isBinary: boolean) => this.onMessage(conn, data, isBinary));
    ws.on('close', () => this.onClose(conn));
    ws.on('error', () => undefined);
  }

  private onClose(conn: Conn): void {
    if (conn.helloTimer) clearTimeout(conn.helloTimer);
    this.conns.delete(conn.id);
    if (this.controller === conn.id) {
      this.controller = null;
      this.scene?.controllerGone();
    }
  }

  private nowNs(): number {
    return this.scene ? this.scene.runtimeNs(performance.now()) : 0;
  }

  private sendJson(conn: Conn, type: ServerMessage['type'], data: unknown): void {
    if (conn.ws.readyState !== conn.ws.OPEN) return;
    const msg = { type, seq: conn.seq++, t_ns: this.nowNs(), data } as ServerMessage;
    if (this.opts.recordSent) this.sent.push({ conn: conn.id, msg });
    conn.ws.send(JSON.stringify(msg));
  }

  private sendError(conn: Conn, code: ServerErrorCode, message: string, refSeq: number | null, fatal: boolean): void {
    this.sendJson(conn, 'error', { code, message: message.slice(0, 500), ref_seq: refSeq, fatal });
    if (fatal) {
      conn.ws.close(FATAL_CLOSE[code] ?? 1008, code);
      return;
    }
    const now = performance.now();
    conn.errorTimes = conn.errorTimes.filter((t) => now - t < 10_000);
    conn.errorTimes.push(now);
    if (conn.errorTimes.length > 16) this.sendError(conn, 'rate_limited', 'Too many errors.', null, true);
  }

  private record(conn: Conn, msg: unknown, error: ServerErrorCode | null, detail: string | null): void {
    this.received.push({ conn: conn.id, msg, error, detail });
    if (this.received.length > 50_000) this.received.splice(0, 10_000);
  }

  private onMessage(conn: Conn, data: RawData, isBinary: boolean): void {
    const bytes = Array.isArray(data) ? Buffer.concat(data) : Buffer.from(data as ArrayBuffer);
    if (isBinary) {
      this.record(conn, null, conn.helloed ? 'invalid_message' : 'hello_required', 'binary frame');
      if (!conn.helloed) this.sendError(conn, 'hello_required', 'The first message must be hello.', null, true);
      else this.sendError(conn, 'invalid_message', 'Clients must not send binary frames.', null, false);
      return;
    }
    if (bytes.length > MAX_TEXT_BYTES) {
      this.record(conn, null, 'message_too_large', `${bytes.length} bytes`);
      this.sendError(conn, 'message_too_large', 'Text message larger than 262144 bytes.', null, true);
      return;
    }
    let value: unknown;
    try {
      value = parseStrictJsonBytes(new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.length));
    } catch (e) {
      const detail = e instanceof StrictJsonError ? `${e.kind}: ${e.message}` : String(e);
      this.record(conn, null, 'invalid_json', detail);
      this.sendError(conn, 'invalid_json', detail, null, false);
      return;
    }
    const refSeq = isPlainObject(value) && Number.isSafeInteger(value.seq) && (value.seq as number) >= 0 ? (value.seq as number) : null;
    const type = isPlainObject(value) && typeof value.type === 'string' ? value.type : null;
    if (!conn.helloed && type !== 'hello') {
      this.record(conn, value, 'hello_required', null);
      this.sendError(conn, 'hello_required', 'The first message must be hello.', refSeq, true);
      return;
    }
    if (type !== null && !CLIENT_TYPES.has(type)) {
      this.record(conn, value, 'unknown_type', type);
      this.sendError(conn, 'unknown_type', `Unknown type '${type}'.`, refSeq, false);
      return;
    }
    const err = this.schemas.check('ws-client-message', value);
    if (err !== null) {
      this.record(conn, value, 'invalid_message', err);
      this.sendError(conn, 'invalid_message', err, refSeq, false);
      return;
    }
    const msg = value as { type: string; seq: number; t_ns: number; data: unknown };
    switch (msg.type) {
      case 'hello':
        this.onHello(conn, msg.data as { protocol_versions: number[]; role: ConnectionRole; binary: { particle_positions: boolean; surface_topology: boolean } }, msg.seq);
        return;
      case 'ping':
        this.record(conn, value, null, null);
        this.sendJson(conn, 'pong', { ping_seq: msg.seq, ping_t_ns: msg.t_ns });
        return;
      case 'command':
        if (!this.controllerOnly(conn, value, msg.seq)) return;
        this.record(conn, value, null, null);
        this.scene?.evaluateCommand(msg.data as RuntimeCommand, 'ws', msg.seq);
        return;
      case 'peripheral_state':
        if (!this.controllerOnly(conn, value, msg.seq)) return;
        this.record(conn, value, null, null);
        this.scene?.applyPeripheral(msg.data as PeripheralInputs, performance.now());
        return;
      case 'hand_frame': {
        if (!this.controllerOnly(conn, value, msg.seq)) return;
        if (!this.opts.handFramesAccepted) {
          this.record(conn, value, 'input_not_accepted', null);
          this.sendError(conn, 'input_not_accepted', 'Hand frames are not accepted by this runtime.', msg.seq, false);
          return;
        }
        const f = msg.data as HandFrame;
        if (f.t_capture_ns > msg.t_ns) {
          this.record(conn, value, 'invalid_message', 't_capture_ns > t_ns');
          this.sendError(conn, 'invalid_message', 't_capture_ns is later than t_ns.', msg.seq, false);
          return;
        }
        const now = performance.now();
        conn.handFrameTimes = conn.handFrameTimes.filter((t) => now - t < 1000);
        conn.handFrameTimes.push(now);
        if (conn.handFrameTimes.length > 240 * 2) {
          this.record(conn, value, 'rate_limited', null);
          this.sendError(conn, 'rate_limited', 'Too many hand frames.', msg.seq, true);
          return;
        }
        this.record(conn, value, null, null);
        if (conn.lastFrameId !== null && f.frame_id <= conn.lastFrameId) return; // silently dropped
        conn.lastFrameId = f.frame_id;
        const age = msg.t_ns - f.t_capture_ns;
        const rx = this.nowNs();
        this.scene?.applyHandFrame(f, Math.max(0, rx - age), now);
        this.addSample('capture_to_ingress', age / 1000);
        if (this.pendingIngressMs === null) this.pendingIngressMs = now;
        return;
      }
    }
  }

  private controllerOnly(conn: Conn, value: unknown, seq: number): boolean {
    if (conn.role === 'controller') return true;
    this.record(conn, value, 'not_permitted', null);
    this.sendError(conn, 'not_permitted', 'Only the controller connection may send this message.', seq, false);
    return false;
  }

  private onHello(
    conn: Conn,
    data: { protocol_versions: number[]; role: ConnectionRole; binary: { particle_positions: boolean; surface_topology: boolean } },
    seq: number,
  ): void {
    if (conn.helloed) {
      this.record(conn, { type: 'hello', seq }, 'duplicate_hello', null);
      this.sendError(conn, 'duplicate_hello', 'Second hello ignored.', seq, false);
      return;
    }
    if (!data.protocol_versions.includes(1)) {
      this.record(conn, { type: 'hello', seq }, 'unsupported_version', null);
      this.sendError(conn, 'unsupported_version', 'Only protocol version 1 is supported.', seq, true);
      return;
    }
    this.record(conn, { type: 'hello', seq, data }, null, null);
    if (conn.helloTimer) clearTimeout(conn.helloTimer);
    conn.helloTimer = null;
    conn.helloed = true;
    if (data.role === 'controller' && this.controller === null) {
      this.controller = conn.id;
      conn.role = 'controller';
    } else {
      conn.role = 'observer';
    }
    conn.wantsPositions = data.binary.particle_positions;
    conn.wantsTopology = data.binary.surface_topology;
    const b = this.bundle;
    const hello: ServerHelloData = {
      protocol: 'starkpel-ws',
      protocol_version: 1,
      server: { name: MOCK_SERVER_NAME, version: MOCK_SERVER_VERSION },
      runtime_boot_id: this.bootId,
      granted_role: conn.role,
      tick_rate_hz: this.opts.tickRateHz,
      frame_rate_hz: this.opts.frameRateHz,
      inputs: {
        hand_frames_accepted: this.opts.handFramesAccepted,
        peripheral_state_accepted: true,
        peripheral_timeout_ms: this.opts.peripheralTimeoutMs,
        aux_long_press_ms: this.opts.auxLongPressMs,
        disarm_after_clutch_released_ms: this.opts.disarmAfterClutchReleasedMs,
      },
      binary: { particle_positions: conn.wantsPositions, surface_topology: conn.wantsTopology },
      session: { ticket_required: false },
      case: {
        case_id: b.caseId,
        case_version: b.caseVersion,
        manifest_sha256: b.manifestSha256,
        title: b.title,
        synthetic: true,
        signature_verified: false,
        phase_count: b.phaseCount,
        cycle_duration_ms: b.cycleDurationMs,
        has_sim_region: true,
        rest_phase_index: b.restPhaseIndex,
      },
      display: { view_set: this.opts.viewSet },
    };
    this.sendJson(conn, 'hello', hello);
    this.emitTo(conn, performance.now(), true);
  }

  // ------------------------------------------------------------------------------------------
  // Frame loop

  private addSample(stage: LatencyStage, us: number): void {
    let a = this.samples.get(stage);
    if (!a) {
      a = [];
      this.samples.set(stage, a);
    }
    if (a.length < 100_000) a.push(us);
  }

  private frameLoop(): void {
    const scene = this.scene;
    if (!scene) return;
    const now = performance.now();
    scene.step(now);
    this.addSample('sim_step', scene.stepTimeMs * 1000);
    if (scene.stepTimeMs > 1000 / this.opts.tickRateHz) this.overrunsInWindow += 1;
    const topoChanged = scene.takeTopologyChange();
    const events = scene.takeEvents();
    for (const c of this.conns.values()) {
      if (!c.helloed) continue;
      for (const e of events) this.sendJson(c, 'event', e);
      if (topoChanged) c.topologySent = null;
      this.emitTo(c, now);
    }
    this.framesInWindow += 1;
    if (this.pendingIngressMs !== null) {
      this.addSample('ingress_to_frame_emit', (performance.now() - this.pendingIngressMs) * 1000);
      this.pendingIngressMs = null;
    }
  }

  /** Frame for one connection; `atConnect` adds the PARTICLE_POSITIONS sent on connecting. */
  private emitTo(c: Conn, now: number, atConnect = false): void {
    const scene = this.scene;
    if (!scene || c.ws.readyState !== c.ws.OPEN) return;
    if (c.wantsTopology && c.topologySent !== scene.topologyVersion) {
      c.ws.send(encodeSurfaceTopology(scene.tick, scene.topologyVersion, scene.topology));
      c.topologySent = scene.topologyVersion;
    }
    // Back-pressure: scene_state and positions may be dropped for a slow client (section 4.3).
    if (c.ws.bufferedAmount > BACKPRESSURE_BYTES) return;
    // One PARTICLE_POSITIONS per frame while sim.active, and one on connecting (section 8).
    if (c.wantsPositions && (scene.simActive || atConnect)) {
      c.ws.send(encodeParticlePositions(scene.tick, scene.topologyVersion, scene.positions));
    }
    this.sendJson(c, 'scene_state', scene.sceneState(now));
  }

  private latencyReport(): void {
    const end = this.nowNs();
    if (end <= this.windowStartNs) return;
    const stages: LatencyStageSummary[] = [];
    for (const [stage, s] of this.samples) if (s.length > 0) stages.push(summarize(stage, s));
    const i2f = stages.find((s) => s.stage === 'ingress_to_frame_emit');
    const data = {
      window_start_ns: this.windowStartNs,
      window_end_ns: end,
      stages,
      targets: { runtime_p95_us: 10_000, end_to_end_p95_us: 80_000 },
      runtime_target_met: i2f ? i2f.p95_us <= 10_000 : null,
      tick_overruns: this.overrunsInWindow,
      frames_emitted: this.framesInWindow,
    };
    for (const c of this.conns.values()) if (c.helloed) this.sendJson(c, 'latency_report', data);
    this.samples.clear();
    this.windowStartNs = end;
    this.framesInWindow = 0;
    this.overrunsInWindow = 0;
  }
}
