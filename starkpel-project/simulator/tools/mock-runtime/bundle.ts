// In-memory case bundle for the mock runtime: a synthetic block (not anatomy) with a phase
// animation, a tetrahedral simulation region and three landmarks. The manifest follows
// contracts/jsonschema/case-manifest.schema.json; the tests validate it with ajv and check the
// cross-field rules of contracts/specs/case-bundle.md section 7 that the viewer relies on.
// The bundle is unsigned: the mock reports signature_verified = false.

import { createHash } from 'node:crypto';
import { tetBoundaryFaces } from '../../src/case/bundle.ts';

export interface MockBundle {
  manifestBytes: Uint8Array;
  manifestSha256: string;
  blobs: Map<string, Uint8Array>;
  caseId: string;
  caseVersion: number;
  title: string;
  phaseCount: number;
  cycleDurationMs: number;
  restPhaseIndex: number;
  /** Rest positions of the simulation nodes (case frame, metres). */
  nodes: Float32Array;
  tets: Uint32Array;
  fixedNodes: Uint32Array;
  /** Hard-limit sphere of the bundle (case frame). */
  hardLimit: { id: string; center: [number, number, number]; radius: number; margin: number };
  landmarks: { id: string; kind: 'advisory' | 'hard_limit'; distance: (p: [number, number, number]) => number; margin: number }[];
  toolsEnabled: string[];
}

export const MOCK_CASE_ID = '4c1f9a2e-7b3d-4e8a-9c21-5d6e7f8a9b0c';

function sha256Hex(b: Uint8Array): string {
  return createHash('sha256').update(b).digest('hex');
}

function f32Bytes(a: Float32Array): Uint8Array {
  const out = new Uint8Array(a.length * 4);
  const v = new DataView(out.buffer);
  for (let i = 0; i < a.length; i++) v.setFloat32(4 * i, a[i] as number, true);
  return out;
}

function u32Bytes(a: Uint32Array): Uint8Array {
  const out = new Uint8Array(a.length * 4);
  const v = new DataView(out.buffer);
  for (let i = 0; i < a.length; i++) v.setUint32(4 * i, a[i] as number, true);
  return out;
}

/** Regular grid of hexahedral cells, each split into 6 positively oriented tetrahedra. */
function blockMesh(nx: number, ny: number, nz: number, size: [number, number, number]) {
  const [sx, sy, sz] = size;
  const id = (i: number, j: number, k: number) => i + (nx + 1) * (j + (ny + 1) * k);
  const nodes: number[] = [];
  for (let k = 0; k <= nz; k++)
    for (let j = 0; j <= ny; j++)
      for (let i = 0; i <= nx; i++) nodes.push((i / nx - 0.5) * sx, (j / ny - 0.5) * sy, (k / nz - 0.5) * sz);
  const P = (n: number): [number, number, number] => [nodes[3 * n] as number, nodes[3 * n + 1] as number, nodes[3 * n + 2] as number];
  const tets: number[] = [];
  // Kuhn subdivision along the cube diagonal 0 -> 6 (consistent across neighbouring cells).
  const paths = [
    [1, 2],
    [1, 5],
    [3, 2],
    [3, 7],
    [4, 5],
    [4, 7],
  ];
  for (let k = 0; k < nz; k++)
    for (let j = 0; j < ny; j++)
      for (let i = 0; i < nx; i++) {
        const c = [
          id(i, j, k),
          id(i + 1, j, k),
          id(i + 1, j + 1, k),
          id(i, j + 1, k),
          id(i, j, k + 1),
          id(i + 1, j, k + 1),
          id(i + 1, j + 1, k + 1),
          id(i, j + 1, k + 1),
        ];
        for (const [p, q] of paths) {
          let t = [c[0], c[p as number], c[q as number], c[6]] as number[];
          const a = P(t[0] as number);
          const b = P(t[1] as number);
          const cc = P(t[2] as number);
          const d = P(t[3] as number);
          const u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
          const v = [cc[0] - a[0], cc[1] - a[1], cc[2] - a[2]];
          const w = [d[0] - a[0], d[1] - a[1], d[2] - a[2]];
          const det =
            (u[1]! * v[2]! - u[2]! * v[1]!) * w[0]! + (u[2]! * v[0]! - u[0]! * v[2]!) * w[1]! + (u[0]! * v[1]! - u[1]! * v[0]!) * w[2]!;
          if (det < 0) t = [t[0], t[2], t[1], t[3]] as number[];
          tets.push(...t);
        }
      }
  const fixed: number[] = [];
  for (let k = 0; k <= nz; k++) for (let i = 0; i <= nx; i++) fixed.push(id(i, 0, k));
  return {
    nodes: Float32Array.from(nodes),
    tets: Uint32Array.from(tets),
    fixed: Uint32Array.from(fixed.sort((a, b) => a - b)),
  };
}

