// WebSocket client of the runtime (/ws/v1): hello handshake, ping/pong round-trip time,
// silence watchdog and automatic reconnection with exponential back-off. Socket factory,
// clocks and randomness are injectable for the unit tests (fake timers).

import { helloProblem } from '../protocol/guards.ts';
import { ClientMessenger, performanceClockNs, type NsClock } from '../protocol/messages.ts';
import { isPlainObject, parseStrictJson } from '../protocol/strict-json.ts';
import type { ClientMessage, ConnectionRole, ServerHelloData, ServerMessage } from '../protocol/types.ts';

export interface WebSocketLike {
  binaryType: string;
  readonly readyState: number;
  readonly bufferedAmount: number;
  onopen: ((ev: unknown) => void) | null;
  onclose: ((ev: { code: number; reason: string }) => void) | null;
  onerror: ((ev: unknown) => void) | null;
  onmessage: ((ev: { data: unknown }) => void) | null;
  send(data: string): void;
  close(code?: number, reason?: string): void;
}

export type SocketFactory = (url: string) => WebSocketLike;

export interface BackoffPolicy {
  initialMs: number;
  maxMs: number;
  factor: number;
  /** Fraction of the delay removed at random (0 = deterministic). */
  jitter: number;
}

/** Provisional defaults: 250 ms, doubling, capped at 8 s, up to 20 % jitter. */
export const DEFAULT_BACKOFF: BackoffPolicy = { initialMs: 250, maxMs: 8000, factor: 2, jitter: 0.2 };

/** Delay before reconnection attempt `attempt` (0 for the first retry). */
export function backoffDelay(attempt: number, policy: BackoffPolicy = DEFAULT_BACKOFF, random: () => number = Math.random): number {
  const base = Math.min(policy.maxMs, policy.initialMs * Math.pow(policy.factor, Math.max(0, attempt)));
  const r = Math.min(1, Math.max(0, random()));
  return Math.round(base * (1 - policy.jitter * r));
}

export type ConnectionStatus =
  | { state: 'connecting'; attempt: number }
  | { state: 'handshake' }
  | { state: 'ready'; hello: ServerHelloData }
  | { state: 'waiting'; attempt: number; delayMs: number; retryAtMs: number; reason: string }
  | { state: 'stopped' };

export interface ConnectionEvents {
  onStatus?(status: ConnectionStatus): void;
  /** Every well-formed text message (envelope checked), including hello and pong. */
  onMessage?(msg: ServerMessage): void;
  onBinary?(data: ArrayBuffer): void;
  onRtt?(rttMs: number): void;
  /** Text frame that is not strict JSON or has no valid envelope (counted, then ignored). */
  onProtocolError?(description: string): void;
}

export interface ConnectionOptions {
  url: string;
  role: ConnectionRole;
  binary?: { particle_positions: boolean; surface_topology: boolean };
  createSocket?: SocketFactory;
  backoff?: BackoffPolicy;
  random?: () => number;
  /** Milliseconds clock for the watchdog. */
  nowMs?: () => number;
  /** Client monotonic clock for t_ns (integer nanoseconds). */
  nsClock?: NsClock;
  pingIntervalMs?: number;
  /** Without any message for this long while ready, the connection is considered dead. */
  silenceTimeoutMs?: number;
  /** Server hello must arrive within this time after the socket opens. */
  handshakeTimeoutMs?: number;
  events?: ConnectionEvents;
}

export interface ConnectionStats {
  connects: number;
  invalidMessages: number;
  seqGaps: number;
  lastCloseCode: number | null;
}

const OPEN = 1;

export class RuntimeConnection {
  private readonly opts: Required<Omit<ConnectionOptions, 'events' | 'binary'>> & Pick<ConnectionOptions, 'binary'>;
  private readonly events: ConnectionEvents;
  private socket: WebSocketLike | null = null;
  private messengerInstance: ClientMessenger | null = null;
  private attempt = 0;
  private stopped = true;
  private ready = false;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private handshakeTimer: ReturnType<typeof setTimeout> | null = null;
  private pingTimer: ReturnType<typeof setInterval> | null = null;
  private lastRxMs = 0;
  private lastServerSeq: number | null = null;
  private rtt: number | null = null;
  private helloData: ServerHelloData | null = null;
  readonly stats: ConnectionStats = { connects: 0, invalidMessages: 0, seqGaps: 0, lastCloseCode: null };

