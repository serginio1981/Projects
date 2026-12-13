import { describe, expect, it } from 'vitest';
import {
  buildCaseGeometry,
  CaseBundleError,
  decodeBlob,
  parseManifest,
  referencedBlobNames,
  tetBoundaryFaces,
  type CaseManifest,
} from '../../src/case/bundle.ts';
import { loadCase, type FetchLike } from '../../src/case/loader.ts';
import { interpolatePhase, phaseBlend } from '../../src/case/phase.ts';
import { blockPhaseScale, buildMockBundle } from '../../tools/mock-runtime/bundle.ts';
import { loadSchemas } from '../../tools/contracts.ts';
import { createHash } from 'node:crypto';

const bundle = buildMockBundle();
const enc = new TextEncoder();

function codeOf(fn: () => unknown): string | null {
  try {
    fn();
    return null;
  } catch (e) {
    if (e instanceof CaseBundleError) return e.code;
    throw e; // any other exception is a bug: errors must be controlled
  }
}

function manifestWith(mutate: (m: Record<string, any>) => void): Uint8Array {
  const m = JSON.parse(new TextDecoder().decode(bundle.manifestBytes));
  mutate(m);
  return enc.encode(JSON.stringify(m));
}

describe('mock bundle follows the case-manifest contract', () => {
  it('validates against case-manifest.schema.json with ajv', () => {
    const doc = JSON.parse(new TextDecoder().decode(bundle.manifestBytes));
    expect(loadSchemas().check('case-manifest', doc)).toBeNull();
  });
  it('satisfies the group A/B rules used by the viewer', () => {
    const m = parseManifest(bundle.manifestBytes);
    // every blob listed is referenced and vice versa
    expect(new Set(referencedBlobNames(m))).toEqual(new Set(Object.keys(m.blobs)));
    for (const [name, spec] of Object.entries(m.blobs)) {
      const bytes = bundle.blobs.get(name);
      expect(bytes?.byteLength).toBe(spec.byte_length);
      expect(createHash('sha256').update(bytes as Uint8Array).digest('hex')).toBe(spec.sha256);
    }
    // positive tetrahedra
    const n = bundle.nodes;
    const t = bundle.tets;
    for (let i = 0; i < t.length / 4; i++) {
      const P = (k: number) => [n[3 * t[4 * i + k]!]!, n[3 * t[4 * i + k]! + 1]!, n[3 * t[4 * i + k]! + 2]!];
      const [a, b, c, d] = [P(0), P(1), P(2), P(3)] as number[][];
      const u = b!.map((x, j) => x - a![j]!);
      const v = c!.map((x, j) => x - a![j]!);
      const w = d!.map((x, j) => x - a![j]!);
      const det = (u[1]! * v[2]! - u[2]! * v[1]!) * w[0]! + (u[2]! * v[0]! - u[0]! * v[2]!) * w[1]! + (u[0]! * v[1]! - u[1]! * v[0]!) * w[2]!;
      expect(det).toBeGreaterThan(0);
    }
    const g = buildCaseGeometry(m, bundle.blobs);
    expect(g.surfaces).toHaveLength(2);
    expect(g.simRegion?.nodeCount).toBe(n.length / 3);
  });
  it('boundary faces of the block are closed and outward', () => {
    const faces = tetBoundaryFaces(bundle.tets);
    // closed surface: every edge is shared by exactly two faces, in opposite directions
    const edges = new Map<string, number>();
    for (let f = 0; f < faces.length / 3; f++) {
      for (let e = 0; e < 3; e++) {
        const a = faces[3 * f + e]!;
        const b = faces[3 * f + ((e + 1) % 3)]!;
        edges.set(`${a}>${b}`, (edges.get(`${a}>${b}`) ?? 0) + 1);
      }
    }
    for (const [k, count] of edges) {
      expect(count).toBe(1);
      const [a, b] = k.split('>');
      expect(edges.get(`${b}>${a}`)).toBe(1);
    }
    // 6x3x4 cells: 2 triangles per boundary quad
    expect(faces.length / 3).toBe(2 * 2 * (6 * 3 + 6 * 4 + 3 * 4));
  });
});

