import { describe, expect, it } from 'vitest';
import { readdirSync } from 'node:fs';
import { join } from 'node:path';
import {
  blendBonePreserving,
  blendLinear,
  BONES,
  distance,
  JOINT_PARENTS,
  mirrorToLeft,
  palmNormal,
  pinchAperture,
  placeJoints,
  poseLibraryFromVector,
  POSE_NAMES,
  quatFromAxisAngle,
  type HandPoseVector,
  type Joints,
} from '../../src/hands/model.ts';
import { VirtualHands, WORK_VOLUME } from '../../src/hands/virtual-hands.ts';
import { CompiledScript, ScriptError, validateScript } from '../../src/hands/script-player.ts';
import { ClientMessenger } from '../../src/protocol/messages.ts';
import type { Vec3 } from '../../src/protocol/types.ts';
import { CONTRACTS_DIR, loadSchemas, readContractJson } from '../../tools/contracts.ts';

const vector = readContractJson('vectors/hand-poses.json') as HandPoseVector & {
  right: Record<string, { joints: number[][]; features: { palm_normal: number[]; pinch_aperture_m: number } }>;
  left_check: { pose: string; joints: number[][]; features: { palm_normal: number[] } };
};
const lib = poseLibraryFromVector(vector);
const schemas = loadSchemas();

const chainBones = JOINT_PARENTS.flatMap((p, j) => (p >= 0 ? [[p, j] as const] : []));
function boneLengths(j: Joints): number[] {
  return chainBones.map(([p, c]) => distance(j[p] as Vec3, j[c] as Vec3));
}
const reference = boneLengths(lib.open);

describe('canonical hand from contracts/vectors/hand-poses.json', () => {
  it('has five poses of 26 joints in metres', () => {
    for (const pose of POSE_NAMES) {
      expect(lib[pose]).toHaveLength(26);
      for (const p of lib[pose]) for (const x of p) expect(Math.abs(x)).toBeLessThan(0.3);
      expect(lib[pose][0]).toEqual([0, 0, 0]); // palm joint at the origin
    }
    expect(BONES.length).toBe(25);
  });
  it('has the same bone lengths in every pose', () => {
    for (const pose of POSE_NAMES) {
      boneLengths(lib[pose]).forEach((l, i) => expect(Math.abs(l - (reference[i] as number))).toBeLessThan(2e-6));
    }
  });
  it('matches the features of the vector (pinch aperture, palm normal)', () => {
    for (const pose of POSE_NAMES) {
      const f = vector.right[pose]!.features;
      expect(pinchAperture(lib[pose])).toBeCloseTo(f.pinch_aperture_m, 5);
      const n = palmNormal(lib[pose], 'right');
      n.forEach((x, i) => expect(x).toBeCloseTo(f.palm_normal[i] as number, 5));
    }
  });
  it('builds the left hand by reflection across the YZ plane (left_check)', () => {
    const left = mirrorToLeft(lib.pinch);
    left.forEach((p, i) => p.forEach((x, k) => expect(x).toBeCloseTo(vector.left_check.joints[i]![k] as number, 6)));
    const n = palmNormal(left, 'left');
    n.forEach((x, i) => expect(x).toBeCloseTo(vector.left_check.features.palm_normal[i] as number, 5));
    // the palm normal of a mirrored hand points out of the palm too (towards -Y)
    expect(n[1]).toBeLessThan(-0.9);
  });
  it('places joints as p + rotate(q, canonical)', () => {
    const q = quatFromAxisAngle([0, 1, 0], Math.PI / 2);
    const placed = placeJoints(lib.point, [0.1, 0.2, 0.3], q);
    expect(placed[0]).toEqual([0.1, 0.2, 0.3]);
    // +90 deg about +Y maps -Z (finger direction) to -X
    const tip = placed[10] as Vec3;
    expect(tip[0]).toBeLessThan(0.1 - 0.1);
    boneLengths(placed).forEach((l, i) => expect(l).toBeCloseTo(reference[i] as number, 5));
  });
});