  constructor(opts: ConnectionOptions) {
    this.opts = {
      url: opts.url,
      role: opts.role,
      binary: opts.binary,
      createSocket: opts.createSocket ?? ((url) => new WebSocket(url) as unknown as WebSocketLike),
      backoff: opts.backoff ?? DEFAULT_BACKOFF,
      random: opts.random ?? Math.random,
      nowMs: opts.nowMs ?? (() => performance.now()),
      nsClock: opts.nsClock ?? performanceClockNs,
      pingIntervalMs: opts.pingIntervalMs ?? 1000,
      silenceTimeoutMs: opts.silenceTimeoutMs ?? 4000,
      handshakeTimeoutMs: opts.handshakeTimeoutMs ?? 5000,
    };
    this.events = opts.events ?? {};
  }

  get isReady(): boolean {
    return this.ready;
  }

  get rttMs(): number | null {
    return this.rtt;
  }

  get hello(): ServerHelloData | null {
    return this.helloData;
  }

  get bufferedAmount(): number {
    return this.socket?.bufferedAmount ?? 0;
  }

  start(): void {
    if (!this.stopped) return;
    this.stopped = false;
    this.attempt = 0;
    this.open();
  }

  stop(): void {
    this.stopped = true;
    this.teardown(1000, 'client stop');
    if (this.retryTimer) clearTimeout(this.retryTimer);
    this.retryTimer = null;
    this.emitStatus({ state: 'stopped' });
  }

  /** Sends a message built with this connection's messenger. Returns false when not ready. */
  send(build: (m: ClientMessenger) => ClientMessage): ClientMessage | null {
    if (!this.ready || !this.socket || !this.messengerInstance || this.socket.readyState !== OPEN) return null;
    const msg = build(this.messengerInstance);
    this.socket.send(JSON.stringify(msg));
    return msg;
  }

  private emitStatus(s: ConnectionStatus): void {
    this.events.onStatus?.(s);
  }

  private open(): void {
    this.emitStatus({ state: 'connecting', attempt: this.attempt });
    let socket: WebSocketLike;
    try {
      socket = this.opts.createSocket(this.opts.url);
    } catch (e) {
      this.scheduleRetry(e instanceof Error ? e.message : 'socket creation failed');
      return;
    }
    this.socket = socket;
    socket.binaryType = 'arraybuffer';
    socket.onopen = () => this.handleOpen(socket);
    socket.onmessage = (ev) => this.handleMessage(socket, ev.data);
    socket.onerror = () => {
      /* the close event follows */
    };
    socket.onclose = (ev) => this.handleClose(socket, ev.code, ev.reason);
  }

  private handleOpen(socket: WebSocketLike): void {
    if (socket !== this.socket) return;
    this.emitStatus({ state: 'handshake' });
    this.messengerInstance = new ClientMessenger(this.opts.nsClock);
    this.lastServerSeq = null;
    socket.send(JSON.stringify(this.messengerInstance.hello(this.opts.role, this.opts.binary)));
    this.handshakeTimer = setTimeout(() => {
      if (socket === this.socket && !this.ready) this.drop(socket, 'no server hello');
    }, this.opts.handshakeTimeoutMs);
  }

