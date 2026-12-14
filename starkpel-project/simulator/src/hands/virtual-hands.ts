// Interactive virtual hands: the state behind the mouse and keyboard controls. Pure logic with
// the time injected, so it is unit-tested without a browser. Pose changes blend smoothly with
// blendBonePreserving (bone lengths stay constant during the transition).

import type { Hand, HandFrame, Handedness, Quat, Vec3 } from '../protocol/types.ts';
import {
  blendBonePreserving,
  canonicalFor,
  IDENTITY_QUAT,
  placeJoints,
  smoothstep,
  type Joints,
  type PoseLibrary,
  type PoseName,
} from './model.ts';

export const HAND_SOURCE = 'sim.ws';

/** Work volume of the virtual hands in the table frame (metres); provisional values. */
export const WORK_VOLUME = { minX: -0.35, maxX: 0.35, minY: 0.02, maxY: 0.6, minZ: -0.35, maxZ: 0.35 };

interface HandTrack {
  present: boolean;
  position: Vec3;
  orientation: Quat;
  pose: PoseName;
  from: Joints;
  to: Joints;
  t0: number;
  confidence: number;
}

export interface VirtualHandsOptions {
  /** Duration of a pose transition in milliseconds (provisional default 150 ms). */
  transitionMs?: number;
}

export function clampToWorkVolume(p: Vec3): Vec3 {
  const v = WORK_VOLUME;
  return [Math.min(v.maxX, Math.max(v.minX, p[0])), Math.min(v.maxY, Math.max(v.minY, p[1])), Math.min(v.maxZ, Math.max(v.minZ, p[2]))];
}

export class VirtualHands {
  private readonly lib: PoseLibrary;
  private readonly transitionMs: number;
  private readonly tracks: Record<Handedness, HandTrack>;

  constructor(lib: PoseLibrary, opts: VirtualHandsOptions = {}) {
    this.lib = lib;
    this.transitionMs = Math.max(0, opts.transitionMs ?? 150);
    const make = (hand: Handedness, x: number, present: boolean): HandTrack => {
      const j = canonicalFor(lib, 'open', hand);
      return { present, position: [x, 0.2, 0.08], orientation: IDENTITY_QUAT, pose: 'open', from: j, to: j, t0: 0, confidence: 1 };
    };
    this.tracks = { left: make('left', -0.1, false), right: make('right', 0.06, true) };
  }

  /** Canonical (unplaced) joints of a hand at time `nowMs`. */
  canonicalAt(hand: Handedness, nowMs: number): Joints {
    const t = this.tracks[hand];
    if (this.transitionMs === 0) return t.to;
    const u = (nowMs - t.t0) / this.transitionMs;
    if (u >= 1) return t.to;
    if (u <= 0) return t.from;
    return blendBonePreserving(t.from, t.to, smoothstep(u));
  }

  pose(hand: Handedness): PoseName {
    return this.tracks[hand].pose;
  }

  isPresent(hand: Handedness): boolean {
    return this.tracks[hand].present;
  }

  position(hand: Handedness): Vec3 {
    const p = this.tracks[hand].position;
    return [p[0], p[1], p[2]];
  }

  setPose(hand: Handedness, pose: PoseName, nowMs: number): void {
    const t = this.tracks[hand];
    if (t.pose === pose) return;
    t.from = this.canonicalAt(hand, nowMs);
    t.to = canonicalFor(this.lib, pose, hand);
    t.pose = pose;
    t.t0 = nowMs;
  }

  setPosition(hand: Handedness, p: Vec3): void {
    this.tracks[hand].position = clampToWorkVolume(p);
  }

  move(hand: Handedness, d: Vec3): void {
    const p = this.tracks[hand].position;
    this.setPosition(hand, [p[0] + d[0], p[1] + d[1], p[2] + d[2]]);
  }

  setPresent(hand: Handedness, present: boolean): void {
    this.tracks[hand].present = present;
  }

  /** Hands in the table frame at `nowMs`, left before right (as in the script adapter). */
  sample(nowMs: number): Hand[] {
    const out: Hand[] = [];
    for (const hand of ['left', 'right'] as const) {
      const t = this.tracks[hand];
      if (!t.present) continue;
      out.push({ handedness: hand, confidence: t.confidence, joints: placeJoints(this.canonicalAt(hand, nowMs), t.position, t.orientation) });
    }
    return out;
  }

  frame(frameId: number, tCaptureNs: number, nowMs: number): HandFrame {
    return { frame_id: frameId, t_capture_ns: tCaptureNs, source: HAND_SOURCE, hands: this.sample(nowMs) };
  }
}
