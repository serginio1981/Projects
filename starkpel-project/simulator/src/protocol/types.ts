// Hand-written TypeScript types for the WebSocket protocol v1 and the case manifest.
// Source of truth: contracts/jsonschema/*.schema.json and contracts/specs/ws-protocol.md.
// The unit tests validate every message the simulator builds against the JSON Schemas with
// ajv (Draft 2020-12), so a drift between these types and the schemas fails the tests.

export type Vec3 = [number, number, number];
/** Quaternion [x, y, z, w] (scalar last). */
export type Quat = [number, number, number, number];

export type Tool = 'navigate' | 'clip' | 'measure' | 'annotate' | 'retract' | 'resect' | 'incise';
export type DestructiveTool = 'resect' | 'incise';
export type Mode = 'function' | 'rehearsal';
export type Handedness = 'left' | 'right';
export type Quality = 'low' | 'medium' | 'high';
export type SessionState = 'none' | 'authorized' | 'active';
export type SupervisorState = 'idle' | 'ready' | 'active' | 'degraded' | 'paused' | 'stopped' | 'fault';
export type SupervisorReason =
  | 'no_case_loaded'
  | 'no_session_permit'
  | 'tracking_lost'
  | 'stop_asserted'
  | 'peripheral_lost'
  | 'user_request'
  | 'operator_handover'
  | 'latency_budget_exceeded'
  | 'sim_unstable'
  | 'integrity_incident'
  | 'internal_error';
export type ConnectionRole = 'controller' | 'observer';

export const TOOLS: readonly Tool[] = ['navigate', 'clip', 'measure', 'annotate', 'retract', 'resect', 'incise'];
export const DESTRUCTIVE_TOOLS: readonly DestructiveTool[] = ['resect', 'incise'];

export function isDestructiveTool(tool: Tool): tool is DestructiveTool {
  return tool === 'resect' || tool === 'incise';
}

// ---------------------------------------------------------------------------------------------
// Shared definitions (common.schema.json)

export interface Hand {
  handedness: Handedness;
  confidence: number;
  /** 26 joint positions in the table frame, metres (OpenXR hand-tracking order). */
  joints: Vec3[];
}

export interface HandFrame {
  frame_id: number;
  t_capture_ns: number;
  source: string;
  hands: Hand[];
}

export interface PeripheralInputs {
  connected: boolean;
  clutch_pressed: boolean;
  stop_asserted: boolean;
  aux_pressed: boolean;
}

export interface Plan {
  skipped: boolean;
  approach: string | null;
  depth_mm: number | null;
  length_mm: number | null;
  width_mm: number | null;
  changed: boolean | null;
}

export interface Transform {
  translation: Vec3;
  rotation: Quat;
  scale: number;
}

export interface Plane {
  point: Vec3;
  normal: Vec3;
}

export interface SessionUser {
  user_id: string;
  role: 'surgeon' | 'imaging_specialist' | 'case_engineer' | 'tenant_admin';
}

export interface Measurement {
  id: number;
  kind: 'distance' | 'wall_thickness' | 'distance_to_landmark' | 'volume';
  label: string | null;
  definition_id: string | null;
  landmark_id: string | null;
  points: Vec3[];
  value: number;
  unit: 'mm' | 'mm3';
  mode: Mode;
  phase: number;
  topology_version: number;
  tick: number;
  stale: boolean;
}

export interface Annotation {
  id: number;
  kind: 'marker' | 'finding' | 'region';
  label: string;
  text: string | null;
  position: Vec3;
  points: Vec3[];
  mode: Mode;
  phase: number;
  topology_version: number;
  tick: number;
  visible: boolean;
}

export type WarningCode =
  | 'tracking_lost'
  | 'peripheral_lost'
  | 'stop_asserted'
  | 'latency_budget_exceeded'
  | 'quality_degraded'
  | 'sim_unstable'
  | 'landmark_margin_violated'
  | 'residual_thickness_below_threshold'
  | 'tool_disarmed'
  | 'storage_low'
  | 'integrity_incident';

