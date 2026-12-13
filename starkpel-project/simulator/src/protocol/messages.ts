// Builders of client -> server messages. One ClientMessenger per connection: `seq` starts at 0
// for the first text message of the connection and grows by one per message
// (ws-protocol section 2). `t_ns` is the client monotonic clock in integer nanoseconds.

import type {
  ClientCommand,
  ClientHandFrame,
  ClientHello,
  ClientPeripheralState,
  ClientPing,
  ConnectionRole,
  DestructiveTool,
  HandFrame,
  Mode,
  PeripheralInputs,
  Plan,
  RuntimeCommand,
  Tool,
} from './types.ts';

export const PROTOCOL_NAME = 'starkpel-ws';
export const PROTOCOL_VERSION = 1;
export const CLIENT_NAME = 'starkpel-simulator';
export const CLIENT_VERSION = '0.1.0';
export const MAX_UINT53 = 9007199254740991;

/** Monotonic client clock in integer nanoseconds (ws-protocol section 3, client clock). */
export type NsClock = () => number;

export function performanceClockNs(): number {
  return Math.round(performance.now() * 1e6);
}

/** Applies the fail-safe rule of peripheral-state#/$defs/inputs: disconnected => stop asserted. */
export function failSafePeripheral(p: PeripheralInputs): PeripheralInputs {
  if (p.connected) return { ...p };
  return { connected: false, clutch_pressed: false, stop_asserted: true, aux_pressed: false };
}

export class ClientMessenger {
  private seq = 0;
  private readonly clock: NsClock;

  constructor(clock: NsClock = performanceClockNs) {
    this.clock = clock;
  }

  /** seq the next message will carry. */
  get nextSeq(): number {
    return this.seq;
  }

  private envelope(): { seq: number; t_ns: number } {
    const seq = this.seq;
    this.seq = seq >= MAX_UINT53 ? 0 : seq + 1;
    return { seq, t_ns: clampNs(this.clock()) };
  }

  hello(role: ConnectionRole, binary = { particle_positions: true, surface_topology: true }): ClientHello {
    return {
      type: 'hello',
      ...this.envelope(),
      data: {
        protocol: PROTOCOL_NAME,
        protocol_versions: [PROTOCOL_VERSION],
        client: { name: CLIENT_NAME, version: CLIENT_VERSION },
        role,
        binary: { ...binary },
      },
    };
  }

  /**
   * hand_frame message. `frame.t_capture_ns` must be on the same client clock and not later
   * than the send time; it is clamped to the envelope t_ns so the server never rejects it
   * (ws-protocol section 3).
   */
  handFrame(frame: HandFrame): ClientHandFrame {
    const env = this.envelope();
    return {
      type: 'hand_frame',
      ...env,
      data: { ...frame, t_capture_ns: Math.min(clampNs(frame.t_capture_ns), env.t_ns) },
    };
  }

  peripheralState(inputs: PeripheralInputs): ClientPeripheralState {
    return { type: 'peripheral_state', ...this.envelope(), data: failSafePeripheral(inputs) };
  }

  command(cmd: RuntimeCommand): ClientCommand {
    return { type: 'command', ...this.envelope(), data: cmd };
  }

  ping(): ClientPing {
    return { type: 'ping', ...this.envelope(), data: {} };
  }
}

function clampNs(v: number): number {
  if (!Number.isFinite(v) || v < 0) return 0;
  return Math.min(Math.round(v), MAX_UINT53);
}

// ---------------------------------------------------------------------------------------------
// Runtime command builders (runtime-command.schema.json)

export const cmd = {
  setTool: (tool: Tool): RuntimeCommand => ({ name: 'set_tool', params: { tool } }),
  setMode: (mode: Mode): RuntimeCommand => ({ name: 'set_mode', params: { mode } }),
  playback: (p: { playing?: boolean; phase?: number; speed?: number }): RuntimeCommand => {
    const params: { playing?: boolean; phase?: number; speed?: number } = {};
    if (p.playing !== undefined) params.playing = p.playing;
    if (p.phase !== undefined) params.phase = p.phase;
    if (p.speed !== undefined) params.speed = p.speed;
    if (Object.keys(params).length === 0) throw new RangeError('playback needs at least one parameter');
    return { name: 'playback', params };
  },
  undo: (): RuntimeCommand => ({ name: 'undo', params: {} }),
  reset: (scope: 'view' | 'rehearsal' | 'all'): RuntimeCommand => ({ name: 'reset', params: { scope } }),
  snapshot: (action: 'save' | 'restore', slot: 'a' | 'b'): RuntimeCommand => ({
    name: 'snapshot',
    params: { action, slot },
  }),
  startRecording: (label: string | null): RuntimeCommand => ({
    name: 'start_recording',
    params: { label: label === null || label.trim() === '' ? null : label.trim().slice(0, 80) },
  }),
  stopRecording: (): RuntimeCommand => ({ name: 'stop_recording', params: {} }),
  armTool: (tool: DestructiveTool): RuntimeCommand => ({ name: 'arm_tool', params: { tool } }),
  disarmTool: (): RuntimeCommand => ({ name: 'disarm_tool', params: {} }),
  acknowledgeRisk: (riskId: number): RuntimeCommand => ({ name: 'acknowledge_risk', params: { risk_id: riskId } }),
  setOperator: (userId: string): RuntimeCommand => ({ name: 'set_operator', params: { user_id: userId } }),
  submitPlan: (stage: 'baseline' | 'final', plan: Plan): RuntimeCommand => ({
    name: 'submit_plan',
    params: { stage, plan: normalizePlan(stage, plan) },
  }),
  confirmCaseIdentity: (caseId: string, caseVersion: number, manifestSha256: string): RuntimeCommand => ({
    name: 'confirm_case_identity',
    params: { case_id: caseId, case_version: caseVersion, manifest_sha256: manifestSha256 },
  }),
  startSession: (): RuntimeCommand => ({ name: 'start_session', params: {} }),
  endSession: (): RuntimeCommand => ({ name: 'end_session', params: {} }),
};

/** The skipped form (plan.skipped = true, every other field null). */
export function skippedPlan(): Plan {
  return { skipped: true, approach: null, depth_mm: null, length_mm: null, width_mm: null, changed: null };
}

/**
 * Enforces the plan rules of runtime-command.submit_plan: a skipped plan has every other field
 * null; at the baseline stage `changed` is always null; at the final stage a non-skipped plan
 * has a boolean `changed`.
 */
export function normalizePlan(stage: 'baseline' | 'final', plan: Plan): Plan {
  if (plan.skipped) return skippedPlan();
  const num = (v: number | null): number | null =>
    v === null || !Number.isFinite(v) ? null : Math.min(1000, Math.max(0, v));
  const approach = plan.approach === null || plan.approach.trim() === '' ? null : plan.approach.trim().slice(0, 80);
  return {
    skipped: false,
    approach,
    depth_mm: num(plan.depth_mm),
    length_mm: num(plan.length_mm),
    width_mm: num(plan.width_mm),
    changed: stage === 'baseline' ? null : plan.changed === true,
  };
}
