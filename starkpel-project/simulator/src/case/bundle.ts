// Interpretation of a case bundle served by the runtime (contracts/specs/case-bundle.md).
// The viewer does not verify the signature (the runtime does, ws-protocol section 1), but it
// parses strictly and checks every blob it uses: size, dtype, shape, finiteness and index
// ranges. Every problem becomes a CaseBundleError with a stable code; nothing here throws
// anything else for malformed input.

import { isPlainObject, parseStrictJsonBytes, StrictJsonError } from '../protocol/strict-json.ts';
import type { Tool, Transform, Vec3 } from '../protocol/types.ts';

export type CaseBundleErrorCode =
  | 'manifest_invalid'
  | 'unsupported_format'
  | 'missing_blob'
  | 'blob_size_mismatch'
  | 'blob_shape_invalid'
  | 'blob_dtype_invalid'
  | 'blob_hash_mismatch'
  | 'blob_content_invalid'
  | 'manifest_hash_mismatch';

export class CaseBundleError extends Error {
  readonly code: CaseBundleErrorCode;
  constructor(code: CaseBundleErrorCode, message: string) {
    super(message);
    this.name = 'CaseBundleError';
    this.code = code;
  }
}

export interface BlobSpec {
  path: string;
  dtype: 'f32' | 'u32';
  shape: number[];
  byte_length: number;
  sha256: string;
}

export interface LandmarkGeometryPoint {
  type: 'point';
  position: Vec3;
}
export interface LandmarkGeometryPolyline {
  type: 'polyline';
  points: Vec3[];
  closed: boolean;
}
export interface LandmarkGeometrySphere {
  type: 'sphere';
  center: Vec3;
  radius_m: number;
}
export type LandmarkGeometry = LandmarkGeometryPoint | LandmarkGeometryPolyline | LandmarkGeometrySphere;

export interface Landmark {
  id: string;
  label: string;
  role: 'risk_structure' | 'reference';
  kind: 'advisory' | 'hard_limit';
  geometry: LandmarkGeometry;
  uncertainty_margin_m: number;
  origin: string;
  demo_value: boolean;
}

export interface ManifestSurface {
  id: string;
  label: string;
  positions: string;
  indices: string;
  display: { color: [number, number, number]; opacity: number };
}

export interface ProcedureTemplateSummary {
  template_id: string;
  title: string;
  tools_enabled: Tool[];
  views: { id: string; label: string; model_transform: Transform }[];
  default_view: string | null;
  plan_approaches: { id: string; label: string }[];
  rehearsal: { allowed: boolean; recommended_phase_index: number; motion_scale: number };
  steps: { id: string; title: string; mode: string; tool: string; instructions: string }[];
}

/** The parts of manifest.json the viewer uses (see case-manifest.schema.json). */
export interface CaseManifest {
  bundle_format: 1;
  case_id: string;
  case_version: number;
  title: string;
  synthetic: boolean;
  units: 'm';
  anatomy: {
    cycle: { phase_count: number; cycle_duration_ms: number; phase_labels: { phase_index: number; label: string }[] };
    surfaces: ManifestSurface[];
  };
  sim_region: {
    nodes: string;
    tetrahedra: string;
    fixed_nodes: string;
    rest_phase_index: number;
    replaces_surfaces: string[];
  } | null;
  landmarks: Landmark[];
  procedure_template: ProcedureTemplateSummary;
  blobs: Record<string, BlobSpec>;
}

export interface SurfaceGeometry {
  id: string;
  label: string;
  color: [number, number, number];
  opacity: number;
  phaseCount: number;
  vertexCount: number;
  /** [phase][vertex][3], case frame, metres. */
  positions: Float32Array;
  /** [triangle][3]. */
  indices: Uint32Array;
}

export interface SimRegionGeometry {
  nodeCount: number;
  /** [node][3] at the rest phase. */
  nodes: Float32Array;
  /** [tet][4]. */
  tetrahedra: Uint32Array;
  fixedNodes: Uint32Array;
  restPhaseIndex: number;
  replacesSurfaces: string[];
}

export interface CaseGeometry {
  surfaces: SurfaceGeometry[];
  simRegion: SimRegionGeometry | null;
  landmarks: Landmark[];
}

