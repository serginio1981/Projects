// Structural checks of the server messages the viewer draws from. They are not a full schema
// validation (the runtime guarantees ws-server-message; the unit tests validate the mock's
// output with ajv): they check exactly the fields the renderer and the HUD dereference, so a
// non-conforming message is counted and dropped instead of throwing in the frame loop and
// leaving the last good state on screen as if it were current.

import { isPlainObject } from './strict-json.ts';
import { TOOLS } from './types.ts';

type Obj = Record<string, unknown>;

const isBool = (v: unknown): v is boolean => typeof v === 'boolean';
const isNum = (v: unknown): v is number => typeof v === 'number' && Number.isFinite(v);
const isUint = (v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v) && v >= 0;
const isStr = (v: unknown): v is string => typeof v === 'string';
const isStrOrNull = (v: unknown): boolean => v === null || typeof v === 'string';
const isVec = (v: unknown, n: number): boolean => Array.isArray(v) && v.length === n && v.every(isNum);
const isArrayOf = (v: unknown, item: (x: unknown) => boolean): boolean => Array.isArray(v) && v.every(item);

function obj(v: unknown, keys: Record<string, (x: unknown) => boolean>): boolean {
  if (!isPlainObject(v)) return false;
  for (const [k, check] of Object.entries(keys)) if (!check(v[k])) return false;
  return true;
}

const MODES = new Set(['function', 'rehearsal']);
const TOOL_SET = new Set<string>(TOOLS);

const SCENE_STATE_FIELDS: Record<string, (x: unknown) => boolean> = {
  tick: isUint,
  frame: isUint,
  mode: (v) => isStr(v) && MODES.has(v),
  tool: (v) => isStr(v) && TOOL_SET.has(v),
  tool_armed: isBool,
  playback: (v) => obj(v, { playing: isBool, phase: (x) => isNum(x) && x >= 0, speed: isNum, phase_count: (x) => isUint(x) && x >= 1 }),
  supervisor: (v) => obj(v, { state: isStr, reasons: (x) => isArrayOf(x, isStr), interaction_enabled: isBool }),
  session: (v) =>
    obj(v, {
      state: isStr,
      authorized_users: (x) => isArrayOf(x, (u) => obj(u, { user_id: isStr, role: isStr })),
      case_identity_confirmed: isBool,
      operator: isStrOrNull,
      plan_baseline_submitted: isBool,
      plan_final_submitted: isBool,
    }),
  peripheral: (v) => obj(v, { connected: isBool, clutch_pressed: isBool, stop_asserted: isBool, aux_pressed: isBool }),
  hands: (v) =>
    isArrayOf(v, (h) => obj(h, { handedness: (x) => x === 'left' || x === 'right', joints: (x) => Array.isArray(x) && x.length === 26 && x.every((j) => isVec(j, 3)) })),
  model_transform: (v) => obj(v, { translation: (x) => isVec(x, 3), rotation: (x) => isVec(x, 4), scale: (x) => isNum(x) && x > 0 }),
  clip_plane: (v) => v === null || obj(v, { point: (x) => isVec(x, 3), normal: (x) => isVec(x, 3) }),
  measurements: (v) =>
    isArrayOf(v, (m) => obj(m, { kind: isStr, label: isStrOrNull, points: (x) => isArrayOf(x, (p) => isVec(p, 3)), value: isNum, unit: isStr, stale: isBool })),
  annotations: (v) => isArrayOf(v, (a) => obj(a, { label: isStr, text: isStrOrNull, position: (x) => isVec(x, 3), visible: isBool })),
  sim: (v) =>
    obj(v, {
      active: isBool,
      particle_count: isUint,
      tet_count: isUint,
      removed_tet_count: isUint,
      topology_version: isUint,
      removed_volume_mm3: isNum,
    }),
  warnings: (v) => isArrayOf(v, (w) => obj(w, { code: isStr, severity: isStr, message: isStr, subject: isStrOrNull })),
  pending_risks: (v) => isArrayOf(v, (r) => obj(r, { risk_id: isUint, kind: isStr, severity: isStr, landmark_id: isStrOrNull })),
  recording: (v) => obj(v, { active: isBool, take_id: (x) => x === null || isUint(x), label: isStrOrNull }),
  input_ref: (v) => v === null || obj(v, { frame_id: isUint }),
};

