import { createHash } from 'node:crypto';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { WebSocket } from 'ws';
import { poseLibraryFromVector, type HandPoseVector } from '../../src/hands/model.ts';
import { VirtualHands } from '../../src/hands/virtual-hands.ts';
import { decodeBinaryFrame } from '../../src/protocol/binary.ts';
import { ClientMessenger, cmd, performanceClockNs } from '../../src/protocol/messages.ts';
import type { ServerHelloData, Vec3 } from '../../src/protocol/types.ts';
import { loadSchemas, readContractJson } from '../../tools/contracts.ts';
import { MockRuntime } from '../../tools/mock-runtime/server.ts';

const schemas = loadSchemas();
const lib = poseLibraryFromVector(readContractJson('vectors/hand-poses.json') as HandPoseVector);

type Json = Record<string, any>;

class TestClient {
  readonly ws: WebSocket;
  readonly msgs: Json[] = [];
  readonly bins: Uint8Array[] = [];
  readonly m = new ClientMessenger();
  closeCode: number | null = null;

  private constructor(ws: WebSocket) {
    this.ws = ws;
    ws.on('message', (data, isBinary) => {
      const buf = Buffer.isBuffer(data) ? data : Buffer.from(data as ArrayBuffer);
      if (isBinary) this.bins.push(new Uint8Array(buf));
      else this.msgs.push(JSON.parse(buf.toString('utf8')) as Json);
    });
    ws.on('close', (code) => {
      this.closeCode = code;
    });
  }

  static async open(url: string): Promise<TestClient> {
    const ws = new WebSocket(url);
    await new Promise<void>((resolve, reject) => {
      ws.once('open', () => resolve());
      ws.once('error', reject);
    });
    return new TestClient(ws);
  }

  send(obj: unknown): void {
    this.ws.send(typeof obj === 'string' ? obj : JSON.stringify(obj));
  }

  async waitFor(pred: (m: Json) => boolean, timeoutMs = 4000): Promise<Json> {
    const t0 = Date.now();
    for (;;) {
      const hit = this.msgs.find(pred);
      if (hit) return hit;
      if (Date.now() - t0 > timeoutMs) throw new Error('timeout waiting for message');
      await new Promise((r) => setTimeout(r, 10));
    }
  }

  async result(name: string, after = 0): Promise<Json> {
    return this.waitFor((m) => m.type === 'event' && m.data.kind === 'command_result' && m.data.name === name && m.seq >= after);
  }

  lastSeq(): number {
    return this.msgs.length > 0 ? (this.msgs[this.msgs.length - 1] as Json).seq : 0;
  }
}

const sleep = (ms: number): Promise<void> => new Promise((r) => setTimeout(r, ms));

