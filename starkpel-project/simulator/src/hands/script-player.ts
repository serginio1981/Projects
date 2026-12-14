// Input-script compiler and sampler (contracts/specs/input-script.md). The simulator plays a
// script as virtual hands over the WebSocket: hand frames at hand_frame_rate_hz, peripheral
// changes as peripheral_state and command steps as command messages. The interpolation follows
// the contract exactly (joint-by-joint linear blend of the canonical pose, linear position,
// shortest-arc slerp of the orientation), like the runtime's own script adapter
// (edge/crates/starkpel-core/src/input_script.rs), so both generate the same hands up to
// rounding (the contract allows 1e-6 m between implementations).

import { isPlainObject } from '../protocol/strict-json.ts';
import type { Hand, Handedness, PeripheralInputs, Quat, RuntimeCommand, Vec3 } from '../protocol/types.ts';
import {
  blendLinear,
  canonicalFor,
  IDENTITY_QUAT,
  normalizeQuat,
  placeJoints,
  POSE_NAMES,
  slerpQuat,
  smoothstep,
  type PoseLibrary,
  type PoseName,
} from './model.ts';

export type Interpolation = 'step' | 'linear' | 'smoothstep';

export type ScriptStep =
  | {
      t_ms: number;
      action: 'hand_pose';
      hand: Handedness;
      pose: PoseName;
      position: Vec3;
      orientation?: Quat;
      interpolation: Interpolation;
      confidence?: number;
    }
  | { t_ms: number; action: 'hand_remove'; hand: Handedness }
  | { t_ms: number; action: 'peripheral'; clutch?: boolean; stop?: boolean; aux?: boolean; connected?: boolean }
  | { t_ms: number; action: 'command'; command: RuntimeCommand }
  | { t_ms: number; action: 'open_session'; operator_index: number };

export interface InputScript {
  script_format: 1;
  name: string;
  description: string;
  hand_frame_rate_hz: number;
  duration_ms: number;
  steps: ScriptStep[];
}

export class ScriptError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'ScriptError';
  }
}

const INITIAL_PERIPHERAL: PeripheralInputs = { connected: true, clutch_pressed: false, stop_asserted: false, aux_pressed: false };

function isInt(v: unknown, min: number, max: number): v is number {
  return typeof v === 'number' && Number.isInteger(v) && v >= min && v <= max;
}
function isVec3(v: unknown): v is Vec3 {
  return Array.isArray(v) && v.length === 3 && v.every((x) => typeof x === 'number' && Number.isFinite(x));
}

/**
 * Structural validation of a parsed script: the parts of input-script.schema.json the player
 * depends on, plus the two rules the schema cannot express (non-decreasing t_ms, no step after
 * duration_ms). A script that breaks a rule is rejected whole (section 6). The command objects
 * are forwarded as they are; the runtime validates them against runtime-command.
 */