export interface Warning {
  code: WarningCode;
  severity: 'info' | 'warning' | 'critical';
  message: string;
  subject: string | null;
  since_tick: number;
}

export interface RiskEvent {
  risk_id: number;
  kind: 'perforation' | 'hard_limit_violated';
  severity: 'low' | 'medium' | 'high';
  tick: number;
  tool: DestructiveTool;
  region: { center: Vec3; radius_m: number };
  landmark_id: string | null;
}

export type LatencyStage =
  | 'capture_to_ingress'
  | 'ingress_to_gesture'
  | 'gesture_to_sim_step_end'
  | 'sim_step_end_to_frame_emit'
  | 'ingress_to_frame_emit'
  | 'capture_to_frame_emit'
  | 'sim_step';

export interface LatencyStageSummary {
  stage: LatencyStage;
  count: number;
  min_us: number;
  mean_us: number;
  p50_us: number;
  p95_us: number;
  p99_us: number;
  max_us: number;
}

export type CommandRejectReason =
  | 'no_case_loaded'
  | 'no_session'
  | 'session_active'
  | 'not_authorized'
  | 'identity_not_confirmed'
  | 'no_operator'
  | 'case_mismatch'
  | 'unauthorized_user'
  | 'invalid_in_mode'
  | 'tool_not_enabled'
  | 'no_sim_region'
  | 'rehearsal_not_allowed'
  | 'out_of_range'
  | 'nothing_to_undo'
  | 'unknown_snapshot'
  | 'already_recording'
  | 'not_recording'
  | 'tool_not_destructive'
  | 'tool_mismatch'
  | 'supervisor_blocked'
  | 'unknown_risk'
  | 'already_submitted'
  | 'internal_error';

export type ArmingCause =
  | 'aux_long_press'
  | 'command'
  | 'tool_changed'
  | 'mode_changed'
  | 'stop_asserted'
  | 'peripheral_lost'
  | 'tracking_lost'
  | 'clutch_released_timeout'
  | 'operator_change'
  | 'reset'
  | 'session_end';

// ---------------------------------------------------------------------------------------------
// Runtime commands (runtime-command.schema.json)

export type RuntimeCommand =
  | { name: 'set_tool'; params: { tool: Tool } }
  | { name: 'set_mode'; params: { mode: Mode } }
  | { name: 'playback'; params: { playing?: boolean; phase?: number; speed?: number } }
  | { name: 'undo'; params: Record<string, never> }
  | { name: 'reset'; params: { scope: 'view' | 'rehearsal' | 'all' } }
  | { name: 'snapshot'; params: { action: 'save' | 'restore'; slot: 'a' | 'b' } }
  | { name: 'start_recording'; params: { label: string | null } }
  | { name: 'stop_recording'; params: Record<string, never> }
  | { name: 'arm_tool'; params: { tool: DestructiveTool } }
  | { name: 'disarm_tool'; params: Record<string, never> }
  | { name: 'acknowledge_risk'; params: { risk_id: number } }
  | { name: 'set_operator'; params: { user_id: string } }
  | { name: 'submit_plan'; params: { stage: 'baseline' | 'final'; plan: Plan } }
  | {
      name: 'confirm_case_identity';
      params: { case_id: string; case_version: number; manifest_sha256: string };
    }
  | { name: 'start_session'; params: Record<string, never> }
  | { name: 'end_session'; params: Record<string, never> };

export type CommandName = RuntimeCommand['name'];

export const COMMAND_NAMES: readonly CommandName[] = [
  'set_tool',
  'set_mode',
  'playback',
  'undo',
  'reset',
  'snapshot',
  'start_recording',
  'stop_recording',
  'arm_tool',
  'disarm_tool',
  'acknowledge_risk',
  'set_operator',
  'submit_plan',
  'confirm_case_identity',
  'start_session',
  'end_session',
];

// ---------------------------------------------------------------------------------------------
// Client -> server messages (ws-client-message.schema.json)

export interface Envelope<T extends string, D> {
  type: T;
  seq: number;
  t_ns: number;
  data: D;
}

