// Protocol conformance check of a RUNNING runtime (the real starkpel-edge or the mock) with the
// simulator's own message builders and decoders:
//   node tools/check-runtime.ts --url http://127.0.0.1:8765
// It connects as controller, sends peripheral_state and hand_frame as the viewer does, issues
// every runtime command the viewer can build (16 names, 36 commands), validates every server
// text message against ws-server-message (ajv, Draft 2020-12) and the view_set against
// view-set-description, decodes every binary frame with the viewer's SPK1 decoder, and fails
// (exit code 1) on any server `error`, schema failure, sequence gap, discarded binary frame or
// command without its command_result. The runtime must have a case with a simulation region
// and must not require a rehearsal ticket (for example edge/config/dev-web-simulator.toml).
// It starts and ends a session on that runtime. Development tool, not part of `pnpm test`.

import { parseArgs } from 'node:util';
import WebSocket, { type RawData } from 'ws';
import { poseLibraryFromVector, type HandPoseVector } from '../src/hands/model.ts';
import { VirtualHands } from '../src/hands/virtual-hands.ts';
import { ClientMessenger, cmd, performanceClockNs, skippedPlan } from '../src/protocol/messages.ts';
import type { PeripheralInputs, RuntimeCommand } from '../src/protocol/types.ts';
import { SceneStore } from '../src/state/store.ts';
import { loadSchemas, readContractJson } from './contracts.ts';

// `pnpm check-runtime -- --url …` forwards the `--` separator; accept it as well as the plain form.
const argv = process.argv.slice(2);
if (argv[0] === '--') argv.shift();
const { values } = parseArgs({ args: argv, options: { url: { type: 'string', default: 'http://127.0.0.1:8765' } }, strict: true });
const base = String(values.url).replace(/\/$/, '');
const sleep = (ms: number): Promise<void> => new Promise((r) => setTimeout(r, ms));
const problems: string[] = [];

const schemas = loadSchemas();
const hands = new VirtualHands(poseLibraryFromVector(readContractJson('vectors/hand-poses.json') as HandPoseVector));
const store = new SceneStore();
const m = new ClientMessenger();
const results = new Map<number, { status: string; reason: string | null }>();
const errors: { code: string; message: string; ref_seq: number | null }[] = [];
const counts = new Map<string, number>();
let lastSeq = -1;

const ws = new WebSocket(`${base.replace(/^http/, 'ws')}/ws/v1`);
ws.binaryType = 'arraybuffer';
const toBytes = (data: RawData): Uint8Array =>
  Array.isArray(data) ? new Uint8Array(Buffer.concat(data)) : data instanceof ArrayBuffer ? new Uint8Array(data) : new Uint8Array(data);
ws.on('message', (data: RawData, isBinary: boolean) => {
  const bytes = toBytes(data);
  if (isBinary) {
    store.onBinary(bytes.slice().buffer);
    return;
  }
  const msg = JSON.parse(new TextDecoder().decode(bytes)) as { type: string; seq: number; data: any };
  counts.set(msg.type, (counts.get(msg.type) ?? 0) + 1);
  if (lastSeq >= 0 && msg.seq !== lastSeq + 1) problems.push(`server seq gap ${lastSeq} -> ${msg.seq}`);
  lastSeq = msg.seq;
  const bad = schemas.check('ws-server-message', msg);
  if (bad) problems.push(`${msg.type} does not validate against ws-server-message: ${bad}`);
  if (msg.type === 'hello') store.onHello(msg.data);
  else if (msg.type === 'scene_state') store.onSceneState(msg.seq, msg.data);
  else if (msg.type === 'error') errors.push(msg.data);
  else if (msg.type === 'event' && msg.data.kind === 'command_result' && msg.data.ref_seq !== null) results.set(msg.data.ref_seq, msg.data);
});
ws.on('error', (e) => {
  console.error(`cannot connect to ${base}: ${e.message}`);
  process.exit(2);
});
await new Promise((r) => ws.once('open', r));
const send = <T>(o: T): T => {
  ws.send(JSON.stringify(o));
  return o;
};

send(m.hello('controller'));
for (let i = 0; i < 200 && (!store.hello || !store.latest); i++) await sleep(20);
const hello = store.hello;
if (!hello || !store.latest) {
  console.error('no hello and scene_state from the runtime');
  process.exit(1);
}
const vs = schemas.check('view-set-description', hello.display.view_set);
if (vs) problems.push(`hello.display.view_set does not validate against view-set-description: ${vs}`);
if (hello.granted_role !== 'controller') problems.push(`granted_role ${hello.granted_role}: another controller is connected`);
console.log(`hello: ${hello.server.name} ${hello.server.version}, role ${hello.granted_role}, inputs ${JSON.stringify(hello.inputs)}`);

let periph: PeripheralInputs = { connected: true, clutch_pressed: false, stop_asserted: false, aux_pressed: false };
let frameId = 0;
const pTimer = hello.inputs.peripheral_state_accepted
  ? setInterval(() => send(m.peripheralState(periph)), Math.max(10, Math.floor(hello.inputs.peripheral_timeout_ms / 5)))
  : null;
