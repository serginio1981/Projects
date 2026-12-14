// Synthetic hand model (contracts/specs/coordinate-frames.md section 8.3). The canonical poses
// come from contracts/vectors/hand-poses.json: a RIGHT hand, palm joint at the origin, palm
// towards -Y, fingers towards -Z, thumb on the -X side. The left hand is the mirror image across
// the YZ plane. Placement: joint_table[i] = p + rotate(q, canonical[i]); for the left hand the
// mirror is applied first, then the rotation, then the translation.

import type { Handedness, Quat, Vec3 } from '../protocol/types.ts';

export const JOINT_COUNT = 26;
export const POSE_NAMES = ['open', 'pinch', 'fist', 'point', 'flat'] as const;
export type PoseName = (typeof POSE_NAMES)[number];

/**
 * Parent of each joint in the kinematic chains (-1 for the two roots, palm and wrist). The
 * thumb has metacarpal, proximal, distal and tip; the other fingers add an intermediate joint.
 */
export const JOINT_PARENTS: readonly number[] = [
  -1, -1, 1, 2, 3, 4, 1, 6, 7, 8, 9, 1, 11, 12, 13, 14, 1, 16, 17, 18, 19, 1, 21, 22, 23, 24,
];

/** Bones drawn by the viewer: every parent-child pair plus wrist-palm. */
export const BONES: readonly [number, number][] = [
  [1, 0],
  ...JOINT_PARENTS.flatMap((p, j): [number, number][] => (p >= 0 ? [[p, j]] : [])),
];

export type Joints = Vec3[];

export interface HandPoseVector {
  joint_names: string[];
  right: Record<string, { joints: number[][] }>;
}

export type PoseLibrary = Record<PoseName, Joints>;

/** Builds the pose library from the parsed hand-poses.json vector, checking its shape. */
export function poseLibraryFromVector(v: HandPoseVector): PoseLibrary {
  if (!Array.isArray(v.joint_names) || v.joint_names.length !== JOINT_COUNT) {
    throw new Error('hand-poses vector: expected 26 joint names');
  }
  const lib = {} as PoseLibrary;
  for (const name of POSE_NAMES) {
    const joints = v.right[name]?.joints;
    if (!Array.isArray(joints) || joints.length !== JOINT_COUNT) throw new Error(`hand-poses vector: pose ${name} must have 26 joints`);
    lib[name] = joints.map((j) => {
      if (!Array.isArray(j) || j.length !== 3 || !j.every((x) => Number.isFinite(x))) {
        throw new Error(`hand-poses vector: bad joint in pose ${name}`);
      }
      return [j[0], j[1], j[2]] as Vec3;
    });
  }
  return lib;
}

export function cloneJoints(j: Joints): Joints {
  return j.map((p) => [p[0], p[1], p[2]] as Vec3);
}

/** Left-hand rule: (x, y, z) -> (-x, y, z) for every joint, indices kept. */
export function mirrorToLeft(j: Joints): Joints {
  return j.map((p) => [-p[0], p[1], p[2]] as Vec3);
}

export function canonicalFor(lib: PoseLibrary, pose: PoseName, hand: Handedness): Joints {
  const right = lib[pose];
  return hand === 'left' ? mirrorToLeft(right) : cloneJoints(right);
}

// ---------------------------------------------------------------------------------------------
// Vector and quaternion helpers ([x, y, z, w], active rotation v' = q v q*)

