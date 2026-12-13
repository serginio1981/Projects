// Multiview quilt preview. Renders the scene once per camera of hello.data.display.view_set
// with the exact view and projection matrices the runtime describes, into the tile rectangles
// of its quilt (scaled down to fit). This is a geometric preview only: it does not emulate the
// lenticular or any other optics of a light-field display.

import * as THREE from 'three';
import type { TileRect, ViewSetDescription } from '../protocol/types.ts';

/** Converts a projection with zero_to_one clip depth to the -1..1 range WebGL expects. */
export function toWebGlProjection(p: number[], clipDepth: ViewSetDescription['clip_depth']): THREE.Matrix4 {
  const m = new THREE.Matrix4().fromArray(p);
  if (clipDepth === 'zero_to_one') {
    // z' = 2 z - w, applied to the row of z.
    const fix = new THREE.Matrix4().set(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 2, -1, 0, 0, 0, 1);
    m.premultiply(fix);
  }
  return m;
}

export function cameraForView(vs: ViewSetDescription, index: number): THREE.Camera {
  const v = vs.views[index];
  if (!v) throw new RangeError(`view ${index} out of range`);
  const cam = new THREE.Camera();
  cam.matrixAutoUpdate = false;
  cam.matrix.fromArray(v.view).invert(); // camera-to-table
  cam.matrixWorldNeedsUpdate = true;
  cam.projectionMatrix.copy(toWebGlProjection(v.projection, vs.clip_depth));
  cam.projectionMatrixInverse.copy(cam.projectionMatrix).invert();
  cam.updateMatrixWorld(true);
  return cam;
}

export interface QuiltLayout {
  width: number;
  height: number;
  /** Tile rectangles in WebGL viewport coordinates (origin bottom-left), already scaled. */
  rects: TileRect[];
  /** Same rectangles with a top-left origin (for reading pixels from a screenshot). */
  rectsTopLeft: TileRect[];
}

/**
 * Layout of the preview canvas. With a quilt, its rectangles are scaled by `scale`; without
 * one, the views are laid out in a single row of tiles with the view-set aspect ratio.
 */
export function quiltLayout(vs: ViewSetDescription, maxWidth: number): QuiltLayout {
  const n = vs.views.length;
  if (vs.quilt) {
    const q = vs.quilt;
    const k = Math.min(1, maxWidth / q.params.width_px);
    const W = Math.max(1, Math.round(q.params.width_px * k));
    const H = Math.max(1, Math.round(q.params.height_px * k));
    const tw = Math.max(1, Math.floor(q.tile_width_px * k));
    const th = Math.max(1, Math.floor(q.tile_height_px * k));
    const rects: TileRect[] = [];
    const top: TileRect[] = [];
    for (const r of q.view_rects) {
      const x = Math.round(r.x * k);
      const yOrigin = Math.round(r.y * k);
      // Rectangle with the quilt's own pixel origin, converted to both conventions.
      const yBottom = q.pixel_origin === 'bottom_left' ? yOrigin : H - yOrigin - th;
      rects.push({ x, y: yBottom, width: tw, height: th });
      top.push({ x, y: H - yBottom - th, width: tw, height: th });
    }
    return { width: W, height: H, rects, rectsTopLeft: top };
  }
  const tw = Math.max(1, Math.floor(maxWidth / Math.max(1, n)));
  const th = Math.max(1, Math.round(tw / vs.params.aspect_ratio));
  const rects = vs.views.map((_, i) => ({ x: i * tw, y: 0, width: tw, height: th }));
  return { width: tw * n, height: th, rects, rectsTopLeft: rects.map((r) => ({ ...r })) };
}

/** View whose observer zone contains `angleRad` (zone i belongs to view i, view 0 is leftmost). */
export function viewForObserverAngle(vs: ViewSetDescription, angleRad: number): number {
  const e = vs.observer_zone_edges_rad;
  const n = vs.views.length;
  for (let i = 0; i < n; i++) {
    const hi = e[i + 1];
    if (hi !== undefined && angleRad <= hi) return i;
  }
  return n - 1;
}

export class QuiltPreview {
  readonly renderer: THREE.WebGLRenderer;
  readonly observerRenderer: THREE.WebGLRenderer;
  private vs: ViewSetDescription | null = null;
  private cams: THREE.Camera[] = [];
  layout: QuiltLayout | null = null;
  observerView = 0;
  private readonly maxWidth: number;

  constructor(quiltCanvas: HTMLCanvasElement, observerCanvas: HTMLCanvasElement, maxWidth = 640) {
    this.maxWidth = maxWidth;
    this.renderer = new THREE.WebGLRenderer({ canvas: quiltCanvas, antialias: false, preserveDrawingBuffer: true });
    this.renderer.setPixelRatio(1);
    this.renderer.localClippingEnabled = true;
    this.observerRenderer = new THREE.WebGLRenderer({ canvas: observerCanvas, antialias: true, preserveDrawingBuffer: true });
    this.observerRenderer.setPixelRatio(1);
    this.observerRenderer.localClippingEnabled = true;
  }

  get viewSet(): ViewSetDescription | null {
    return this.vs;
  }

  setViewSet(vs: ViewSetDescription | null): void {
    this.vs = vs;
    this.cams = vs ? vs.views.map((_, i) => cameraForView(vs, i)) : [];
    this.layout = vs ? quiltLayout(vs, this.maxWidth) : null;
    if (this.layout && vs) {
      this.renderer.setSize(this.layout.width, this.layout.height, false);
      const ow = Math.min(320, this.maxWidth);
      this.observerRenderer.setSize(ow, Math.round(ow / vs.params.aspect_ratio), false);
    }
    this.observerView = vs ? viewForObserverAngle(vs, 0) : 0;
  }

  setObserverAngle(angleRad: number): number {
    if (this.vs) this.observerView = viewForObserverAngle(this.vs, angleRad);
    return this.observerView;
  }

  render(scene: THREE.Scene): void {
    const layout = this.layout;
    if (!layout) return;
    const r = this.renderer;
    r.setScissorTest(false);
    r.setClearColor(0x000000, 1);
    r.clear();
    r.setScissorTest(true);
    this.cams.forEach((cam, i) => {
      const rect = layout.rects[i];
      if (!rect) return;
      r.setViewport(rect.x, rect.y, rect.width, rect.height);
      r.setScissor(rect.x, rect.y, rect.width, rect.height);
      r.render(scene, cam);
    });
    r.setScissorTest(false);
    const cam = this.cams[this.observerView];
    if (cam) this.observerRenderer.render(scene, cam);
  }

  dispose(): void {
    this.renderer.dispose();
    this.observerRenderer.dispose();
  }
}
