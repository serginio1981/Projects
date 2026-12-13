import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { backoffDelay, DEFAULT_BACKOFF, RuntimeConnection, type ConnectionStatus, type WebSocketLike } from '../../src/net/connection.ts';
import { SceneStore } from '../../src/state/store.ts';
import { encodeParticlePositions, encodeSurfaceTopology } from '../../src/protocol/binary.ts';
import { loadSchemas, readContractJson } from '../../tools/contracts.ts';
import type { SceneStateData, ServerHelloData } from '../../src/protocol/types.ts';

const helloExample = readContractJson('examples/valid/ws-server-message/hello.json') as { data: ServerHelloData };
const sceneExample = readContractJson('examples/valid/ws-server-message/scene-state-ready-no-session.json') as { data: SceneStateData };
const schemas = loadSchemas();

class FakeSocket implements WebSocketLike {
  static all: FakeSocket[] = [];
  binaryType = 'blob';
  readyState = 0;
  bufferedAmount = 0;
  sent: string[] = [];
  closedWith: { code?: number; reason?: string } | null = null;
  onopen: ((ev: unknown) => void) | null = null;
  onclose: ((ev: { code: number; reason: string }) => void) | null = null;
  onerror: ((ev: unknown) => void) | null = null;
  onmessage: ((ev: { data: unknown }) => void) | null = null;
  readonly url: string;
  constructor(url: string) {
    this.url = url;
    FakeSocket.all.push(this);
  }
  send(data: string): void {
    this.sent.push(data);
  }
  close(code?: number, reason?: string): void {
    this.closedWith = { code, reason };
    this.readyState = 3;
  }
  // test helpers
  serverOpen(): void {
    this.readyState = 1;
    this.onopen?.({});
  }
  serverSend(obj: unknown): void {
    this.onmessage?.({ data: typeof obj === 'string' ? obj : JSON.stringify(obj) });
  }
  serverClose(code = 1006): void {
    this.readyState = 3;
    this.onclose?.({ code, reason: '' });
  }
}

function makeConnection(statuses: ConnectionStatus[], extra: Partial<ConstructorParameters<typeof RuntimeConnection>[0]> = {}) {
  return new RuntimeConnection({
    url: 'ws://test/ws/v1',
    role: 'controller',
    createSocket: (url) => new FakeSocket(url),
    random: () => 0, // deterministic back-off
    nowMs: () => Date.now(),
    nsClock: () => (Date.now() - T0) * 1e6,
    events: { onStatus: (s) => statuses.push(s) },
    ...extra,
  });
}

const T0 = Date.now() - 1000;
const serverHello = (seq = 0) => ({ type: 'hello', seq, t_ns: 1, data: helloExample.data });

describe('back-off', () => {
  it('doubles from 250 ms up to the cap, with bounded jitter', () => {
    expect([0, 1, 2, 3, 4, 5, 6, 7].map((a) => backoffDelay(a, DEFAULT_BACKOFF, () => 0))).toEqual([250, 500, 1000, 2000, 4000, 8000, 8000, 8000]);
    expect(backoffDelay(0, DEFAULT_BACKOFF, () => 1)).toBe(200);
    for (let i = 0; i < 100; i++) {
      const d = backoffDelay(3, DEFAULT_BACKOFF, Math.random);
      expect(d).toBeGreaterThanOrEqual(1600);
      expect(d).toBeLessThanOrEqual(2000);
    }
  });
});