const NAME_RE = /^[a-z0-9][a-z0-9_.-]{0,63}$/;

function fail(code: CaseBundleErrorCode, message: string): never {
  throw new CaseBundleError(code, message);
}

function req(cond: unknown, what: string): asserts cond {
  if (!cond) fail('manifest_invalid', `manifest: ${what}`);
}

function isInt(v: unknown, min = 0, max = Number.MAX_SAFE_INTEGER): v is number {
  return typeof v === 'number' && Number.isInteger(v) && v >= min && v <= max;
}

function isVec3(v: unknown): v is Vec3 {
  return Array.isArray(v) && v.length === 3 && v.every((x) => typeof x === 'number' && Number.isFinite(x));
}

/**
 * Parses the exact bytes of manifest.json and checks the structure the viewer depends on. It
 * is not a full schema validation (the runtime has done that before serving the bundle).
 */
export function parseManifest(bytes: Uint8Array): CaseManifest {
  let doc: unknown;
  try {
    doc = parseStrictJsonBytes(bytes);
  } catch (e) {
    fail('manifest_invalid', `manifest.json is not strict JSON: ${e instanceof StrictJsonError ? e.message : String(e)}`);
  }
  req(isPlainObject(doc), 'not an object');
  if (doc['bundle_format'] !== 1) fail('unsupported_format', `bundle_format ${String(doc['bundle_format'])} is not supported`);
  req(typeof doc['case_id'] === 'string', 'case_id');
  req(isInt(doc['case_version'], 1), 'case_version');
  req(typeof doc['title'] === 'string', 'title');
  req(typeof doc['synthetic'] === 'boolean', 'synthetic');
  req(doc['units'] === 'm', 'units must be "m"');

  const anatomy = doc['anatomy'];
  req(isPlainObject(anatomy), 'anatomy');
  const cycle = anatomy['cycle'];
  req(isPlainObject(cycle), 'anatomy.cycle');
  req(isInt(cycle['phase_count'], 1, 65535), 'anatomy.cycle.phase_count');
  req(isInt(cycle['cycle_duration_ms'], 1), 'anatomy.cycle.cycle_duration_ms');
  const surfaces = anatomy['surfaces'];
  req(Array.isArray(surfaces) && surfaces.length >= 1, 'anatomy.surfaces');
  for (const s of surfaces) {
    req(isPlainObject(s), 'surface');
    req(typeof s['id'] === 'string' && typeof s['positions'] === 'string' && typeof s['indices'] === 'string', 'surface fields');
    const display = s['display'];
    req(isPlainObject(display) && Array.isArray(display['color']) && typeof display['opacity'] === 'number', 'surface.display');
  }

  const blobs = doc['blobs'];
  req(isPlainObject(blobs), 'blobs');
  for (const [name, spec] of Object.entries(blobs)) {
    req(NAME_RE.test(name), `blob name ${JSON.stringify(name)}`);
    req(isPlainObject(spec), `blobs.${name}`);
    req(spec['path'] === `blobs/${name}.bin`, `blobs.${name}.path must be blobs/${name}.bin`);
    req(spec['dtype'] === 'f32' || spec['dtype'] === 'u32', `blobs.${name}.dtype`);
    const shape = spec['shape'];
    req(Array.isArray(shape) && shape.length >= 1 && shape.length <= 3 && shape.every((d) => isInt(d, 0, 4294967295)), `blobs.${name}.shape`);
    req(isInt(spec['byte_length']), `blobs.${name}.byte_length`);
    req(typeof spec['sha256'] === 'string' && /^[0-9a-f]{64}$/.test(spec['sha256']), `blobs.${name}.sha256`);
  }

  const sim = doc['sim_region'];
  if (sim !== null) {
    req(isPlainObject(sim), 'sim_region');
    req(typeof sim['nodes'] === 'string' && typeof sim['tetrahedra'] === 'string' && typeof sim['fixed_nodes'] === 'string', 'sim_region blobs');
    req(isInt(sim['rest_phase_index'], 0, (cycle['phase_count'] as number) - 1), 'sim_region.rest_phase_index');
    req(Array.isArray(sim['replaces_surfaces']), 'sim_region.replaces_surfaces');
  }

  const landmarks = doc['landmarks'];
  req(Array.isArray(landmarks), 'landmarks');
  for (const l of landmarks) {
    req(isPlainObject(l) && typeof l['id'] === 'string' && typeof l['label'] === 'string', 'landmark');
    const g = l['geometry'];
    req(isPlainObject(g), 'landmark.geometry');
    if (g['type'] === 'point') req(isVec3(g['position']), 'landmark point');
    else if (g['type'] === 'polyline') req(Array.isArray(g['points']) && g['points'].every(isVec3), 'landmark polyline');
    else if (g['type'] === 'sphere') req(isVec3(g['center']) && typeof g['radius_m'] === 'number', 'landmark sphere');
    else fail('manifest_invalid', `manifest: landmark geometry type ${String(g['type'])}`);
  }

  const tpl = doc['procedure_template'];
  req(isPlainObject(tpl), 'procedure_template');
  req(Array.isArray(tpl['tools_enabled']), 'procedure_template.tools_enabled');
  req(Array.isArray(tpl['plan_approaches']), 'procedure_template.plan_approaches');
  req(Array.isArray(tpl['views']), 'procedure_template.views');
  req(isPlainObject(tpl['rehearsal']), 'procedure_template.rehearsal');

  return doc as unknown as CaseManifest;
}

