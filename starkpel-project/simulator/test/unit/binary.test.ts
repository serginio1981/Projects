import { describe, expect, it } from 'vitest';
import {
  checkParticleContext,
  decodeBinaryFrame,
  encodeParticlePositions,
  encodeSurfaceTopology,
} from '../../src/protocol/binary.ts';
import { readContractJson } from '../../tools/contracts.ts';

interface ValidVector {
  name: string;
  msg_type: number;
  tick: number;
  count: number;
  version: number;
  positions?: number[][];
  indices?: number[];
  frame_hex: string;
}
interface InvalidVector {
  name: string;
  frame_hex: string;
  expected_action: 'discard' | 'ignore';
  reason: string;
  context?: { particle_count: number };
}
const vectors = readContractJson('vectors/ws-binary-frames.json') as {
  check_order: string[];
  valid: ValidVector[];
  invalid: InvalidVector[];
};

function hex(h: string): Uint8Array {
  const out = new Uint8Array(h.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(h.slice(2 * i, 2 * i + 2), 16);
  return out;
}
function toHex(b: Uint8Array): string {
  return Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
}

describe('SPK1 binary decoder against contracts/vectors/ws-binary-frames.json', () => {
  it('has the expected vector set', () => {
    expect(vectors.valid.length).toBeGreaterThanOrEqual(7);
    expect(vectors.invalid.length).toBeGreaterThanOrEqual(13);
  });

  for (const v of vectors.valid) {
    it(`decodes valid frame ${v.name}`, () => {
      const r = decodeBinaryFrame(hex(v.frame_hex));
      expect(r.ok).toBe(true);
      if (!r.ok) return;
      expect(r.frame.tick).toBe(v.tick);
      expect(r.frame.count).toBe(v.count);
      expect(r.frame.version).toBe(v.version);
      if (v.msg_type === 1) {
        expect(r.frame.kind).toBe('positions');
        if (r.frame.kind !== 'positions') return;
        const flat = (v.positions ?? []).flat();
        expect(r.frame.positions.length).toBe(flat.length);
        flat.forEach((x, i) => expect(r.frame.kind === 'positions' && r.frame.positions[i]).toBe(Math.fround(x)));
        // The encoder reproduces the vector bytes exactly.
        expect(toHex(encodeParticlePositions(v.tick, v.version, flat))).toBe(v.frame_hex);
      } else {
        expect(r.frame.kind).toBe('topology');
        if (r.frame.kind !== 'topology') return;
        expect(Array.from(r.frame.indices)).toEqual(v.indices);
        expect(toHex(encodeSurfaceTopology(v.tick, v.version, v.indices ?? []))).toBe(v.frame_hex);
      }
    });
  }

  for (const v of vectors.invalid) {
    it(`rejects invalid frame ${v.name} with ${v.reason}`, () => {
      const ctx = v.context ? { particleCount: v.context.particle_count } : {};
      const r = decodeBinaryFrame(hex(v.frame_hex), ctx);
      expect(r.ok).toBe(false);
      if (r.ok) return;
      expect(r.reason).toBe(v.reason);
      expect(r.action).toBe(v.expected_action);
    });
  }

  it('skips checks 8 and 9 without context and applies them later', () => {
    const v = vectors.invalid.find((x) => x.reason === 'count_mismatch');
    const w = vectors.invalid.find((x) => x.reason === 'index_out_of_range');
    expect(v && w).toBeTruthy();
    if (!v || !w) return;
    const a = decodeBinaryFrame(hex(v.frame_hex));
    const b = decodeBinaryFrame(hex(w.frame_hex));
    expect(a.ok && b.ok).toBe(true);
    if (!a.ok || !b.ok) return;
    expect(checkParticleContext(a.frame, 5)).toBe('count_mismatch');
    expect(checkParticleContext(a.frame, 4)).toBeNull();
    expect(checkParticleContext(b.frame, 4)).toBe('index_out_of_range');
    expect(checkParticleContext(b.frame, 5)).toBeNull();
  });

  it('accepts an unaligned view without throwing', () => {
    const v = vectors.valid[0] as ValidVector;
    const raw = hex(v.frame_hex);
    const padded = new Uint8Array(raw.length + 1);
    padded.set(raw, 1);
    const r = decodeBinaryFrame(new Uint8Array(padded.buffer, 1, raw.length));
    expect(r.ok).toBe(true);
  });

  it('never throws on random bytes', () => {
    let seed = 12345;
    const rnd = () => {
      seed = (seed * 1103515245 + 12345) & 0x7fffffff;
      return seed;
    };
    for (let n = 0; n < 500; n++) {
      const len = rnd() % 64;
      const b = new Uint8Array(len);
      for (let i = 0; i < len; i++) b[i] = rnd() & 0xff;
      if (len >= 4 && n % 2 === 0) b.set([0x53, 0x50, 0x4b, 0x31], 0);
      expect(() => decodeBinaryFrame(b, { particleCount: 3 })).not.toThrow();
    }
  });
});