export function sub(a: Vec3, b: Vec3): Vec3 {
  return [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
}
export function add(a: Vec3, b: Vec3): Vec3 {
  return [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
}
export function scale(a: Vec3, s: number): Vec3 {
  return [a[0] * s, a[1] * s, a[2] * s];
}
export function dot(a: Vec3, b: Vec3): number {
  return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
}
export function cross(a: Vec3, b: Vec3): Vec3 {
  return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
}
export function length(a: Vec3): number {
  return Math.hypot(a[0], a[1], a[2]);
}
export function distance(a: Vec3, b: Vec3): number {
  return length(sub(a, b));
}
export function normalize(a: Vec3): Vec3 {
  const l = length(a);
  return l > 0 ? scale(a, 1 / l) : [0, 0, 0];
}

export const IDENTITY_QUAT: Quat = [0, 0, 0, 1];

/** Renormalizes; rejects quaternions with norm below 0.5 (coordinate-frames.md section 4). */
export function normalizeQuat(q: Quat): Quat {
  const n = Math.hypot(q[0], q[1], q[2], q[3]);
  if (!(n >= 0.5) || !Number.isFinite(n)) throw new RangeError('quaternion norm below 0.5');
  return [q[0] / n, q[1] / n, q[2] / n, q[3] / n];
}

export function rotate(q: Quat, v: Vec3): Vec3 {
  const u: Vec3 = [q[0], q[1], q[2]];
  const w = q[3];
  const t = scale(cross(u, v), 2);
  return add(add(v, scale(t, w)), cross(u, t));
}

export function quatFromAxisAngle(axis: Vec3, angleRad: number): Quat {
  const a = normalize(axis);
  const s = Math.sin(angleRad / 2);
  return [a[0] * s, a[1] * s, a[2] * s, Math.cos(angleRad / 2)];
}

/** Spherical interpolation along the shortest arc, result normalized. */
export function slerpQuat(a: Quat, b: Quat, w: number): Quat {
  let bb: Quat = b;
  let d = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
  if (d < 0) {
    bb = [-b[0], -b[1], -b[2], -b[3]];
    d = -d;
  }
  let k0: number;
  let k1: number;
  if (d > 0.9995) {
    k0 = 1 - w;
    k1 = w;
  } else {
    const th = Math.acos(Math.min(1, d));
    const s = Math.sin(th);
    k0 = Math.sin((1 - w) * th) / s;
    k1 = Math.sin(w * th) / s;
  }
  const r: Quat = [k0 * a[0] + k1 * bb[0], k0 * a[1] + k1 * bb[1], k0 * a[2] + k1 * bb[2], k0 * a[3] + k1 * bb[3]];
  return normalizeQuat(r);
}

function slerpDir(a: Vec3, b: Vec3, w: number): Vec3 {
  const d = Math.max(-1, Math.min(1, dot(a, b)));
  if (d > 0.9995) return normalize(add(scale(a, 1 - w), scale(b, w)));
  if (d < -0.9995) {
    // Opposite directions: no unique arc. Does not happen between the canonical poses.
    return w < 0.5 ? a : b;
  }
  const th = Math.acos(d);
  const s = Math.sin(th);
  return add(scale(a, Math.sin((1 - w) * th) / s), scale(b, Math.sin(w * th) / s));
}

// ---------------------------------------------------------------------------------------------
// Pose blending

/** Joint-by-joint linear blend (the rule of contracts/specs/input-script.md section 3). */
export function blendLinear(a: Joints, b: Joints, w: number): Joints {
  return a.map((p, i) => {
    const q = b[i] as Vec3;
    return [p[0] + (q[0] - p[0]) * w, p[1] + (q[1] - p[1]) * w, p[2] + (q[2] - p[2]) * w] as Vec3;
  });
}

/**
 * Blend that keeps bone lengths: roots are blended linearly, every other joint is placed from
 * its (already blended) parent along the spherical blend of the two bone directions, with the
 * blended bone length. With w = 0 or 1 it returns the key pose (up to rounding); in between,
 * bones do not shrink as they would with a joint-by-joint linear blend. Used for the smooth
 * transitions of the interactive virtual hands.
 */
export function blendBonePreserving(a: Joints, b: Joints, w: number): Joints {
  const out: Joints = new Array<Vec3>(JOINT_COUNT);
  for (let j = 0; j < JOINT_COUNT; j++) {
    const p = JOINT_PARENTS[j] as number;
    const ja = a[j] as Vec3;
    const jb = b[j] as Vec3;
    if (p < 0) {
      out[j] = [ja[0] + (jb[0] - ja[0]) * w, ja[1] + (jb[1] - ja[1]) * w, ja[2] + (jb[2] - ja[2]) * w];
      continue;
    }
    const va = sub(ja, a[p] as Vec3);
    const vb = sub(jb, b[p] as Vec3);
    const la = length(va);
    const lb = length(vb);
    const dir = la > 0 && lb > 0 ? slerpDir(scale(va, 1 / la), scale(vb, 1 / lb), w) : normalize(add(va, vb));
    out[j] = add(out[p] as Vec3, scale(dir, la + (lb - la) * w));
  }
  return out;
}

/** joint_table[i] = p + rotate(q, canonical[i]). */
export function placeJoints(canonical: Joints, position: Vec3, orientation: Quat = IDENTITY_QUAT): Joints {
  const q = normalizeQuat(orientation);
  return canonical.map((c) => add(position, rotate(q, c)));
}

/** Palm normal rule (coordinate-frames.md section 8.3): n points out of the palm. */
export function palmNormal(j: Joints, hand: Handedness): Vec3 {
  const u = sub(j[7] as Vec3, j[1] as Vec3);
  const v = sub(j[22] as Vec3, j[1] as Vec3);
  return normalize(hand === 'right' ? cross(u, v) : cross(v, u));
}

/** Distance between thumb tip (5) and index tip (10). */
export function pinchAperture(j: Joints): number {
  return distance(j[5] as Vec3, j[10] as Vec3);
}

/** Smoothstep weight 3u^2 - 2u^3 (input-script.md section 3). */
export function smoothstep(u: number): number {
  const x = Math.max(0, Math.min(1, u));
  return x * x * (3 - 2 * x);
}