/** Blob names the viewer needs, in a stable order. */
export function referencedBlobNames(m: CaseManifest): string[] {
  const names: string[] = [];
  for (const s of m.anatomy.surfaces) names.push(s.positions, s.indices);
  if (m.sim_region) names.push(m.sim_region.nodes, m.sim_region.tetrahedra, m.sim_region.fixed_nodes);
  return [...new Set(names)];
}

function product(shape: number[]): number {
  return shape.reduce((a, b) => a * b, 1);
}

/**
 * Checks a blob against its manifest entry and the dtype/rank the referencing field requires,
 * and decodes it (little-endian, C order). `lastDim` is the required size of the last
 * dimension, if any.
 */
export function decodeBlob(
  m: CaseManifest,
  name: string,
  bytes: Uint8Array | undefined,
  expect: { dtype: 'f32' | 'u32'; rank: number; lastDim?: number },
): Float32Array | Uint32Array {
  const spec = m.blobs[name];
  if (!spec) fail('missing_blob', `blob ${name} is not listed in manifest.blobs`);
  if (!bytes) fail('missing_blob', `blob ${name} was not downloaded`);
  if (spec.dtype !== expect.dtype) fail('blob_dtype_invalid', `blob ${name}: dtype ${spec.dtype}, expected ${expect.dtype}`);
  if (spec.shape.length !== expect.rank) {
    fail('blob_shape_invalid', `blob ${name}: shape [${spec.shape.join(', ')}] has rank ${spec.shape.length}, expected ${expect.rank}`);
  }
  if (expect.lastDim !== undefined && spec.shape[spec.shape.length - 1] !== expect.lastDim) {
    fail('blob_shape_invalid', `blob ${name}: last dimension must be ${expect.lastDim}`);
  }
  const elements = product(spec.shape);
  if (spec.byte_length !== elements * 4) {
    fail('blob_shape_invalid', `blob ${name}: byte_length ${spec.byte_length} differs from 4 x product(shape) = ${elements * 4}`);
  }
  if (bytes.byteLength !== spec.byte_length) {
    fail('blob_size_mismatch', `blob ${name}: received ${bytes.byteLength} bytes, manifest says ${spec.byte_length}`);
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  if (expect.dtype === 'f32') {
    const out = new Float32Array(elements);
    for (let i = 0; i < elements; i++) {
      const v = view.getFloat32(4 * i, true);
      if (!Number.isFinite(v)) fail('blob_content_invalid', `blob ${name}: non-finite value at element ${i}`);
      out[i] = v;
    }
    return out;
  }
  const out = new Uint32Array(elements);
  for (let i = 0; i < elements; i++) out[i] = view.getUint32(4 * i, true);
  return out;
}

function checkIndices(name: string, idx: Uint32Array, limit: number): void {
  for (let i = 0; i < idx.length; i++) {
    if ((idx[i] as number) >= limit) fail('blob_content_invalid', `blob ${name}: index ${idx[i]} at element ${i} is not below ${limit}`);
  }
}

/** Builds the geometry of every surface and of the simulation region from the decoded blobs. */
export function buildCaseGeometry(m: CaseManifest, blobs: Map<string, Uint8Array>): CaseGeometry {
  const phaseCount = m.anatomy.cycle.phase_count;
  const surfaces: SurfaceGeometry[] = m.anatomy.surfaces.map((s) => {
    const positions = decodeBlob(m, s.positions, blobs.get(s.positions), { dtype: 'f32', rank: 3, lastDim: 3 }) as Float32Array;
    const posShape = m.blobs[s.positions]?.shape ?? [];
    if (posShape[0] !== phaseCount) {
      fail('blob_shape_invalid', `blob ${s.positions}: first dimension ${String(posShape[0])} differs from phase_count ${phaseCount}`);
    }
    const vertexCount = posShape[1] ?? 0;
    const indices = decodeBlob(m, s.indices, blobs.get(s.indices), { dtype: 'u32', rank: 2, lastDim: 3 }) as Uint32Array;
    checkIndices(s.indices, indices, vertexCount);
    const c = s.display.color;
    return {
      id: s.id,
      label: s.label,
      color: [c[0] ?? 0.8, c[1] ?? 0.8, c[2] ?? 0.8],
      opacity: s.display.opacity,
      phaseCount,
      vertexCount,
      positions,
      indices,
    };
  });

  let simRegion: SimRegionGeometry | null = null;
  if (m.sim_region) {
    const r = m.sim_region;
    const nodes = decodeBlob(m, r.nodes, blobs.get(r.nodes), { dtype: 'f32', rank: 2, lastDim: 3 }) as Float32Array;
    const nodeCount = nodes.length / 3;
    const tetrahedra = decodeBlob(m, r.tetrahedra, blobs.get(r.tetrahedra), { dtype: 'u32', rank: 2, lastDim: 4 }) as Uint32Array;
    checkIndices(r.tetrahedra, tetrahedra, nodeCount);
    const fixedNodes = decodeBlob(m, r.fixed_nodes, blobs.get(r.fixed_nodes), { dtype: 'u32', rank: 1 }) as Uint32Array;
    checkIndices(r.fixed_nodes, fixedNodes, nodeCount);
    simRegion = {
      nodeCount,
      nodes,
      tetrahedra,
      fixedNodes,
      restPhaseIndex: r.rest_phase_index,
      replacesSurfaces: [...r.replaces_surfaces],
    };
  }
  return { surfaces, simRegion, landmarks: m.landmarks };
}

/**
 * Boundary triangles of a tetrahedral mesh: faces that belong to exactly one tetrahedron,
 * oriented counter-clockwise seen from outside when the tetrahedra are positively oriented.
 * Used by the mock runtime to produce its SURFACE_TOPOLOGY frames (the viewer itself draws
 * the simulation region only from the topology the runtime sends).
 */
export function tetBoundaryFaces(tets: Uint32Array, removed?: (t: number) => boolean): Uint32Array {
  const faces = new Map<string, [number, number, number] | null>();
  const tetCount = Math.floor(tets.length / 4);
  for (let t = 0; t < tetCount; t++) {
    if (removed?.(t)) continue;
    const a = tets[4 * t] as number;
    const b = tets[4 * t + 1] as number;
    const c = tets[4 * t + 2] as number;
    const d = tets[4 * t + 3] as number;
    // With dot(cross(b-a, c-a), d-a) > 0, these four faces have outward normals.
    const tris: [number, number, number][] = [
      [a, c, b],
      [a, b, d],
      [a, d, c],
      [b, c, d],
    ];
    for (const tri of tris) {
      const key = [...tri].sort((x, y) => x - y).join(',');
      if (faces.has(key)) faces.set(key, null);
      else faces.set(key, tri);
    }
  }
  const out: number[] = [];
  for (const tri of faces.values()) if (tri) out.push(tri[0], tri[1], tri[2]);
  return Uint32Array.from(out);
}