export interface ClientHelloData {
  protocol: 'starkpel-ws';
  protocol_versions: number[];
  client: { name: string; version: string };
  role: ConnectionRole;
  binary: { particle_positions: boolean; surface_topology: boolean };
}

export type ClientHello = Envelope<'hello', ClientHelloData>;
export type ClientHandFrame = Envelope<'hand_frame', HandFrame>;
export type ClientPeripheralState = Envelope<'peripheral_state', PeripheralInputs>;
export type ClientCommand = Envelope<'command', RuntimeCommand>;
export type ClientPing = Envelope<'ping', Record<string, never>>;
export type ClientMessage = ClientHello | ClientHandFrame | ClientPeripheralState | ClientCommand | ClientPing;

// ---------------------------------------------------------------------------------------------
// View set (view-set-description.schema.json)

export interface ViewCamera {
  index: number;
  offset_m: number;
  angle_rad: number;
  /** 4x4 column-major. */
  view: number[];
  /** 4x4 column-major. */
  projection: number[];
}

export interface QuiltParams {
  columns: number;
  rows: number;
  width_px: number;
  height_px: number;
  view_count: number;
  order: 'bottom_left' | 'top_left';
}

export interface TileRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface Quilt {
  params: QuiltParams;
  pixel_origin: 'top_left' | 'bottom_left';
  tile_width_px: number;
  tile_height_px: number;
  view_rects: TileRect[];
}

export interface ViewSetDescription {
  format_version: 1;
  clip_depth: 'negative_one_to_one' | 'zero_to_one';
  params: {
    view_count: number;
    view_cone_rad: number;
    focal_distance_m: number;
    vertical_fov_rad: number;
    aspect_ratio: number;
    near_m: number;
    far_m: number;
    center_pose: { position: Vec3; orientation: number[] };
    spacing: 'equal_angle' | 'equal_offset';
    placement: 'edge_aligned' | 'zone_centered';
  };
  focal_plane_center: Vec3;
  focal_plane_half_size_m: [number, number];
  observer_zone_edges_rad: number[];
  views: ViewCamera[];
  quilt: Quilt | null;
}

// ---------------------------------------------------------------------------------------------
// Server -> client messages (ws-server-message.schema.json)

export interface ServerCaseSummary {
  case_id: string;
  case_version: number;
  manifest_sha256: string;
  title: string;
  synthetic: boolean;
  signature_verified: boolean;
  phase_count: number;
  cycle_duration_ms: number;
  has_sim_region: boolean;
  rest_phase_index: number | null;
}

export interface ServerHelloData {
  protocol: 'starkpel-ws';
  protocol_version: 1;
  server: { name: string; version: string };
  runtime_boot_id: string;
  granted_role: ConnectionRole;
  tick_rate_hz: number;
  frame_rate_hz: number;
  inputs: {
    hand_frames_accepted: boolean;
    peripheral_state_accepted: boolean;
    peripheral_timeout_ms: number;
    aux_long_press_ms: number;
    disarm_after_clutch_released_ms: number;
  };
  binary: { particle_positions: boolean; surface_topology: boolean };
  session: { ticket_required: boolean };
  case: ServerCaseSummary | null;
  display: { view_set: ViewSetDescription };
}

export interface GestureEvent {
  gesture_id: number;
  gesture: 'pinch' | 'grab' | 'open_palm' | 'point' | 'flat_hand' | 'two_hand_pinch';
  phase: 'start' | 'update' | 'end';
  hand: 'left' | 'right' | 'both';
  tick: number;
  frame_id: number;
  t_capture_ns: number;
  confidence: number;
  acting: boolean;
  position: Vec3;
  params: Record<string, unknown>;
  end_reason?: 'released' | 'tracking_lost' | 'superseded' | 'cancelled';
}

export interface SessionInfo {
  state: SessionState;
  session_id: string | null;
  ticket_id: string | null;
  authorized_users: SessionUser[];
  scope_note: string | null;
  case_identity_confirmed: boolean;
  operator: string | null;
  plan_baseline_submitted: boolean;
  plan_final_submitted: boolean;
}