describe('mock runtime', () => {
  let mock: MockRuntime;
  let wsUrl: string;

  beforeAll(async () => {
    mock = new MockRuntime({ port: 0, recordSent: true, peripheralTimeoutMs: 250 });
    await mock.start();
    wsUrl = `ws://127.0.0.1:${mock.port}/ws/v1`;
  });

  afterAll(async () => {
    await mock.stop();
  });

  it('serves healthz, the exact manifest bytes and blobs, and rejects bad blob names', async () => {
    const h = await fetch(`${mock.url}/healthz`);
    expect(h.status).toBe(200);
    expect(await h.json()).toEqual({ status: 'ok' });
    const man = new Uint8Array(await (await fetch(`${mock.url}/api/v1/case/manifest`)).arrayBuffer());
    expect(createHash('sha256').update(man).digest('hex')).toBe(mock.bundle.manifestSha256);
    const [name, bytes] = [...mock.bundle.blobs.entries()][0] as [string, Uint8Array];
    const b = await fetch(`${mock.url}/api/v1/case/blobs/${name}`);
    expect(b.status).toBe(200);
    expect(new Uint8Array(await b.arrayBuffer()).length).toBe(bytes.length);
    for (const bad of ['Upper.bin', '%2e%2e%2fpackage.json', '.hidden', 'missing.bin']) {
      expect((await fetch(`${mock.url}/api/v1/case/blobs/${bad}`)).status).toBe(404);
    }
  });

  it('closes with hello_required when the first message is not hello', async () => {
    const c = await TestClient.open(wsUrl);
    c.send(c.m.ping());
    const e = await c.waitFor((m) => m.type === 'error');
    expect(e.data).toMatchObject({ code: 'hello_required', fatal: true });
    for (let i = 0; i < 100 && c.closeCode === null; i++) await sleep(10);
    expect(c.closeCode).toBe(1008);
  });

  it('runs a full controller session; every server message validates against the contract', async () => {
    const a = await TestClient.open(wsUrl);
    a.send(a.m.hello('controller'));
    const hello = await a.waitFor((m) => m.type === 'hello');
    const hd = hello.data as ServerHelloData;
    expect(hello.seq).toBe(0);
    expect(hd.granted_role).toBe('controller');
    // Addendum: the view_set actually sent must validate against view-set-description.
    expect(schemas.check('view-set-description', hd.display.view_set)).toBeNull();
    expect(hd.display.view_set.views.length).toBeGreaterThan(1);
    await a.waitFor((m) => m.type === 'scene_state');
    expect(a.bins.length).toBeGreaterThan(1);
    // On connecting: SURFACE_TOPOLOGY, then one PARTICLE_POSITIONS even though sim.active is
    // false (ws-protocol section 8), both before the first scene_state.
    const topo = decodeBinaryFrame(a.bins[0] as Uint8Array);
    expect(topo.ok && topo.frame.kind).toBe('topology');
    const pos = decodeBinaryFrame(a.bins[1] as Uint8Array);
    expect(pos.ok && pos.frame.kind).toBe('positions');
    const firstState = a.msgs.find((m) => m.type === 'scene_state') as Json;
    expect(firstState.data.sim.active).toBe(false);
    expect(pos.ok && pos.frame.count).toBe(firstState.data.sim.particle_count);

    // A second controller request gets observer and may not send commands.
    const b = await TestClient.open(wsUrl);
    b.send(b.m.hello('controller'));
    expect((await b.waitFor((m) => m.type === 'hello')).data.granted_role).toBe('observer');
    b.send(b.m.command(cmd.setTool('measure')));
    expect((await b.waitFor((m) => m.type === 'error')).data.code).toBe('not_permitted');

    // Non-fatal protocol errors.
    a.send('{"type":"ping","type":"ping","seq":1,"t_ns":0,"data":{}}');
    expect((await a.waitFor((m) => m.type === 'error' && m.data.code === 'invalid_json')).data.fatal).toBe(false);
    a.send({ type: 'teleport', seq: 2, t_ns: 0, data: {} });
    await a.waitFor((m) => m.type === 'error' && m.data.code === 'unknown_type');
    a.send({ type: 'command', seq: 3, t_ns: 0, data: { name: 'set_tool', params: { tool: 'laser' } } });
    expect((await a.waitFor((m) => m.type === 'error' && m.data.code === 'invalid_message')).data.ref_seq).toBe(3);

    // Session start: identity confirmation, operator, then start_session.
    let s0 = a.lastSeq();
    a.send(a.m.command(cmd.startSession()));
    expect((await a.result('start_session', s0)).data.reason).toBe('identity_not_confirmed');
    const c = hd.case;
    if (!c) throw new Error('mock hello without a case');
    a.send(a.m.command(cmd.confirmCaseIdentity(c.case_id, c.case_version, c.manifest_sha256)));
    a.send(a.m.command(cmd.setOperator('operator-1')));
    s0 = a.lastSeq();
    a.send(a.m.command(cmd.startSession()));
    const started = await a.result('start_session', s0);
    expect(started.data.status).toBe('applied');
    expect(typeof started.data.result.session_id).toBe('string');

    // Peripheral connected, rehearsal mode, resect armed.
    const periph = { connected: true, clutch_pressed: false, stop_asserted: false, aux_pressed: false };
    const keepAlive = setInterval(() => a.send(a.m.peripheralState(periph)), 40);
    try {
      a.send(a.m.peripheralState(periph));
      await a.waitFor((m) => m.type === 'scene_state' && m.data.supervisor.state === 'active');
      a.send(a.m.command(cmd.setMode('rehearsal')));
      a.send(a.m.command(cmd.setTool('resect')));
      s0 = a.lastSeq();
      a.send(a.m.command(cmd.armTool('resect')));
      expect((await a.result('arm_tool', s0)).data.status).toBe('applied');
      await a.waitFor((m) => m.type === 'event' && m.data.kind === 'tool_arming' && m.data.armed === true);

      // Place the pinch point of the right hand on the hard-limit landmark (table frame).
      const hands = new VirtualHands(lib, { transitionMs: 0 });
      hands.setPose('right', 'pinch', 0);
      const probe = hands.sample(0).find((h) => h.handedness === 'right');
      if (!probe) throw new Error('no right hand');
      const j5 = probe.joints[5] as Vec3;
      const j10 = probe.joints[10] as Vec3;
      const pinchNow: Vec3 = [(j5[0] + j10[0]) / 2, (j5[1] + j10[1]) / 2, (j5[2] + j10[2]) / 2];
      const hl = mock.bundle.hardLimit.center;
      const target: Vec3 = [hl[0], hl[1] + 0.15, hl[2]];
      const pos = hands.position('right');
      hands.setPosition('right', [pos[0] + target[0] - pinchNow[0], pos[1] + target[1] - pinchNow[1], pos[2] + target[2] - pinchNow[2]]);
      periph.clutch_pressed = true;
      a.send(a.m.peripheralState(periph));
      for (let k = 1; k <= 20; k++) {
        a.send(a.m.handFrame(hands.frame(k, performanceClockNs(), k * 16)));
        await sleep(16);
      }
      const risk = await a.waitFor((m) => m.type === 'event' && m.data.kind === 'risk' && m.data.action === 'raised');
      expect(risk.data.risk.kind).toBe('hard_limit_violated');
      const st = await a.waitFor((m) => m.type === 'scene_state' && m.data.sim.topology_version > 0 && m.data.sim.removed_tet_count > 0);
      expect(st.data.sim.removed_volume_mm3).toBeGreaterThan(0);
      expect(st.data.input_ref).not.toBeNull();
      const kinds = a.bins.map((x) => decodeBinaryFrame(x)).map((d) => (d.ok ? `${d.frame.kind}:${d.frame.version}` : 'bad'));
      expect(kinds).toContain('topology:1');
      expect(kinds.some((k) => k.startsWith('positions:'))).toBe(true);
      expect(kinds).not.toContain('bad');

      s0 = a.lastSeq();
      a.send(a.m.command(cmd.acknowledgeRisk(risk.data.risk.risk_id)));
      expect((await a.result('acknowledge_risk', s0)).data.status).toBe('applied');
      s0 = a.lastSeq();
      a.send(a.m.command(cmd.undo()));
      expect((await a.result('undo', s0)).data.status).toBe('applied');
    } finally {
      clearInterval(keepAlive);
    }

    // Peripheral silence: after the timeout the runtime treats it as lost (fail-safe).
    const lost = await a.waitFor((m) => m.type === 'scene_state' && m.data.peripheral.connected === false && m.seq > a.lastSeq() - 5);
    expect(lost.data.supervisor.state).toBe('stopped');
    expect(lost.data.tool_armed).toBe(false);

    s0 = a.lastSeq();
    a.send(a.m.command(cmd.endSession()));
    const ended = await a.result('end_session', s0);
    expect(ended.data.status).toBe('applied');
    expect(ended.data.result.record_count).toBeGreaterThan(0);
    await a.waitFor((m) => m.type === 'latency_report', 2500);
    a.send(a.m.ping());
    await a.waitFor((m) => m.type === 'pong');

    // Every message the mock sent, to both clients, validates against ws-server-message.
    const failures = mock.sent.map((s) => schemas.check('ws-server-message', s.msg)).filter((e) => e !== null);
    expect(failures).toEqual([]);
    expect(mock.sent.length).toBeGreaterThan(20);
    // Server seq has no gaps on each connection.
    for (const cl of [a, b]) cl.msgs.forEach((m, i) => expect(m.seq).toBe(i));
    // What the mock received: only the three deliberately broken messages and B's command failed.
    const rejected = mock.received.filter((r) => r.error !== null).map((r) => r.error);
    expect(rejected).toEqual(expect.arrayContaining(['invalid_json', 'unknown_type', 'invalid_message', 'not_permitted', 'hello_required']));
    a.ws.close();
    b.ws.close();
  }, 20_000);
});
