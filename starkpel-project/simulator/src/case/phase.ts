// Phase interpolation of the 4D surfaces (contracts/specs/coordinate-frames.md section 7 and
// case-bundle.md section 3): a continuous phase position `phase` in [0, phase_count) shows the
// linear blend between phase floor(phase) and phase (floor(phase) + 1) mod phase_count with
// weight phase - floor(phase). The cycle is periodic.

export interface PhaseBlend {
  i0: number;
  i1: number;
  w: number;
}

/** Splits a phase position into the two phases to blend and the weight of the second one. */
export function phaseBlend(phase: number, phaseCount: number): PhaseBlend {
  if (!Number.isInteger(phaseCount) || phaseCount < 1) throw new RangeError('phaseCount must be a positive integer');
  if (phaseCount === 1 || !Number.isFinite(phase)) return { i0: 0, i1: 0, w: 0 };
  // The runtime guarantees 0 <= phase < phase_count; wrap anyway so a bad value never indexes
  // outside the blob.
  let p = phase % phaseCount;
  if (p < 0) p += phaseCount;
  const i0 = Math.floor(p);
  const w = p - i0;
  return { i0: i0 % phaseCount, i1: (i0 + 1) % phaseCount, w };
}

/**
 * Writes the interpolated vertex positions for `phase` into `out` (vertexCount x 3).
 * `positions` is the [phase][vertex][3] blob. At a key phase (integer phase) the result is
 * exactly that phase's positions.
 */
export function interpolatePhase(
  positions: Float32Array,
  phaseCount: number,
  vertexCount: number,
  phase: number,
  out: Float32Array = new Float32Array(vertexCount * 3),
): Float32Array {
  const stride = vertexCount * 3;
  if (positions.length !== phaseCount * stride) throw new RangeError('positions length does not match phaseCount x vertexCount x 3');
  if (out.length !== stride) throw new RangeError('out length must be vertexCount x 3');
  const { i0, i1, w } = phaseBlend(phase, phaseCount);
  const o0 = i0 * stride;
  if (w === 0) {
    out.set(positions.subarray(o0, o0 + stride));
    return out;
  }
  const o1 = i1 * stride;
  for (let k = 0; k < stride; k++) {
    const a = positions[o0 + k] as number;
    const b = positions[o1 + k] as number;
    out[k] = a + (b - a) * w;
  }
  return out;
}

/** Time within the cycle (ms) of a phase position (coordinate-frames.md section 7). */
export function phaseToCycleMs(phase: number, phaseCount: number, cycleDurationMs: number): number {
  return (phase * cycleDurationMs) / phaseCount;
}
