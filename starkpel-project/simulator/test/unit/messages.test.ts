import { describe, expect, it } from 'vitest';
import { ClientMessenger, cmd, normalizePlan, skippedPlan } from '../../src/protocol/messages.ts';
import type { ClientMessage, RuntimeCommand } from '../../src/protocol/types.ts';
import { COMMAND_NAMES, TOOLS } from '../../src/protocol/types.ts';
import { loadSchemas, readContractJson } from '../../tools/contracts.ts';

const schemas = loadSchemas();
const check = (m: ClientMessage) => schemas.check('ws-client-message', m);

function clock(): () => number {
  let t = 1_000_000;
  return () => (t += 1_234_567);
}

/** One instance of every runtime command, built with the simulator's own builders. */
export function allCommands(): RuntimeCommand[] {
  return [
    ...TOOLS.map((t) => cmd.setTool(t)),
    cmd.setMode('function'),
    cmd.setMode('rehearsal'),
    cmd.playback({ playing: true }),
    cmd.playback({ phase: 3.5 }),
    cmd.playback({ speed: 0.5 }),
    cmd.playback({ playing: false, phase: 0, speed: 4 }),
    cmd.undo(),
    cmd.reset('view'),
    cmd.reset('rehearsal'),
    cmd.reset('all'),
    cmd.snapshot('save', 'a'),
    cmd.snapshot('restore', 'b'),
    cmd.startRecording(null),
    cmd.startRecording('Toma 1'),
    cmd.startRecording('   '),
    cmd.stopRecording(),
    cmd.armTool('resect'),
    cmd.armTool('incise'),
    cmd.disarmTool(),
    cmd.acknowledgeRisk(1),
    cmd.setOperator('operator-1'),
    cmd.submitPlan('baseline', {
      skipped: false,
      approach: 'transaortic',
      depth_mm: 12,
      length_mm: 35,
      width_mm: 18,
      changed: true,
    }),
    cmd.submitPlan('baseline', skippedPlan()),
    cmd.submitPlan('final', { skipped: false, approach: null, depth_mm: null, length_mm: 40, width_mm: null, changed: null }),
    cmd.submitPlan('final', skippedPlan()),
    cmd.confirmCaseIdentity('0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f', 1, 'a'.repeat(64)),
    cmd.startSession(),
    cmd.endSession(),
  ];
}

describe('client messages validate against ws-client-message (ajv, Draft 2020-12)', () => {
  it('covers all 16 command names', () => {
    const names = new Set(allCommands().map((c) => c.name));
    expect([...names].sort()).toEqual([...COMMAND_NAMES].sort());
  });

  it('every command message is valid', () => {
    const m = new ClientMessenger(clock());
    for (const c of allCommands()) {
      const msg = m.command(c);
      expect(check(msg), JSON.stringify(c)).toBeNull();
    }
  });

  it('hello, ping and peripheral_state are valid; seq starts at 0 and increments', () => {
    const m = new ClientMessenger(clock());
    const h = m.hello('controller');
    expect(h.seq).toBe(0);
    expect(check(h)).toBeNull();
    expect(check(m.hello('observer', { particle_positions: false, surface_topology: false }))).toBeNull();
    const p = m.ping();
    expect(p.seq).toBe(2);
    expect(check(p)).toBeNull();
    for (const connected of [true, false])
      for (const clutch of [true, false])
        for (const stop of [true, false])
          for (const aux of [true, false]) {
            const msg = m.peripheralState({ connected, clutch_pressed: clutch, stop_asserted: stop, aux_pressed: aux });
            expect(check(msg)).toBeNull();
            if (!connected) expect(msg.data).toEqual({ connected: false, clutch_pressed: false, stop_asserted: true, aux_pressed: false });
          }
  });

  it('hand_frame with vector joints is valid and t_capture_ns never exceeds t_ns', () => {
    const poses = readContractJson('vectors/hand-poses.json') as { right: Record<string, { joints: number[][] }> };
    const joints = (poses.right['open']?.joints ?? []) as [number, number, number][];
    const m = new ClientMessenger(() => 5_000);
    const msg = m.handFrame({
      frame_id: 7,
      t_capture_ns: 9_000_000, // later than the clock: clamped
      source: 'sim.ws',
      hands: [{ handedness: 'right', confidence: 1, joints }],
    });
    expect(msg.data.t_capture_ns).toBeLessThanOrEqual(msg.t_ns);
    expect(check(msg)).toBeNull();
    const empty = m.handFrame({ frame_id: 8, t_capture_ns: 1, source: 'sim.ws', hands: [] });
    expect(check(empty)).toBeNull();
  });

  it('the schema really rejects bad messages (the validator is not vacuous)', () => {
    const m = new ClientMessenger(clock());
    const bad = m.command({ name: 'arm_tool', params: { tool: 'navigate' } } as unknown as RuntimeCommand);
    expect(check(bad)).not.toBeNull();
    const badPlan = m.command({
      name: 'submit_plan',
      params: { stage: 'baseline', plan: { ...skippedPlan(), skipped: false, changed: true } },
    });
    expect(check(badPlan)).not.toBeNull();
  });

  it('normalizePlan enforces the stage rules', () => {
    const p = { skipped: false, approach: ' x ', depth_mm: 2000, length_mm: -1, width_mm: Number.NaN, changed: null };
    expect(normalizePlan('baseline', p)).toEqual({ skipped: false, approach: 'x', depth_mm: 1000, length_mm: 0, width_mm: null, changed: null });
    expect(normalizePlan('final', p).changed).toBe(false);
    expect(normalizePlan('final', { ...p, skipped: true })).toEqual(skippedPlan());
    expect(() => cmd.playback({})).toThrow();
  });
});