/** UV sphere with outward counter-clockwise triangles. */
function uvSphere(center: [number, number, number], r: number, rings: number, segments: number) {
  const pos: number[] = [];
  const idx: number[] = [];
  for (let i = 0; i <= rings; i++) {
    const th = (Math.PI * i) / rings;
    for (let j = 0; j < segments; j++) {
      const ph = (2 * Math.PI * j) / segments;
      pos.push(center[0] + r * Math.sin(th) * Math.cos(ph), center[1] + r * Math.cos(th), center[2] + r * Math.sin(th) * Math.sin(ph));
    }
  }
  const v = (i: number, j: number) => i * segments + (j % segments);
  for (let i = 0; i < rings; i++)
    for (let j = 0; j < segments; j++) {
      const a = v(i, j);
      const b = v(i + 1, j);
      const c = v(i + 1, j + 1);
      const d = v(i, j + 1);
      if (i !== 0) idx.push(a, d, b);
      if (i !== rings - 1) idx.push(b, d, c);
    }
  return { pos, idx };
}

/** Phase scale of the block surface: breathing motion, exactly 1 at phase 0 (rest phase). */
export function blockPhaseScale(phase: number, phaseCount: number): [number, number, number] {
  const s = Math.sin((2 * Math.PI * phase) / phaseCount);
  return [1 + 0.06 * s, 1 - 0.04 * s, 1 + 0.06 * s];
}