const hTimer = hello.inputs.hand_frames_accepted
  ? setInterval(() => send(m.handFrame({ frame_id: ++frameId, t_capture_ns: performanceClockNs(), source: 'sim.ws', hands: hands.sample(performance.now()) })), 1000 / 60)
  : null;
send(m.ping());
await sleep(300);

const log: string[] = [];
async function run(c: RuntimeCommand): Promise<string> {
  const msg = send(m.command(c));
  for (let i = 0; i < 200 && !results.has(msg.seq); i++) await sleep(10);
  const r = results.get(msg.seq);
  const err = errors.find((e) => e.ref_seq === msg.seq);
  if (err) problems.push(`${c.name}: error ${err.code} ${err.message}`);
  if (!r) problems.push(`${c.name}: no command_result with ref_seq ${msg.seq}`);
  const line = `${c.name} ${JSON.stringify(c.params)} -> ${r ? `${r.status}${r.reason ? ` (${r.reason})` : ''}` : 'no result'}`;
  log.push(line);
  return r?.status ?? 'none';
}

const c = hello.case;
if (!c) {
  console.error('the runtime has no case loaded');
  process.exit(1);
}
const users = store.latest.session.authorized_users;
await run(cmd.confirmCaseIdentity(c.case_id, c.case_version, c.manifest_sha256));
await run(cmd.setOperator(users[0]?.user_id ?? 'nobody'));
await run(cmd.startSession());
await run(cmd.submitPlan('baseline', { skipped: false, approach: 'test', depth_mm: 12, length_mm: 30, width_mm: 15, changed: null }));
await run(cmd.playback({ playing: false }));
await run(cmd.playback({ phase: 0 }));
await run(cmd.playback({ speed: 0.5 }));
await run(cmd.playback({ playing: true, speed: 1 }));
await run(cmd.setMode('rehearsal'));
for (const t of ['navigate', 'clip', 'measure', 'annotate', 'retract', 'incise', 'resect'] as const) await run(cmd.setTool(t));
await run(cmd.armTool('resect'));
const armed = store.latest.tool_armed;
await run(cmd.disarmTool());
await run(cmd.acknowledgeRisk(1));
await run(cmd.undo());
await run(cmd.snapshot('save', 'a'));
await run(cmd.snapshot('restore', 'b'));
await run(cmd.snapshot('restore', 'a'));
await run(cmd.snapshot('save', 'b'));
await run(cmd.startRecording('check'));
await run(cmd.stopRecording());
await run(cmd.startRecording(null));
await run(cmd.stopRecording());
await run(cmd.reset('view'));
await run(cmd.reset('rehearsal'));
await run(cmd.setOperator(users[1]?.user_id ?? users[0]?.user_id ?? 'nobody'));
await run(cmd.reset('all'));
await run(cmd.setMode('function'));
await run(cmd.submitPlan('final', skippedPlan()));
await run(cmd.endSession());
await run(cmd.submitPlan('final', { skipped: false, approach: null, depth_mm: null, length_mm: 5, width_mm: null, changed: true }));

// Stop: the runtime reports it in scene_state.peripheral.
periph = { ...periph, stop_asserted: true };
await sleep(300);
const stopSeen = store.latest.peripheral.stop_asserted;
periph = { ...periph, stop_asserted: false };
await sleep(300);
if (pTimer) clearInterval(pTimer);
if (hTimer) clearInterval(hTimer);
await sleep(Math.max(300, hello.inputs.peripheral_timeout_ms * 3));
const lostSeen = !store.latest.peripheral.connected;
ws.close();

for (const l of log) console.log(l);
const k = store.counters;
const discarded = Object.values(k.binaryDiscarded).reduce((a, b) => a + (b ?? 0), 0);
if (discarded > 0) problems.push(`binary frames discarded: ${JSON.stringify(k.binaryDiscarded)}`);
if (!store.simGeometry) problems.push('no coherent PARTICLE_POSITIONS / SURFACE_TOPOLOGY pair received');
if (!armed) problems.push('arm_tool did not arm the resect tool');
if (hello.inputs.peripheral_state_accepted && !stopSeen) problems.push('stop sent by peripheral_state not reported in scene_state.peripheral');
if (hello.inputs.peripheral_state_accepted && !lostSeen) problems.push('peripheral not reported lost after peripheral_state stopped');
console.log(`server text messages: ${JSON.stringify(Object.fromEntries(counts))}`);
console.log(`binary frames: accepted ${k.binaryAccepted}, ignored ${k.binaryIgnored}, discarded ${discarded}`);
console.log(`server errors: ${errors.length}; commands: ${log.length}`);
if (problems.length > 0) {
  console.log(`FAILED (${problems.length}):\n- ${problems.join('\n- ')}`);
  process.exit(1);
}
console.log('OK: every message conforms; every command got its command_result.');
process.exit(0);