export function validateScript(doc: unknown): InputScript {
  if (!isPlainObject(doc)) throw new ScriptError('script: not an object');
  if (doc['script_format'] !== 1) throw new ScriptError('script: script_format must be 1');
  if (typeof doc['name'] !== 'string' || !/^[a-z0-9][a-z0-9_.-]{0,63}$/.test(doc['name'])) throw new ScriptError('script: bad name');
  if (!isInt(doc['hand_frame_rate_hz'], 10, 240)) throw new ScriptError('script: hand_frame_rate_hz must be an integer in 10..240');
  if (!isInt(doc['duration_ms'], 1, 86_400_000)) throw new ScriptError('script: bad duration_ms');
  const steps = doc['steps'];
  if (!Array.isArray(steps) || steps.length < 1) throw new ScriptError('script: steps must be a non-empty array');
  const duration = doc['duration_ms'];
  let last = 0;
  steps.forEach((s: unknown, i: number) => {
    const at = `script: steps[${i}]`;
    if (!isPlainObject(s)) throw new ScriptError(`${at} is not an object`);
    if (!isInt(s['t_ms'], 0, 86_400_000)) throw new ScriptError(`${at}.t_ms`);
    if (s['t_ms'] < last) throw new ScriptError(`${at}: t_ms decreases (steps must be in non-decreasing time order)`);
    if (s['t_ms'] > duration) throw new ScriptError(`${at}: t_ms is after duration_ms`);
    last = s['t_ms'];
    switch (s['action']) {
      case 'hand_pose':
        if (s['hand'] !== 'left' && s['hand'] !== 'right') throw new ScriptError(`${at}.hand`);
        if (!POSE_NAMES.includes(s['pose'] as PoseName)) throw new ScriptError(`${at}.pose`);
        if (!isVec3(s['position'])) throw new ScriptError(`${at}.position`);
        if (s['orientation'] !== undefined) {
          const q = s['orientation'];
          if (!Array.isArray(q) || q.length !== 4 || !q.every((x) => typeof x === 'number' && Math.abs(x) <= 1)) {
            throw new ScriptError(`${at}.orientation`);
          }
          normalizeQuat(q as Quat);
        }
        if (!['step', 'linear', 'smoothstep'].includes(s['interpolation'] as string)) throw new ScriptError(`${at}.interpolation`);
        if (s['confidence'] !== undefined && !(typeof s['confidence'] === 'number' && s['confidence'] >= 0 && s['confidence'] <= 1)) {
          throw new ScriptError(`${at}.confidence`);
        }
        break;
      case 'hand_remove':
        if (s['hand'] !== 'left' && s['hand'] !== 'right') throw new ScriptError(`${at}.hand`);
        break;
      case 'peripheral': {
        const keys = ['clutch', 'stop', 'aux', 'connected'].filter((k) => s[k] !== undefined);
        if (keys.length === 0) throw new ScriptError(`${at}: peripheral step without any change`);
        if (!keys.every((k) => typeof s[k] === 'boolean')) throw new ScriptError(`${at}: peripheral members must be booleans`);
        break;
      }
      case 'command':
        if (!isPlainObject(s['command']) || typeof s['command']['name'] !== 'string' || !isPlainObject(s['command']['params'])) {
          throw new ScriptError(`${at}.command`);
        }
        break;
      case 'open_session':
        if (!isInt(s['operator_index'], 0, 15)) throw new ScriptError(`${at}.operator_index`);
        break;
      default:
        throw new ScriptError(`${at}: unknown action ${String(s['action'])}`);
    }
  });
  return doc as unknown as InputScript;
}

interface Keyframe {
  t_ms: number;
  pose: PoseName;
  position: Vec3;
  orientation: Quat;
  interpolation: Interpolation;
  confidence: number;
}
type TrackItem = { kind: 'key'; key: Keyframe } | { kind: 'remove'; t_ms: number };

export type TimedEvent =
  | { t_ms: number; kind: 'peripheral'; inputs: PeripheralInputs }
  | { t_ms: number; kind: 'command'; command: RuntimeCommand }
  | { t_ms: number; kind: 'open_session'; operator_index: number };

function failSafe(p: PeripheralInputs): PeripheralInputs {
  return p.connected ? { ...p } : { connected: false, clutch_pressed: false, stop_asserted: true, aux_pressed: false };
}

/** A validated script compiled into per-hand tracks and timed events. */
export class CompiledScript {
  readonly script: InputScript;
  readonly events: TimedEvent[];
  private readonly lib: PoseLibrary;
  private readonly tracks: Record<Handedness, TrackItem[]>;