describe('RuntimeConnection (fake timers)', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    FakeSocket.all = [];
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('sends a schema-valid hello first and becomes ready on the server hello', () => {
    const statuses: ConnectionStatus[] = [];
    const c = makeConnection(statuses);
    c.start();
    const s = FakeSocket.all[0] as FakeSocket;
    expect(s.binaryType).toBe('arraybuffer');
    s.serverOpen();
    const hello = JSON.parse(s.sent[0] as string);
    expect(hello.type).toBe('hello');
    expect(hello.seq).toBe(0);
    expect(schemas.check('ws-client-message', hello)).toBeNull();
    expect(c.isReady).toBe(false);
    s.serverSend(serverHello());
    expect(c.isReady).toBe(true);
    expect(statuses.map((x) => x.state)).toEqual(['connecting', 'handshake', 'ready']);
  });

  it('reconnects with exponential back-off and resets the attempt count after a hello', () => {
    const statuses: ConnectionStatus[] = [];
    const c = makeConnection(statuses);
    c.start();
    // the first attempt fails
    (FakeSocket.all[0] as FakeSocket).serverClose();
    const waits = statuses.filter((s): s is Extract<ConnectionStatus, { state: 'waiting' }> => s.state === 'waiting');
    expect(waits.map((w) => w.delayMs)).toEqual([250]);
    // the second socket is only created after 250 ms
    expect(FakeSocket.all).toHaveLength(1);
    vi.advanceTimersByTime(249);
    expect(FakeSocket.all).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(FakeSocket.all).toHaveLength(2);
    (FakeSocket.all[1] as FakeSocket).serverClose();
    vi.advanceTimersByTime(499);
    expect(FakeSocket.all).toHaveLength(2);
    vi.advanceTimersByTime(1);
    expect(FakeSocket.all).toHaveLength(3);
    (FakeSocket.all[2] as FakeSocket).serverClose();
    vi.advanceTimersByTime(1000);
    const s4 = FakeSocket.all[3] as FakeSocket;
    s4.serverOpen();
    s4.serverSend(serverHello());
    expect(c.isReady).toBe(true);
    s4.serverClose(1001);
    const lastWait = statuses.filter((s) => s.state === 'waiting').pop() as Extract<ConnectionStatus, { state: 'waiting' }>;
    expect(lastWait.delayMs).toBe(250); // reset after a successful hello
    expect(c.stats.connects).toBe(1);
  });

  it('drops a connection that never sends hello, and one that goes silent', () => {
    const statuses: ConnectionStatus[] = [];
    const c = makeConnection(statuses, { handshakeTimeoutMs: 5000, silenceTimeoutMs: 3000, pingIntervalMs: 1000 });
    c.start();
    const s1 = FakeSocket.all[0] as FakeSocket;
    s1.serverOpen();
    vi.advanceTimersByTime(5000);
    expect(s1.closedWith?.code).toBe(4000);
    expect(statuses.at(-1)?.state).toBe('waiting');
    vi.advanceTimersByTime(250);
    const s2 = FakeSocket.all[1] as FakeSocket;
    s2.serverOpen();
    s2.serverSend(serverHello());
    // pings go out every second while messages keep arriving
    vi.advanceTimersByTime(1000);
    const ping = JSON.parse(s2.sent.at(-1) as string);
    expect(ping.type).toBe('ping');
    expect(schemas.check('ws-client-message', ping)).toBeNull();
    // the server answers the ping: RTT measured from ping_t_ns
    vi.advanceTimersByTime(20);
    s2.serverSend({ type: 'pong', seq: 1, t_ns: 2, data: { ping_seq: ping.seq, ping_t_ns: ping.t_ns } });
    expect(c.rttMs).toBeCloseTo(20, 6);
    // then silence: dropped after the silence timeout
    vi.advanceTimersByTime(4000);
    expect(s2.closedWith?.code).toBe(4000);
    expect(c.isReady).toBe(false);
  });

  it('ignores invalid server text and counts sequence gaps without crashing', () => {
    const errors: string[] = [];
    const c = makeConnection([], { events: { onProtocolError: (e) => errors.push(e) } });
    c.start();
    const s = FakeSocket.all[0] as FakeSocket;
    s.serverOpen();
    s.serverSend(serverHello());
    s.serverSend('{"type":"scene_state","type":"x","seq":1,"t_ns":1,"data":{}}');
    s.serverSend('not json');
    s.serverSend({ type: 'event', seq: 'x', t_ns: 1, data: {} });
    s.serverSend({ type: 'future_type', seq: 5, t_ns: 1, data: {} });
    expect(errors).toHaveLength(3);
    expect(c.stats.invalidMessages).toBe(3);
    expect(c.stats.seqGaps).toBe(1);
    expect(c.isReady).toBe(true);
  });

  it('stop() closes the socket and cancels reconnection', () => {
    const statuses: ConnectionStatus[] = [];
    const c = makeConnection(statuses);
    c.start();
    (FakeSocket.all[0] as FakeSocket).serverClose();
    c.stop();
    vi.advanceTimersByTime(60_000);
    expect(FakeSocket.all).toHaveLength(1);
    expect(statuses.at(-1)?.state).toBe('stopped');
  });
});