export function buildMockBundle(): MockBundle {
  const phaseCount = 12;
  const cycleDurationMs = 1000;
  const mesh = blockMesh(6, 3, 4, [0.06, 0.03, 0.04]);
  const nodeCount = mesh.nodes.length / 3;
  const surfaceIdx = tetBoundaryFaces(mesh.tets);

  // Block surface: all nodes as vertices (interior ones unused), boundary faces as triangles.
  const blockPos = new Float32Array(phaseCount * nodeCount * 3);
  for (let p = 0; p < phaseCount; p++) {
    const [ax, ay, az] = blockPhaseScale(p, phaseCount);
    for (let n = 0; n < nodeCount; n++) {
      const o = (p * nodeCount + n) * 3;
      blockPos[o] = (mesh.nodes[3 * n] as number) * ax;
      blockPos[o + 1] = (mesh.nodes[3 * n + 1] as number) * ay;
      blockPos[o + 2] = (mesh.nodes[3 * n + 2] as number) * az;
    }
  }

  // A small reference body above the block that moves up and down with the phase.
  const sph = uvSphere([-0.012, 0.03, 0.0], 0.008, 8, 16);
  const sphVerts = sph.pos.length / 3;
  const sphPos = new Float32Array(phaseCount * sphVerts * 3);
  for (let p = 0; p < phaseCount; p++) {
    const dy = 0.004 * Math.sin((2 * Math.PI * p) / phaseCount);
    for (let n = 0; n < sphVerts; n++) {
      const o = (p * sphVerts + n) * 3;
      sphPos[o] = sph.pos[3 * n] as number;
      sphPos[o + 1] = (sph.pos[3 * n + 1] as number) + dy;
      sphPos[o + 2] = sph.pos[3 * n + 2] as number;
    }
  }

  const blobArrays: Record<string, { dtype: 'f32' | 'u32'; shape: number[]; bytes: Uint8Array }> = {
    block_positions: { dtype: 'f32', shape: [phaseCount, nodeCount, 3], bytes: f32Bytes(blockPos) },
    block_indices: { dtype: 'u32', shape: [surfaceIdx.length / 3, 3], bytes: u32Bytes(surfaceIdx) },
    body_positions: { dtype: 'f32', shape: [phaseCount, sphVerts, 3], bytes: f32Bytes(sphPos) },
    body_indices: { dtype: 'u32', shape: [sph.idx.length / 3, 3], bytes: u32Bytes(Uint32Array.from(sph.idx)) },
    sim_nodes: { dtype: 'f32', shape: [nodeCount, 3], bytes: f32Bytes(mesh.nodes) },
    sim_tets: { dtype: 'u32', shape: [mesh.tets.length / 4, 4], bytes: u32Bytes(mesh.tets) },
    sim_fixed: { dtype: 'u32', shape: [mesh.fixed.length], bytes: u32Bytes(mesh.fixed) },
  };
  const blobs = new Map<string, Uint8Array>();
  const blobEntries: Record<string, unknown> = {};
  for (const [name, b] of Object.entries(blobArrays)) {
    blobs.set(name, b.bytes);
    blobEntries[name] = {
      path: `blobs/${name}.bin`,
      dtype: b.dtype,
      shape: b.shape,
      byte_length: b.bytes.byteLength,
      sha256: sha256Hex(b.bytes),
    };
  }

  const hardLimit = { id: 'demo_hard_limit', center: [0.02, 0.0, -0.01] as [number, number, number], radius: 0.006, margin: 0.004 };
  const advisoryPoint: [number, number, number] = [-0.02, 0.015, 0.012];
  const loop: [number, number, number][] = [
    [-0.025, 0.016, -0.015],
    [0.025, 0.016, -0.015],
    [0.025, 0.016, 0.015],
    [-0.025, 0.016, 0.015],
  ];
  const tools = ['navigate', 'clip', 'measure', 'annotate', 'retract', 'resect', 'incise'];
  const manifest = {
    bundle_format: 1,
    case_id: MOCK_CASE_ID,
    case_version: 1,
    title: 'Mock runtime test block (synthetic, not anatomy)',
    created_at: '2026-01-01T00:00:00Z',
    synthetic: true,
    source: { kind: 'synthetic_phantom', generator: 'starkpel-simulator mock-runtime', generator_version: '0.1.0' },
    deid_attestation: null,
    units: 'm',
    anatomy: {
      cycle: {
        phase_count: phaseCount,
        cycle_duration_ms: cycleDurationMs,
        phase_labels: [
          { phase_index: 0, label: 'rest' },
          { phase_index: 3, label: 'peak' },
        ],
      },
      surfaces: [
        {
          id: 'block_outer',
          label: 'Test block surface',
          positions: 'block_positions',
          indices: 'block_indices',
          display: { color: [0.85, 0.55, 0.5], opacity: 1.0 },
        },
        {
          id: 'reference_body',
          label: 'Reference body',
          positions: 'body_positions',
          indices: 'body_indices',
          display: { color: [0.45, 0.6, 0.9], opacity: 0.6 },
        },
      ],
    },
    sim_region: {
      nodes: 'sim_nodes',
      tetrahedra: 'sim_tets',
      fixed_nodes: 'sim_fixed',
      rest_phase_index: 0,
      replaces_surfaces: ['block_outer'],
      material: {
        model: 'xpbd_isotropic',
        density_kg_m3: 1000.0,
        distance_compliance: 1e-6,
        volume_compliance: 1e-8,
        validated: false,
        note: 'Mock runtime: the block is deformed by an analytic function, there is no material model.',
      },
    },
    landmarks: [
      {
        id: hardLimit.id,
        label: 'Demo hard limit',
        role: 'risk_structure',
        kind: 'hard_limit',
        geometry: { type: 'sphere', center: hardLimit.center, radius_m: hardLimit.radius },
        uncertainty_margin_m: hardLimit.margin,
        origin: 'synthetic',
        demo_value: true,
      },
      {
        id: 'demo_point',
        label: 'Demo advisory point',
        role: 'risk_structure',
        kind: 'advisory',
        geometry: { type: 'point', position: advisoryPoint },
        uncertainty_margin_m: 0.006,
        origin: 'synthetic',
        demo_value: true,
      },
      {
        id: 'demo_loop',
        label: 'Demo reference loop',
        role: 'reference',
        kind: 'advisory',
        geometry: { type: 'polyline', points: loop, closed: true },
        uncertainty_margin_m: 0.0,
        origin: 'synthetic',
        demo_value: true,
      },
    ],
    procedure_template: {
      template_format: 1,
      template_id: 'mock_block',
      template_version: 1,
      title: 'Mock template for the test block',
      clinically_validated: false,
      tools_enabled: tools,
      rehearsal: { allowed: true, recommended_phase_index: 0, motion_scale: 0.5 },
      views: [
        {
          id: 'default',
          label: 'Default',
          model_transform: { translation: [0.0, 0.15, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: 1.0 },
        },
      ],
      default_view: 'default',
      steps: [
        { id: 'look', title: 'Look at the block', mode: 'function', tool: 'navigate', instructions: 'Play the cycle.' },
        { id: 'cut', title: 'Remove a corner', mode: 'rehearsal', tool: 'resect', instructions: 'Arm the tool and pinch.' },
      ],
      measurement_definitions: [
        { id: 'free_distance', label: 'Free distance', kind: 'distance', landmark_id: null, required_for_plan: false },
        { id: 'removed_volume', label: 'Removed volume', kind: 'volume', landmark_id: null, required_for_plan: false },
      ],
      annotation_vocabulary: [{ id: 'marker', label: 'Marker', kind: 'marker' }],
      plan_approaches: [
        { id: 'top', label: 'From the top' },
        { id: 'side', label: 'From the side' },
      ],
      warning_thresholds: { min_residual_thickness_mm: null, demo_values: true },
    },
    blobs: blobEntries,
    signing: { key_id: 'mock-unsigned', algorithm: 'ed25519' },
  };
  const manifestBytes = new TextEncoder().encode(`${JSON.stringify(manifest, null, 2)}\n`);

  const dist = (a: [number, number, number], b: [number, number, number]) => Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]);
  const segDist = (p: [number, number, number], a: [number, number, number], b: [number, number, number]) => {
    const ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    const ap = [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
    const len2 = ab[0]! * ab[0]! + ab[1]! * ab[1]! + ab[2]! * ab[2]!;
    const t = len2 === 0 ? 0 : Math.max(0, Math.min(1, (ap[0]! * ab[0]! + ap[1]! * ab[1]! + ap[2]! * ab[2]!) / len2));
    return dist(p, [a[0] + t * ab[0]!, a[1] + t * ab[1]!, a[2] + t * ab[2]!]);
  };
  return {
    manifestBytes,
    manifestSha256: sha256Hex(manifestBytes),
    blobs,
    caseId: MOCK_CASE_ID,
    caseVersion: 1,
    title: manifest.title,
    phaseCount,
    cycleDurationMs,
    restPhaseIndex: 0,
    nodes: mesh.nodes,
    tets: mesh.tets,
    fixedNodes: mesh.fixed,
    hardLimit,
    toolsEnabled: tools,
    landmarks: [
      { id: hardLimit.id, kind: 'hard_limit', margin: hardLimit.margin, distance: (p) => Math.max(0, dist(p, hardLimit.center) - hardLimit.radius) },
      { id: 'demo_point', kind: 'advisory', margin: 0.006, distance: (p) => dist(p, advisoryPoint) },
      {
        id: 'demo_loop',
        kind: 'advisory',
        margin: 0,
        distance: (p) => Math.min(...loop.map((a, i) => segDist(p, a, loop[(i + 1) % loop.length] as [number, number, number]))),
      },
    ],
  };
}