  constructor(script: InputScript, lib: PoseLibrary) {
    this.script = script;
    this.lib = lib;
    this.tracks = { left: [], right: [] };
    this.events = [];
    let commanded = { ...INITIAL_PERIPHERAL };
    for (const s of script.steps) {
      switch (s.action) {
        case 'hand_pose': {
          const key: Keyframe = {
            t_ms: s.t_ms,
            pose: s.pose,
            position: [s.position[0], s.position[1], s.position[2]],
            orientation: s.orientation ? normalizeQuat(s.orientation) : IDENTITY_QUAT,
            interpolation: s.interpolation,
            confidence: s.confidence ?? 1,
          };
          const track = this.tracks[s.hand];
          const prev = track[track.length - 1];
          // Two keyframes of a hand at the same time: the last one wins.
          if (prev && prev.kind === 'key' && prev.key.t_ms === s.t_ms) prev.key = key;
          else track.push({ kind: 'key', key });
          break;
        }
        case 'hand_remove':
          this.tracks[s.hand].push({ kind: 'remove', t_ms: s.t_ms });
          break;
        case 'peripheral':
          commanded = {
            connected: s.connected ?? commanded.connected,
            clutch_pressed: s.clutch ?? commanded.clutch_pressed,
            stop_asserted: s.stop ?? commanded.stop_asserted,
            aux_pressed: s.aux ?? commanded.aux_pressed,
          };
          this.events.push({ t_ms: s.t_ms, kind: 'peripheral', inputs: failSafe(commanded) });
          break;
        case 'command':
          this.events.push({ t_ms: s.t_ms, kind: 'command', command: s.command });
          break;
        case 'open_session':
          this.events.push({ t_ms: s.t_ms, kind: 'open_session', operator_index: s.operator_index });
          break;
      }
    }
  }

  get frameRateHz(): number {
    return this.script.hand_frame_rate_hz;
  }

  get durationMs(): number {
    return this.script.duration_ms;
  }

  /** Number of hand frames: frame k exists while k x 1000 / rate <= duration_ms. */
  get frameCount(): number {
    return Math.floor((this.script.duration_ms * this.script.hand_frame_rate_hz) / 1000) + 1;
  }

  /** Time of frame k in milliseconds. */
  frameTimeMs(k: number): number {
    return (k * 1000) / this.script.hand_frame_rate_hz;
  }

  private handAt(hand: Handedness, k: number): Hand | null {
    const track = this.tracks[hand];
    const rate = this.script.hand_frame_rate_hz;
    // Integer comparison in units of 1/rate ms, as in the contract (exact arithmetic).
    const now = k * 1000;
    let passed = 0;
    while (passed < track.length) {
      const item = track[passed] as TrackItem;
      const t = item.kind === 'key' ? item.key.t_ms : item.t_ms;
      if (t * rate <= now) passed += 1;
      else break;
    }
    const lastItem = passed > 0 ? track[passed - 1] : undefined;
    if (!lastItem || lastItem.kind !== 'key') return null;
    const a = lastItem.key;
    const next = track[passed];
    const canonA = canonicalFor(this.lib, a.pose, hand);
    let joints: Vec3[];
    if (next && next.kind === 'key' && next.key.interpolation !== 'step' && now !== a.t_ms * rate) {
      const b = next.key;
      const u = (now - a.t_ms * rate) / ((b.t_ms - a.t_ms) * rate);
      const w = b.interpolation === 'linear' ? u : smoothstep(u);
      const canon = blendLinear(canonA, canonicalFor(this.lib, b.pose, hand), w);
      const pos: Vec3 = [
        a.position[0] + (b.position[0] - a.position[0]) * w,
        a.position[1] + (b.position[1] - a.position[1]) * w,
        a.position[2] + (b.position[2] - a.position[2]) * w,
      ];
      joints = placeJoints(canon, pos, slerpQuat(a.orientation, b.orientation, w));
    } else {
      joints = placeJoints(canonA, a.position, a.orientation);
    }
    return { handedness: hand, confidence: a.confidence, joints };
  }

  /** Hands of frame k, left before right; empty beyond the last frame. */
  handsAtFrame(k: number): Hand[] {
    if (!Number.isInteger(k) || k < 0 || k >= this.frameCount) return [];
    const out: Hand[] = [];
    for (const hand of ['left', 'right'] as const) {
      const h = this.handAt(hand, k);
      if (h) out.push(h);
    }
    return out;
  }

  /** Events with tPrev < t_ms <= tNow, in list order (tPrev = -1 includes t_ms 0). */
  eventsBetween(tPrevMs: number, tNowMs: number): TimedEvent[] {
    return this.events.filter((e) => e.t_ms > tPrevMs && e.t_ms <= tNowMs);
  }
}