describe('SceneStore', () => {
  const scene = (tick: number, particleCount = 4): SceneStateData => ({
    ...sceneExample.data,
    tick,
    sim: { ...sceneExample.data.sim, particle_count: particleCount },
  });
  const pos = (tick: number, version: number, n = 4) => encodeParticlePositions(tick, version, new Array(n * 3).fill(0.01)).buffer as ArrayBuffer;
  const topo = (tick: number, version: number, idx = [0, 1, 2]) => encodeSurfaceTopology(tick, version, idx).buffer as ArrayBuffer;

  it('keeps only the newest scene_state and drops older ticks', () => {
    const st = new SceneStore();
    st.onHello(helloExample.data);
    st.onSceneState(1, scene(10));
    st.onSceneState(2, scene(11));
    st.onSceneState(3, scene(9));
    expect(st.counters.sceneStatesSuperseded).toBe(1);
    expect(st.counters.sceneStatesStale).toBe(1);
    expect(st.takeScene()?.scene.tick).toBe(11);
    expect(st.takeScene()?.fresh).toBe(false);
  });

  it('defers checks 8 and 9 until the first scene_state', () => {
    const st = new SceneStore();
    st.onHello(helloExample.data);
    st.onBinary(topo(1, 0, [0, 1, 5]));
    st.onBinary(pos(1, 0, 4));
    expect(st.simGeometry).toBeNull();
    st.onSceneState(1, scene(1, 4));
    expect(st.counters.binaryDiscarded.index_out_of_range).toBe(1);
    expect(st.simGeometry).toBeNull();
    st.onBinary(topo(2, 0, [0, 1, 2]));
    expect(st.simGeometry?.version).toBe(0);
    st.onBinary(pos(2, 0, 5));
    expect(st.counters.binaryDiscarded.count_mismatch).toBe(1);
  });

  it('draws positions only with the topology of the same version', () => {
    const st = new SceneStore();
    st.onHello(helloExample.data);
    st.onSceneState(0, scene(0));
    st.onBinary(topo(1, 0));
    st.onBinary(pos(1, 0));
    const first = st.simGeometry;
    expect(first?.version).toBe(0);
    st.onBinary(pos(2, 1)); // positions of a topology not received yet
    expect(st.simGeometry).toBe(first);
    st.onBinary(topo(3, 1, [1, 2, 3]));
    st.onBinary(pos(3, 1));
    expect(st.simGeometry?.version).toBe(1);
    expect(Array.from(st.simGeometry?.indices ?? [])).toEqual([1, 2, 3]);
    // unknown msg_type: ignored, not counted as an error
    const unknown = new Uint8Array(topo(4, 1));
    unknown[4] = 9;
    st.onBinary(unknown.buffer);
    expect(st.counters.binaryIgnored).toBe(1);
    // a new hello discards everything
    st.onHello({ ...helloExample.data, runtime_boot_id: '00000000-0000-4000-8000-000000000000' });
    expect(st.simGeometry).toBeNull();
    expect(st.latest).toBeNull();
  });
});