  private handleMessage(socket: WebSocketLike, data: unknown): void {
    if (socket !== this.socket) return;
    this.lastRxMs = this.opts.nowMs();
    if (typeof data !== 'string') {
      if (data instanceof ArrayBuffer) this.events.onBinary?.(data);
      return;
    }
    let doc: unknown;
    try {
      doc = parseStrictJson(data);
    } catch (e) {
      this.stats.invalidMessages += 1;
      this.events.onProtocolError?.(`invalid JSON from server: ${e instanceof Error ? e.message : String(e)}`);
      return;
    }
    if (
      !isPlainObject(doc) ||
      typeof doc['type'] !== 'string' ||
      !Number.isSafeInteger(doc['seq']) ||
      !Number.isSafeInteger(doc['t_ns']) ||
      !isPlainObject(doc['data'])
    ) {
      this.stats.invalidMessages += 1;
      this.events.onProtocolError?.('server message without a valid envelope');
      return;
    }
    const seq = doc['seq'] as number;
    if (this.lastServerSeq !== null && seq !== this.lastServerSeq + 1) this.stats.seqGaps += 1;
    this.lastServerSeq = seq;
    const msg = doc as unknown as ServerMessage;
    if (msg.type === 'hello') {
      if (msg.data.protocol_version !== 1) {
        this.events.onProtocolError?.('server hello with an unsupported protocol version');
        this.drop(socket, 'unsupported protocol version');
        return;
      }
      // A hello without the fields the viewer configures itself from cannot be used: treat it
      // like a failed handshake (counted, socket dropped, reconnection with back-off).
      const problem = helloProblem(msg.data);
      if (problem !== null) {
        this.stats.invalidMessages += 1;
        this.events.onProtocolError?.(`server hello without a usable ${problem}`);
        this.drop(socket, `invalid server hello (${problem})`);
        return;
      }
      this.ready = true;
      this.attempt = 0;
      this.stats.connects += 1;
      this.helloData = msg.data;
      if (this.handshakeTimer) clearTimeout(this.handshakeTimer);
      this.handshakeTimer = null;
      this.startPing(socket);
      this.events.onMessage?.(msg);
      this.emitStatus({ state: 'ready', hello: msg.data });
      return;
    }
    if (msg.type === 'pong' && Number.isFinite(msg.data.ping_t_ns)) {
      this.rtt = Math.max(0, (this.opts.nsClock() - msg.data.ping_t_ns) / 1e6);
      this.events.onRtt?.(this.rtt);
    }
    this.events.onMessage?.(msg);
  }

  private startPing(socket: WebSocketLike): void {
    if (this.pingTimer) clearInterval(this.pingTimer);
    this.pingTimer = setInterval(() => {
      if (socket !== this.socket) return;
      if (this.opts.nowMs() - this.lastRxMs > this.opts.silenceTimeoutMs) {
        this.drop(socket, 'no message from the runtime');
        return;
      }
      this.send((m) => m.ping());
    }, this.opts.pingIntervalMs);
  }

  private handleClose(socket: WebSocketLike, code: number, reason: string): void {
    if (socket !== this.socket) return;
    this.stats.lastCloseCode = code;
    this.teardown();
    if (!this.stopped) this.scheduleRetry(reason || `closed (${code})`);
  }

  /** Abandons a socket that misbehaves and schedules a reconnection. */
  private drop(socket: WebSocketLike, reason: string): void {
    if (socket !== this.socket) return;
    this.teardown(4000, reason);
    if (!this.stopped) this.scheduleRetry(reason);
  }

  private teardown(code?: number, reason?: string): void {
    const s = this.socket;
    this.socket = null;
    this.ready = false;
    this.messengerInstance = null;
    if (this.handshakeTimer) clearTimeout(this.handshakeTimer);
    if (this.pingTimer) clearInterval(this.pingTimer);
    this.handshakeTimer = null;
    this.pingTimer = null;
    if (s) {
      s.onopen = null;
      s.onmessage = null;
      s.onerror = null;
      s.onclose = null;
      if (code !== undefined) {
        try {
          s.close(code, reason);
        } catch {
          /* already closed */
        }
      }
    }
  }

  private scheduleRetry(reason: string): void {
    if (this.retryTimer) clearTimeout(this.retryTimer);
    const delay = backoffDelay(this.attempt, this.opts.backoff, this.opts.random);
    const attempt = this.attempt;
    this.attempt += 1;
    this.emitStatus({ state: 'waiting', attempt, delayMs: delay, retryAtMs: this.opts.nowMs() + delay, reason });
    this.retryTimer = setTimeout(() => {
      this.retryTimer = null;
      if (!this.stopped) this.open();
    }, delay);
  }
}