describe('pose blending keeps bone lengths', () => {
  it('bone-preserving blend: exact key poses at the ends, stable bones in between', () => {
    for (const a of POSE_NAMES)
      for (const b of POSE_NAMES) {
        const A = lib[a];
        const B = lib[b];
        blendBonePreserving(A, B, 0).forEach((p, i) => p.forEach((x, k) => expect(x).toBeCloseTo(A[i]![k]!, 9)));
        blendBonePreserving(A, B, 1).forEach((p, i) => p.forEach((x, k) => expect(x).toBeCloseTo(B[i]![k]!, 9)));
        for (const w of [0.2, 0.5, 0.8]) {
          boneLengths(blendBonePreserving(A, B, w)).forEach((l, i) => expect(Math.abs(l - (reference[i] as number))).toBeLessThan(3e-6));
        }
      }
  });
  it('a joint-by-joint linear blend would shorten bones (why it is not used interactively)', () => {
    const mid = boneLengths(blendLinear(lib.open, lib.fist, 0.5));
    const worst = Math.max(...mid.map((l, i) => ((reference[i] as number) - l) / (reference[i] as number)));
    expect(worst).toBeGreaterThan(0.05);
  });
});

describe('virtual hands', () => {
  it('produce valid hand frames (hand-frame and ws-client-message schemas)', () => {
    const vh = new VirtualHands(lib, { transitionMs: 100 });
    vh.setPresent('left', true);
    vh.setPose('right', 'pinch', 0);
    vh.setPose('left', 'flat', 0);
    const m = new ClientMessenger(() => 10_000_000);
    for (const t of [0, 30, 50, 70, 100, 200]) {
      const f = vh.frame(t, 9_000_000, t);
      expect(f.hands.map((h) => h.handedness)).toEqual(['left', 'right']);
      expect(schemas.check('hand-frame', f)).toBeNull();
      expect(schemas.check('ws-client-message', m.handFrame(f))).toBeNull();
      for (const h of f.hands) boneLengths(h.joints).forEach((l, i) => expect(Math.abs(l - (reference[i] as number))).toBeLessThan(3e-6));
    }
  });
  it('blend smoothly from the current shape when the pose changes mid-transition', () => {
    const vh = new VirtualHands(lib, { transitionMs: 100 });
    vh.setPose('right', 'fist', 0);
    const before = vh.canonicalAt('right', 50);
    vh.setPose('right', 'open', 50);
    const after = vh.canonicalAt('right', 50);
    after.forEach((p, i) => p.forEach((x, k) => expect(x).toBeCloseTo(before[i]![k]!, 9)));
    expect(vh.canonicalAt('right', 1000)).toEqual(lib.open);
  });
  it('keep the hand inside the work volume and mirror the left hand', () => {
    const vh = new VirtualHands(lib);
    vh.setPosition('right', [5, -5, 5]);
    expect(vh.position('right')).toEqual([WORK_VOLUME.maxX, WORK_VOLUME.minY, WORK_VOLUME.maxZ]);
    vh.setPresent('left', true);
    vh.setPresent('right', false);
    vh.setPosition('left', [0, 0.2, 0]);
    const [left] = vh.sample(1000);
    expect(left?.handedness).toBe('left');
    expect(left?.joints[5]?.[0]).toBeCloseTo(-(lib.open[5]![0] as number), 9); // thumb on +X for the left hand
  });
});