describe('case bundle parsing errors are controlled', () => {
  const m = parseManifest(bundle.manifestBytes);
  it('rejects a blob whose size differs from byte_length', () => {
    const blobs = new Map(bundle.blobs);
    blobs.set('sim_nodes', (bundle.blobs.get('sim_nodes') as Uint8Array).subarray(0, 8));
    expect(codeOf(() => buildCaseGeometry(m, blobs))).toBe('blob_size_mismatch');
  });
  it('rejects byte_length inconsistent with the shape', () => {
    const bad = parseManifest(manifestWith((x) => (x.blobs.sim_fixed.byte_length += 4)));
    expect(codeOf(() => decodeBlob(bad, 'sim_fixed', new Uint8Array(bad.blobs['sim_fixed']!.byte_length), { dtype: 'u32', rank: 1 }))).toBe(
      'blob_shape_invalid',
    );
  });
  it('rejects wrong rank, wrong last dimension and wrong dtype', () => {
    const rank = parseManifest(manifestWith((x) => (x.blobs.sim_nodes.shape = [x.blobs.sim_nodes.shape[0] * 3])));
    expect(codeOf(() => buildCaseGeometry(rank, bundle.blobs))).toBe('blob_shape_invalid');
    const last = parseManifest(
      manifestWith((x) => {
        const [n] = x.blobs.sim_tets.shape;
        x.blobs.sim_tets.shape = [n * 2, 2];
      }),
    );
    expect(codeOf(() => buildCaseGeometry(last, bundle.blobs))).toBe('blob_shape_invalid');
    const dtype = parseManifest(manifestWith((x) => (x.blobs.sim_tets.dtype = 'f32')));
    expect(codeOf(() => buildCaseGeometry(dtype, bundle.blobs))).toBe('blob_dtype_invalid');
  });
  it('rejects positions whose first dimension is not phase_count', () => {
    const bad = parseManifest(manifestWith((x) => (x.anatomy.cycle.phase_count = 6)));
    expect(codeOf(() => buildCaseGeometry(bad, bundle.blobs))).toBe('blob_shape_invalid');
  });
  it('rejects out-of-range indices and non-finite floats', () => {
    const blobs = new Map(bundle.blobs);
    const tets = new Uint8Array(bundle.blobs.get('sim_tets') as Uint8Array);
    new DataView(tets.buffer).setUint32(0, 999999, true);
    blobs.set('sim_tets', tets);
    expect(codeOf(() => buildCaseGeometry(m, blobs))).toBe('blob_content_invalid');
    const nodes = new Uint8Array(bundle.blobs.get('sim_nodes') as Uint8Array);
    new DataView(nodes.buffer).setFloat32(4, Number.NaN, true);
    const blobs2 = new Map(bundle.blobs);
    blobs2.set('sim_nodes', nodes);
    expect(codeOf(() => buildCaseGeometry(m, blobs2))).toBe('blob_content_invalid');
  });
  it('rejects a missing blob, a bad manifest and an unknown bundle_format', () => {
    const blobs = new Map(bundle.blobs);
    blobs.delete('body_indices');
    expect(codeOf(() => buildCaseGeometry(m, blobs))).toBe('missing_blob');
    expect(codeOf(() => parseManifest(enc.encode('{"bundle_format":1,"bundle_format":1}')))).toBe('manifest_invalid');
    expect(codeOf(() => parseManifest(enc.encode('not json')))).toBe('manifest_invalid');
    expect(codeOf(() => parseManifest(manifestWith((x) => (x.bundle_format = 2))))).toBe('unsupported_format');
    expect(codeOf(() => parseManifest(manifestWith((x) => (x.blobs.sim_nodes.path = 'blobs/../x.bin'))))).toBe('manifest_invalid');
    expect(codeOf(() => parseManifest(manifestWith((x) => (x.units = 'mm'))))).toBe('manifest_invalid');
  });
  it('loadCase checks the manifest hash against hello and every blob hash', async () => {
    const sha = async (b: Uint8Array) => createHash('sha256').update(b).digest('hex');
    const serve = (tamper?: string): FetchLike => async (url) => {
      let body: Uint8Array | undefined;
      if (url.endsWith('/api/v1/case/manifest')) body = bundle.manifestBytes;
      else {
        const name = decodeURIComponent(url.split('/').pop() ?? '');
        body = bundle.blobs.get(name);
        if (body && name === tamper) {
          body = new Uint8Array(body);
          body[0] = (body[0]! + 1) & 0xff;
        }
      }
      const b = body;
      return { ok: !!b, status: b ? 200 : 404, arrayBuffer: async () => (b ? b.slice().buffer : new ArrayBuffer(0)) };
    };
    const ok = await loadCase({ baseUrl: 'http://x', expectedManifestSha256: bundle.manifestSha256, fetch: serve(), sha256: sha });
    expect(ok.hashesChecked).toBe(true);
    expect(ok.geometry.surfaces[0]?.vertexCount).toBeGreaterThan(0);
    await expect(loadCase({ baseUrl: 'http://x', expectedManifestSha256: 'f'.repeat(64), fetch: serve(), sha256: sha })).rejects.toMatchObject({
      code: 'manifest_hash_mismatch',
    });
    await expect(
      loadCase({ baseUrl: 'http://x', expectedManifestSha256: bundle.manifestSha256, fetch: serve('sim_tets'), sha256: sha }),
    ).rejects.toMatchObject({ code: 'blob_hash_mismatch' });
    const noCrypto = await loadCase({ baseUrl: 'http://x', expectedManifestSha256: 'f'.repeat(64), fetch: serve(), sha256: async () => null });
    expect(noCrypto.hashesChecked).toBe(false);
  });
});