export interface SceneStateData {
  tick: number;
  frame: number;
  mode: Mode;
  tool: Tool;
  tool_armed: boolean;
  playback: { playing: boolean; phase: number; speed: number; phase_count: number };
  supervisor: {
    state: SupervisorState;
    reasons: SupervisorReason[];
    quality: Quality;
    configured_quality: Quality;
    interaction_enabled: boolean;
  };
  session: SessionInfo;
  peripheral: PeripheralInputs;
  hands: Hand[];
  gestures: GestureEvent[];
  model_transform: Transform;
  clip_plane: Plane | null;
  measurements: Measurement[];
  annotations: Annotation[];
  sim: {
    active: boolean;
    particle_count: number;
    tet_count: number;
    removed_tet_count: number;
    topology_version: number;
    removed_volume_mm3: number;
    dt_ms: number;
    step_time_ms: number;
    substeps: number;
    grab_count: number;
  };
  warnings: Warning[];
  pending_risks: RiskEvent[];
  recording: { active: boolean; take_id: number | null; label: string | null };
  history: {
    can_undo: boolean;
    snapshots: { slot: 'a' | 'b'; tick: number; removed_volume_mm3: number }[];
  };
  input_ref: { frame_id: number; t_capture_ns: number } | null;
}

export interface LatencyReportData {
  window_start_ns: number;
  window_end_ns: number;
  stages: LatencyStageSummary[];
  targets: { runtime_p95_us: number; end_to_end_p95_us: number };
  runtime_target_met: boolean | null;
  tick_overruns: number;
  frames_emitted: number;
}

export type ServerEventData =
  | { kind: 'gesture'; gesture: GestureEvent }
  | {
      kind: 'supervisor_transition';
      tick: number;
      from: SupervisorState;
      to: SupervisorState;
      reasons: SupervisorReason[];
    }
  | { kind: 'warning'; action: 'raised' | 'cleared'; warning: Warning }
  | {
      kind: 'risk';
      action: 'raised' | 'acknowledged';
      tick: number;
      risk: RiskEvent;
      acknowledged_by: string | null;
    }
  | {
      kind: 'session';
      action: 'started' | 'ended';
      tick: number;
      session_id: string;
      reason: 'completed' | 'shutdown' | 'fault' | null;
    }
  | { kind: 'operator_changed'; tick: number; from: string | null; to: string }
  | { kind: 'tool_arming'; tick: number; tool: DestructiveTool; armed: boolean; cause: ArmingCause }
  | {
      kind: 'command_result';
      tick: number;
      origin: 'ws' | 'script' | 'replay' | 'local' | 'pedal';
      ref_seq: number | null;
      name: CommandName;
      status: 'applied' | 'rejected';
      reason: CommandRejectReason | null;
      result: {
        state_sha256?: string | null;
        take_id?: number;
        session_id?: string;
        record_count?: number;
        last_record_sha256?: string;
      } | null;
    };

export type ServerErrorCode =
  | 'invalid_json'
  | 'invalid_message'
  | 'unknown_type'
  | 'unsupported_version'
  | 'hello_required'
  | 'hello_timeout'
  | 'duplicate_hello'
  | 'not_permitted'
  | 'input_not_accepted'
  | 'message_too_large'
  | 'rate_limited'
  | 'internal';

export interface ServerErrorData {
  code: ServerErrorCode;
  message: string;
  ref_seq: number | null;
  fatal: boolean;
}

export interface PongData {
  ping_seq: number;
  ping_t_ns: number;
}

export type ServerHello = Envelope<'hello', ServerHelloData>;
export type ServerSceneState = Envelope<'scene_state', SceneStateData>;
export type ServerLatencyReport = Envelope<'latency_report', LatencyReportData>;
export type ServerEvent = Envelope<'event', ServerEventData>;
export type ServerError = Envelope<'error', ServerErrorData>;
export type ServerPong = Envelope<'pong', PongData>;
export type ServerMessage =
  | ServerHello
  | ServerSceneState
  | ServerLatencyReport
  | ServerEvent
  | ServerError
  | ServerPong;