/** null when the scene_state data has every field the viewer uses, else the first bad field. */
export function sceneStateProblem(data: unknown): string | null {
  if (!isPlainObject(data)) return 'scene_state.data is not an object';
  for (const [k, check] of Object.entries(SCENE_STATE_FIELDS)) if (!check(data[k])) return `scene_state.${k}`;
  return null;
}

const isMatrix = (v: unknown): boolean => isVec(v, 16);

function viewSetProblem(vs: unknown): string | null {
  if (!isPlainObject(vs)) return 'view_set';
  if (vs['clip_depth'] !== 'negative_one_to_one' && vs['clip_depth'] !== 'zero_to_one') return 'view_set.clip_depth';
  if (!obj(vs['params'], { view_count: (x) => isUint(x) && x >= 1, view_cone_rad: isNum, aspect_ratio: (x) => isNum(x) && x > 0 })) return 'view_set.params';
  const views = vs['views'];
  if (!isArrayOf(views, (v) => obj(v, { view: isMatrix, projection: isMatrix })) || (views as unknown[]).length < 1) return 'view_set.views';
  const n = (views as unknown[]).length;
  if (!isArrayOf(vs['observer_zone_edges_rad'], isNum) || (vs['observer_zone_edges_rad'] as unknown[]).length !== n + 1) return 'view_set.observer_zone_edges_rad';
  const q = vs['quilt'];
  if (q !== null) {
    const rect = (r: unknown): boolean => obj(r, { x: isUint, y: isUint, width: isUint, height: isUint });
    if (
      !obj(q, { pixel_origin: (x) => x === 'top_left' || x === 'bottom_left', tile_width_px: isUint, tile_height_px: isUint, view_rects: (x) => isArrayOf(x, rect) }) ||
      !obj((q as Obj)['params'], { columns: isUint, rows: isUint, width_px: (x) => isUint(x) && x > 0, height_px: (x) => isUint(x) && x > 0 }) ||
      ((q as Obj)['view_rects'] as unknown[]).length !== n
    ) {
      return 'view_set.quilt';
    }
  }
  return null;
}

/** null when the server hello has every field the viewer uses, else the first bad field. */
export function helloProblem(data: unknown): string | null {
  if (!isPlainObject(data)) return 'hello.data is not an object';
  if (!obj(data['server'], { name: isStr, version: isStr })) return 'hello.server';
  if (!isStr(data['runtime_boot_id'])) return 'hello.runtime_boot_id';
  if (data['granted_role'] !== 'controller' && data['granted_role'] !== 'observer') return 'hello.granted_role';
  if (
    !obj(data['inputs'], {
      hand_frames_accepted: isBool,
      peripheral_state_accepted: isBool,
      peripheral_timeout_ms: (x) => isUint(x) && x > 0,
    })
  ) {
    return 'hello.inputs';
  }
  const c = data['case'];
  if (
    c !== null &&
    !obj(c, {
      case_id: isStr,
      case_version: isUint,
      manifest_sha256: (x) => isStr(x) && /^[0-9a-f]{64}$/.test(x),
      title: isStr,
      synthetic: isBool,
      signature_verified: isBool,
      cycle_duration_ms: isUint,
    })
  ) {
    return 'hello.case';
  }
  if (!isPlainObject(data['display'])) return 'hello.display';
  const vs = viewSetProblem(data['display']['view_set']);
  return vs ? `hello.display.${vs}` : null;
}

/** null when the latency_report data can be shown, else the first bad field. */
export function latencyReportProblem(data: unknown): string | null {
  if (!isPlainObject(data)) return 'latency_report.data is not an object';
  if (!isArrayOf(data['stages'], (s) => obj(s, { stage: isStr, p95_us: isNum }))) return 'latency_report.stages';
  return null;
}