describe('input-script player', () => {
  const validDir = join(CONTRACTS_DIR, 'examples', 'valid', 'input-script');
  const invalidDir = join(CONTRACTS_DIR, 'examples', 'invalid', 'input-script');

  for (const f of readdirSync(validDir).filter((x) => x.endsWith('.json'))) {
    it(`compiles the valid example ${f} and generates valid frames`, () => {
      const doc = readContractJson(`examples/valid/input-script/${f}`);
      const s = new CompiledScript(validateScript(doc), lib);
      expect(s.frameCount).toBe(Math.floor((s.durationMs * s.frameRateHz) / 1000) + 1);
      for (let k = 0; k < s.frameCount; k += 7) {
        const frame = { frame_id: k, t_capture_ns: Math.round(s.frameTimeMs(k) * 1e6), source: 'sim.ws', hands: s.handsAtFrame(k) };
        expect(schemas.check('hand-frame', frame)).toBeNull();
      }
    });
  }
  for (const f of readdirSync(invalidDir).filter((x) => x.endsWith('.json') && x !== 'expectations.json')) {
    it(`rejects the invalid example ${f}`, () => {
      expect(() => validateScript(readContractJson(`examples/invalid/input-script/${f}`))).toThrow(ScriptError);
    });
  }
  const base = {
    script_format: 1,
    name: 'unit',
    description: 'unit test',
    hand_frame_rate_hz: 10,
    duration_ms: 1000,
  };
  it('rejects steps out of order or after duration_ms (section 6)', () => {
    const order = [
      { t_ms: 500, action: 'peripheral', clutch: true },
      { t_ms: 400, action: 'peripheral', clutch: false },
    ];
    expect(() => validateScript({ ...base, steps: order })).toThrow(/non-decreasing/);
    expect(() => validateScript({ ...base, steps: [{ t_ms: 1001, action: 'hand_remove', hand: 'left' }] })).toThrow(/after duration/);
  });
  it('follows the interpolation rules (step, linear, smoothstep, removal, last keyframe wins)', () => {
    const doc = {
      ...base,
      steps: [
        { t_ms: 0, action: 'hand_pose', hand: 'right', pose: 'open', position: [0, 0.2, 0], interpolation: 'step', confidence: 0.5 },
        { t_ms: 400, action: 'hand_pose', hand: 'right', pose: 'open', position: [0.1, 0.2, 0], interpolation: 'linear' },
        { t_ms: 800, action: 'hand_pose', hand: 'right', pose: 'open', position: [0.1, 0.2, 0.1], interpolation: 'smoothstep' },
        { t_ms: 900, action: 'hand_remove', hand: 'right' },
        { t_ms: 100, action: 'hand_pose', hand: 'left', pose: 'flat', position: [0, 0.3, 0], interpolation: 'step' },
      ].sort((a, b) => a.t_ms - b.t_ms),
    };
    const s = new CompiledScript(validateScript(doc), lib);
    const palm = (k: number, hand = 'right') => s.handsAtFrame(k).find((h) => h.handedness === hand)?.joints[0];
    expect(s.handsAtFrame(0).map((h) => h.handedness)).toEqual(['right']);
    expect(s.handsAtFrame(0)[0]?.confidence).toBe(0.5);
    expect(palm(2)?.[0]).toBeCloseTo(0.05, 9); // linear, u = 0.5
    expect(s.handsAtFrame(4).find((h) => h.handedness === 'right')?.confidence).toBe(1);
    expect(palm(6)?.[2]).toBeCloseTo(0.1 * 0.5, 9); // smoothstep at u = 0.5 is 0.5
    expect(palm(5)?.[2]).toBeCloseTo(0.1 * (3 * 0.0625 - 2 * 0.015625), 9); // u = 0.25
    expect(palm(9)).toBeUndefined(); // removed at 900 ms
    expect(s.handsAtFrame(1).map((h) => h.handedness)).toEqual(['left', 'right']);
    expect(s.handsAtFrame(11)).toEqual([]);
    const ev = s.eventsBetween(-1, 1000);
    expect(ev).toEqual([]);
  });
  it('tracks the peripheral with the fail-safe rule', () => {
    const doc = {
      ...base,
      steps: [
        { t_ms: 0, action: 'peripheral', clutch: true },
        { t_ms: 100, action: 'peripheral', connected: false },
        { t_ms: 200, action: 'peripheral', connected: true },
      ],
    };
    const s = new CompiledScript(validateScript(doc), lib);
    const ev = s.eventsBetween(-1, 1000).map((e) => (e.kind === 'peripheral' ? e.inputs : null));
    expect(ev).toEqual([
      { connected: true, clutch_pressed: true, stop_asserted: false, aux_pressed: false },
      { connected: false, clutch_pressed: false, stop_asserted: true, aux_pressed: false },
      { connected: true, clutch_pressed: true, stop_asserted: false, aux_pressed: false },
    ]);
  });
});