describe('phase interpolation', () => {
  const m: CaseManifest = parseManifest(bundle.manifestBytes);
  const g = buildCaseGeometry(m, bundle.blobs);
  const s = g.surfaces[0]!;
  const stride = s.vertexCount * 3;

  it('is exact at key phases', () => {
    for (let p = 0; p < s.phaseCount; p++) {
      const out = interpolatePhase(s.positions, s.phaseCount, s.vertexCount, p);
      expect(Array.from(out)).toEqual(Array.from(s.positions.subarray(p * stride, (p + 1) * stride)));
    }
  });
  it('blends linearly between consecutive phases', () => {
    const out = interpolatePhase(s.positions, s.phaseCount, s.vertexCount, 2.25);
    for (let k = 0; k < stride; k += 97) {
      const a = s.positions[2 * stride + k]!;
      const b = s.positions[3 * stride + k]!;
      expect(out[k]).toBeCloseTo(a + 0.25 * (b - a), 7);
    }
  });
  it('is periodic: the last phase blends towards phase 0 and phase + count wraps', () => {
    const P = s.phaseCount;
    const mid = interpolatePhase(s.positions, P, s.vertexCount, P - 0.5);
    for (let k = 0; k < stride; k += 53) {
      const a = s.positions[(P - 1) * stride + k]!;
      const b = s.positions[k]!;
      expect(mid[k]).toBeCloseTo(0.5 * (a + b), 7);
    }
    const w1 = interpolatePhase(s.positions, P, s.vertexCount, 1.75);
    const w2 = interpolatePhase(s.positions, P, s.vertexCount, 1.75 + P);
    const w3 = interpolatePhase(s.positions, P, s.vertexCount, 1.75 - P);
    for (let k = 0; k < stride; k++) {
      expect(w2[k]).toBeCloseTo(w1[k]!, 6);
      expect(w3[k]).toBeCloseTo(w1[k]!, 6);
    }
    expect(phaseBlend(P - 0.5, P)).toEqual({ i0: P - 1, i1: 0, w: 0.5 });
  });
  it('matches the analytic phase function of the mock at key phases', () => {
    const [ax] = blockPhaseScale(3, s.phaseCount);
    const out = interpolatePhase(s.positions, s.phaseCount, s.vertexCount, 3);
    expect(out[0]).toBeCloseTo((bundle.nodes[0] as number) * ax, 6);
  });
  it('a static case (phase_count 1) never moves', () => {
    const pos = Float32Array.from([1, 2, 3]);
    expect(Array.from(interpolatePhase(pos, 1, 1, 0.7))).toEqual([1, 2, 3]);
    expect(() => interpolatePhase(pos, 2, 1, 0)).toThrow(RangeError);
  });
});
