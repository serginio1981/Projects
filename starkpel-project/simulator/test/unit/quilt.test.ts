import * as THREE from 'three';
import { describe, expect, it } from 'vitest';
import type { ViewSetDescription } from '../../src/protocol/types.ts';
import { cameraForView, quiltLayout, toWebGlProjection, viewForObserverAngle } from '../../src/render/quilt.ts';
import { loadSchemas, readContractJson } from '../../tools/contracts.ts';

const schemas = loadSchemas();
const NAMES = ['rig-8-views-quilt-4x2', 'rig-5-views-quilt-3x2', 'rig-1-view-no-quilt'];
const sets = NAMES.map((n) => readContractJson(`examples/valid/view-set-description/${n}.json`) as ViewSetDescription);

describe('quilt preview geometry', () => {
  it('uses example view sets that validate against view-set-description', () => {
    for (const vs of sets) expect(schemas.check('view-set-description', vs)).toBeNull();
  });

  it('places tile i as ws-protocol section 9 rule 5 says (unscaled)', () => {
    for (const vs of sets) {
      if (!vs.quilt) continue;
      const q = vs.quilt;
      const lay = quiltLayout(vs, q.params.width_px);
      expect([lay.width, lay.height]).toEqual([q.params.width_px, q.params.height_px]);
      lay.rects.forEach((r, i) => {
        const col = i % q.params.columns;
        const row = Math.floor(i / q.params.columns);
        expect(r.x).toBe(col * q.tile_width_px);
        // Bottom-left viewport coordinates: row 0 is at the bottom for order bottom_left.
        const yBottom = q.params.order === 'bottom_left' ? row * q.tile_height_px : (q.params.rows - 1 - row) * q.tile_height_px;
        expect(r.y).toBe(yBottom);
        expect([r.width, r.height]).toEqual([q.tile_width_px, q.tile_height_px]);
      });
    }
  });

  it('scales the layout down and lays views in a row when there is no quilt', () => {
    const vs = sets[0] as ViewSetDescription;
    const lay = quiltLayout(vs, 640);
    expect(lay.width).toBe(640);
    expect(lay.rects).toHaveLength(vs.views.length);
    const single = sets[2] as ViewSetDescription;
    const row = quiltLayout(single, 300);
    expect(row.rects).toHaveLength(single.views.length);
    expect(row.rects[0]?.y).toBe(0);
  });

  it('projects the focal plane centre near the middle of every view', () => {
    const vs = sets[0] as ViewSetDescription;
    for (let i = 0; i < vs.views.length; i++) {
      const cam = cameraForView(vs, i);
      const p = new THREE.Vector3(...vs.focal_plane_center).project(cam);
      expect(Math.abs(p.x)).toBeLessThan(0.05);
      expect(Math.abs(p.y)).toBeLessThan(0.05);
      expect(p.z).toBeGreaterThan(-1);
      expect(p.z).toBeLessThan(1);
    }
  });

  it('converts zero_to_one projections to the WebGL depth range', () => {
    // A zero_to_one projection maps near to 0 and far to 1; after conversion near -> -1, far -> 1.
    const n = 0.2;
    const f = 2;
    const p01 = new THREE.Matrix4().set(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, f / (n - f), (n * f) / (n - f), 0, 0, -1, 0);
    const m = toWebGlProjection(p01.toArray(), 'zero_to_one');
    const near = new THREE.Vector4(0, 0, -n, 1).applyMatrix4(m);
    const far = new THREE.Vector4(0, 0, -f, 1).applyMatrix4(m);
    expect(near.z / near.w).toBeCloseTo(-1, 9);
    expect(far.z / far.w).toBeCloseTo(1, 9);
    const same = toWebGlProjection(p01.toArray(), 'negative_one_to_one');
    expect(same.toArray()).toEqual(p01.toArray());
  });

  it('maps observer angles to zones (view 0 is the leftmost)', () => {
    const vs = sets[0] as ViewSetDescription;
    const e = vs.observer_zone_edges_rad;
    expect(viewForObserverAngle(vs, e[0] as number)).toBe(0);
    expect(viewForObserverAngle(vs, e[e.length - 1] as number)).toBe(vs.views.length - 1);
    for (let i = 0; i < vs.views.length; i++) {
      const mid = ((e[i] as number) + (e[i + 1] as number)) / 2;
      expect(viewForObserverAngle(vs, mid)).toBe(i);
    }
  });
});
