// Binary frames server -> client, "SPK1" header (contracts/specs/ws-protocol.md section 8).
// Validation order follows the check_order of contracts/vectors/ws-binary-frames.json.

export const HEADER_BYTES = 24;
export const MSG_PARTICLE_POSITIONS = 1;
export const MSG_SURFACE_TOPOLOGY = 2;
const MAGIC = [0x53, 0x50, 0x4b, 0x31]; // "SPK1"
const TWO_POW_32 = 4294967296;

export type BinaryRejectReason =
  | 'truncated_header'
  | 'bad_magic'
  | 'nonzero_flags'
  | 'unknown_msg_type'
  | 'length_mismatch'
  | 'count_not_multiple_of_3'
  | 'non_finite_position'
  | 'count_mismatch'
  | 'index_out_of_range';

export interface ParticlePositionsFrame {
  kind: 'positions';
  tick: number;
  count: number;
  version: number;
  /** count x 3 values (x, y, z), metres, case frame. */
  positions: Float32Array;
}

export interface SurfaceTopologyFrame {
  kind: 'topology';
  tick: number;
  count: number;
  version: number;
  /** count indices, three per triangle. */
  indices: Uint32Array;
}

export type BinaryFrame = ParticlePositionsFrame | SurfaceTopologyFrame;

export type BinaryDecodeResult =
  | { ok: true; frame: BinaryFrame }
  | { ok: false; action: 'discard' | 'ignore'; reason: BinaryRejectReason };

export interface BinaryContext {
  /**
   * sim.particle_count of the last scene_state received on the connection. Undefined before
   * the first scene_state: checks 8 and 9 are then skipped and must be applied later with
   * checkParticleContext().
   */
  particleCount?: number;
}

function toBytes(data: ArrayBuffer | ArrayBufferView): Uint8Array {
  if (data instanceof ArrayBuffer) return new Uint8Array(data);
  return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
}

/** Applies checks 8 (count_mismatch) and 9 (index_out_of_range) for a known particle count. */
export function checkParticleContext(frame: BinaryFrame, particleCount: number): BinaryRejectReason | null {
  if (frame.kind === 'positions') {
    return frame.count !== particleCount ? 'count_mismatch' : null;
  }
  const idx = frame.indices;
  for (let i = 0; i < idx.length; i++) {
    if ((idx[i] as number) >= particleCount) return 'index_out_of_range';
  }
  return null;
}

/** Decodes and validates one binary frame. Never throws for malformed input. */
export function decodeBinaryFrame(data: ArrayBuffer | ArrayBufferView, ctx: BinaryContext = {}): BinaryDecodeResult {
  const bytes = toBytes(data);
  // 1
  if (bytes.byteLength < HEADER_BYTES) return { ok: false, action: 'discard', reason: 'truncated_header' };
  // 2
  for (let i = 0; i < 4; i++) {
    if (bytes[i] !== MAGIC[i]) return { ok: false, action: 'discard', reason: 'bad_magic' };
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const msgType = view.getUint16(4, true);
  const flags = view.getUint16(6, true);
  // 3
  if (flags !== 0) return { ok: false, action: 'discard', reason: 'nonzero_flags' };
  // 4
  if (msgType !== MSG_PARTICLE_POSITIONS && msgType !== MSG_SURFACE_TOPOLOGY) {
    return { ok: false, action: 'ignore', reason: 'unknown_msg_type' };
  }
  // The client does not validate tick (ws-protocol section 8); values below 2^53 are exact.
  const tick = view.getUint32(8, true) + view.getUint32(12, true) * TWO_POW_32;
  const count = view.getUint32(16, true);
  const version = view.getUint32(20, true);
  const payloadBytes = bytes.byteLength - HEADER_BYTES;
  const elementBytes = msgType === MSG_PARTICLE_POSITIONS ? 12 : 4;
  // 5
  if (payloadBytes !== count * elementBytes) return { ok: false, action: 'discard', reason: 'length_mismatch' };

  let frame: BinaryFrame;
  if (msgType === MSG_SURFACE_TOPOLOGY) {
    // 6
    if (count % 3 !== 0) return { ok: false, action: 'discard', reason: 'count_not_multiple_of_3' };
    const indices = new Uint32Array(count);
    for (let i = 0; i < count; i++) indices[i] = view.getUint32(HEADER_BYTES + 4 * i, true);
    frame = { kind: 'topology', tick, count, version, indices };
  } else {
    const n = count * 3;
    const positions = new Float32Array(n);
    for (let i = 0; i < n; i++) {
      const v = view.getFloat32(HEADER_BYTES + 4 * i, true);
      // 7
      if (!Number.isFinite(v)) return { ok: false, action: 'discard', reason: 'non_finite_position' };
      positions[i] = v;
    }
    frame = { kind: 'positions', tick, count, version, positions };
  }
  // 8 and 9, only when the reference particle count is known.
  if (ctx.particleCount !== undefined) {
    const reason = checkParticleContext(frame, ctx.particleCount);
    if (reason) return { ok: false, action: 'discard', reason };
  }
  return { ok: true, frame };
}

function writeHeader(view: DataView, msgType: number, tick: number, count: number, version: number): void {
  for (let i = 0; i < 4; i++) view.setUint8(i, MAGIC[i] as number);
  view.setUint16(4, msgType, true);
  view.setUint16(6, 0, true);
  if (!Number.isSafeInteger(tick) || tick < 0) throw new RangeError('tick must be an integer in 0..2^53-1');
  view.setUint32(8, tick % TWO_POW_32, true);
  view.setUint32(12, Math.floor(tick / TWO_POW_32), true);
  view.setUint32(16, count, true);
  view.setUint32(20, version, true);
}

/** Encodes a PARTICLE_POSITIONS frame (used by the mock runtime and the tests). */
export function encodeParticlePositions(tick: number, version: number, positions: ArrayLike<number>): Uint8Array {
  if (positions.length % 3 !== 0) throw new RangeError('positions length must be a multiple of 3');
  const count = positions.length / 3;
  const out = new Uint8Array(HEADER_BYTES + positions.length * 4);
  const view = new DataView(out.buffer);
  writeHeader(view, MSG_PARTICLE_POSITIONS, tick, count, version);
  for (let i = 0; i < positions.length; i++) view.setFloat32(HEADER_BYTES + 4 * i, positions[i] as number, true);
  return out;
}

/** Encodes a SURFACE_TOPOLOGY frame (used by the mock runtime and the tests). */
export function encodeSurfaceTopology(tick: number, version: number, indices: ArrayLike<number>): Uint8Array {
  if (indices.length % 3 !== 0) throw new RangeError('index count must be a multiple of 3');
  const out = new Uint8Array(HEADER_BYTES + indices.length * 4);
  const view = new DataView(out.buffer);
  writeHeader(view, MSG_SURFACE_TOPOLOGY, tick, indices.length, version);
  for (let i = 0; i < indices.length; i++) view.setUint32(HEADER_BYTES + 4 * i, indices[i] as number, true);
  return out;
}
