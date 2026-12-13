// Three.js (WebGL2) scene of the viewer: table and work volume, the case model under
// model_transform (phase-animated surfaces, simulation mesh, landmarks, measurements,
// annotations, clip plane), the hands reported by the runtime and a ghost of the local virtual
// hands. Everything is in metres; the table frame has +Y up (contracts/specs/coordinate-frames.md).

import * as THREE from 'three';
import { OrbitControls } from 'three/examples/jsm/controls/OrbitControls.js';
import { CSS2DObject, CSS2DRenderer } from 'three/examples/jsm/renderers/CSS2DRenderer.js';
import type { CaseGeometry, Landmark, SurfaceGeometry } from '../case/bundle.ts';
import { interpolatePhase } from '../case/phase.ts';
import { BONES, JOINT_COUNT } from '../hands/model.ts';
import { WORK_VOLUME } from '../hands/virtual-hands.ts';
import type { Hand, Measurement, Annotation, SceneStateData, Vec3 } from '../protocol/types.ts';
import type { SimGeometry } from '../state/store.ts';

export interface FrameInput {
  scene: SceneStateData | null;
  /** Fractional phase to draw the animated surfaces at. */
  phase: number;
  sim: SimGeometry | null;
  ghostHands: Hand[];
}

interface SurfaceEntry {
  data: SurfaceGeometry;
  geo: THREE.BufferGeometry;
  mesh: THREE.Mesh;
  scratch: Float32Array;
  lastPhase: number;
}

interface LandmarkEntry {
  data: Landmark;
  obj: THREE.Object3D;
  mats: (THREE.MeshBasicMaterial | THREE.LineBasicMaterial)[];
  base: THREE.Color;
}

const HIGHLIGHT = new THREE.Color(0xfff27a);

function label(text: string, cls: string): CSS2DObject {
  const div = document.createElement('div');
  div.className = `label ${cls}`;
  div.textContent = text;
  return new CSS2DObject(div);
}

/** Releases GPU resources of a subtree and removes its CSS2D label elements. */
function disposeTree(root: THREE.Object3D): void {
  root.traverse((o) => {
    if (o instanceof CSS2DObject) o.element.remove();
    if (o instanceof THREE.Mesh || o instanceof THREE.Line) {
      o.geometry.dispose();
      const m = o.material as THREE.Material | THREE.Material[];
      for (const x of Array.isArray(m) ? m : [m]) x.dispose();
    }
  });
}

class HandDrawer {
  readonly group = new THREE.Group();
  private readonly joints: THREE.InstancedMesh;
  private readonly bones: THREE.LineSegments;
  private readonly bonePos: Float32Array;
  private readonly m = new THREE.Matrix4();

  constructor(color: number, opacity: number) {
    const transparent = opacity < 1;
    this.joints = new THREE.InstancedMesh(
      new THREE.SphereGeometry(0.004, 10, 8),
      new THREE.MeshStandardMaterial({ color, transparent, opacity, roughness: 0.6 }),
      JOINT_COUNT,
    );
    this.bonePos = new Float32Array(BONES.length * 6);
    const g = new THREE.BufferGeometry();
    g.setAttribute('position', new THREE.BufferAttribute(this.bonePos, 3));
    this.bones = new THREE.LineSegments(g, new THREE.LineBasicMaterial({ color, transparent, opacity }));
    this.joints.frustumCulled = false;
    this.bones.frustumCulled = false;
    this.group.add(this.joints, this.bones);
    this.group.visible = false;
  }

  set(hand: Hand | undefined): void {
    if (!hand) {
      this.group.visible = false;
      return;
    }
    this.group.visible = true;
    for (let i = 0; i < JOINT_COUNT; i++) {
      const p = hand.joints[i] as Vec3;
      this.m.makeTranslation(p[0], p[1], p[2]);
      this.joints.setMatrixAt(i, this.m);
    }
    this.joints.instanceMatrix.needsUpdate = true;
    BONES.forEach(([a, b], k) => {
      const pa = hand.joints[a] as Vec3;
      const pb = hand.joints[b] as Vec3;
      this.bonePos.set(pa, 6 * k);
      this.bonePos.set(pb, 6 * k + 3);
    });
    (this.bones.geometry.getAttribute('position') as THREE.BufferAttribute).needsUpdate = true;
  }
}

export class SceneView {
  readonly renderer: THREE.WebGLRenderer;
  readonly scene = new THREE.Scene();
  readonly camera: THREE.PerspectiveCamera;
  readonly controls: OrbitControls;
  readonly labels: CSS2DRenderer;
  readonly model = new THREE.Group();
  private readonly container: HTMLElement;
  private surfaces: SurfaceEntry[] = [];
  private simMesh: THREE.Mesh;
  private simSerial = -1;
  private simReplaces = new Set<string>();
  private landmarks = new Map<string, LandmarkEntry>();
  private readonly overlays = new THREE.Group();
  private overlayKey = '';
  private readonly clipPlane = new THREE.Plane();
  private readonly clipHelper: THREE.Mesh;
  private clipActive = false;
  private readonly tissueMaterials: THREE.Material[] = [];
  private readonly hands = { left: new HandDrawer(0x4fa3ff, 1), right: new HandDrawer(0xff9f43, 1) };
  private readonly ghosts = { left: new HandDrawer(0x9fc9ff, 0.35), right: new HandDrawer(0xffd2a1, 0.35) };
  private readonly raycaster = new THREE.Raycaster();

  constructor(container: HTMLElement) {
    this.container = container;
    this.renderer = new THREE.WebGLRenderer({ antialias: true, preserveDrawingBuffer: true });
    if (!this.renderer.capabilities.isWebGL2) throw new Error('WebGL2 is required');
    this.renderer.setPixelRatio(Math.min(2, window.devicePixelRatio || 1));
    this.renderer.localClippingEnabled = true;
    this.renderer.domElement.className = 'gl';
    container.appendChild(this.renderer.domElement);
    this.labels = new CSS2DRenderer();
    this.labels.domElement.className = 'labels';
    container.appendChild(this.labels.domElement);

    this.camera = new THREE.PerspectiveCamera(40, 1, 0.01, 10);
    this.camera.position.set(0, 0.32, 0.42);
    this.controls = new OrbitControls(this.camera, this.renderer.domElement);
    this.controls.target.set(0, 0.14, 0);
    this.controls.enableZoom = false; // the wheel drives the hand height; Shift+wheel zooms (app)
    this.controls.mouseButtons = { LEFT: null, MIDDLE: THREE.MOUSE.PAN, RIGHT: THREE.MOUSE.ROTATE };
    this.controls.update();

    this.scene.background = new THREE.Color(0x15181d);
    this.scene.add(new THREE.HemisphereLight(0xdfe8ff, 0x30302a, 1.6));
    const sun = new THREE.DirectionalLight(0xffffff, 1.8);
    sun.position.set(0.4, 1, 0.6);
    this.scene.add(sun);

    // Table (y = 0) and work volume.
    const table = new THREE.Mesh(new THREE.PlaneGeometry(0.9, 0.9), new THREE.MeshStandardMaterial({ color: 0x3a3f47, roughness: 0.9 }));
    table.rotation.x = -Math.PI / 2;
    table.position.y = -0.0005;
    this.scene.add(table);
    const grid = new THREE.GridHelper(0.9, 18, 0x6b7380, 0x4a515b);
    this.scene.add(grid);
    const wv = WORK_VOLUME;
    const box = new THREE.Box3(new THREE.Vector3(wv.minX, 0, wv.minZ), new THREE.Vector3(wv.maxX, wv.maxY, wv.maxZ));
    const vol = new THREE.Box3Helper(box, new THREE.Color(0x5c6b7a));
    this.scene.add(vol);

    this.scene.add(this.model);
    this.model.add(this.overlays);
    const simMat = new THREE.MeshStandardMaterial({ color: 0xd98c8c, roughness: 0.55, side: THREE.DoubleSide });
    this.tissueMaterials.push(simMat);
    this.simMesh = new THREE.Mesh(new THREE.BufferGeometry(), simMat);
    this.simMesh.visible = false;
    this.simMesh.frustumCulled = false;
    this.model.add(this.simMesh);
    this.clipHelper = new THREE.Mesh(
      new THREE.PlaneGeometry(0.12, 0.12),
      new THREE.MeshBasicMaterial({ color: 0x7ad7ff, transparent: true, opacity: 0.12, side: THREE.DoubleSide, depthWrite: false }),
    );
    this.clipHelper.visible = false;
    this.model.add(this.clipHelper);
    for (const h of [this.hands.left, this.hands.right, this.ghosts.left, this.ghosts.right]) this.scene.add(h.group);
    this.resize();
  }

  get canvas(): HTMLCanvasElement {
    return this.renderer.domElement;
  }

  /** Number of case surfaces currently in the scene graph. */
  get surfaceCount(): number {
    return this.surfaces.filter((e) => e.mesh.parent === this.model).length;
  }

  get simVisible(): boolean {
    return this.simMesh.visible;
  }

  /** Clip plane state: whether it is active and how many tissue materials it really clips. */
  clipState(): { active: boolean; clipped: number; total: number } {
    const clipped = this.tissueMaterials.filter((m) => (m.clippingPlanes ?? []).includes(this.clipPlane)).length;
    return { active: this.clipActive, clipped, total: this.tissueMaterials.length };
  }

  /**
   * Bounding rectangle, in CSS pixels relative to the canvas, of the visible case surfaces
   * projected with the current camera; null without surfaces or when they are behind it.
   */
  surfaceScreenRect(): { x: number; y: number; width: number; height: number } | null {
    this.model.updateMatrixWorld(true);
    const box = new THREE.Box3();
    for (const e of this.surfaces) {
      if (e.mesh.parent !== this.model) continue;
      e.geo.computeBoundingBox();
      if (e.geo.boundingBox) box.union(e.geo.boundingBox.clone().applyMatrix4(e.mesh.matrixWorld));
    }
    if (box.isEmpty()) return null;
    const w = this.canvas.clientWidth;
    const h = this.canvas.clientHeight;
    let x0 = Infinity;
    let y0 = Infinity;
    let x1 = -Infinity;
    let y1 = -Infinity;
    for (let i = 0; i < 8; i++) {
      const v = new THREE.Vector3(i & 1 ? box.max.x : box.min.x, i & 2 ? box.max.y : box.min.y, i & 4 ? box.max.z : box.min.z).project(this.camera);
      if (v.z < -1 || v.z > 1) return null;
      x0 = Math.min(x0, ((v.x + 1) / 2) * w);
      x1 = Math.max(x1, ((v.x + 1) / 2) * w);
      y0 = Math.min(y0, ((1 - v.y) / 2) * h);
      y1 = Math.max(y1, ((1 - v.y) / 2) * h);
    }
    const cx0 = Math.max(0, Math.floor(x0));
    const cy0 = Math.max(0, Math.floor(y0));
    const cx1 = Math.min(w, Math.ceil(x1));
    const cy1 = Math.min(h, Math.ceil(y1));
    if (cx1 <= cx0 || cy1 <= cy0) return null;
    return { x: cx0, y: cy0, width: cx1 - cx0, height: cy1 - cy0 };
  }

  resize(): void {
    const w = Math.max(1, this.container.clientWidth);
    const h = Math.max(1, this.container.clientHeight);
    this.renderer.setSize(w, h, false);
    this.labels.setSize(w, h);
    this.camera.aspect = w / h;
    this.camera.updateProjectionMatrix();
  }

  /** Moves the camera toward (factor < 1) or away from (factor > 1) the orbit target. */
  zoom(factor: number): void {
    const d = this.camera.position.clone().sub(this.controls.target);
    const len = THREE.MathUtils.clamp(d.length() * factor, 0.08, 3);
    this.camera.position.copy(this.controls.target).add(d.setLength(len));
    this.controls.update();
  }

  /** Intersection of the pointer ray with the horizontal plane y = height (table frame). */
  pickHorizontal(clientX: number, clientY: number, height: number): Vec3 | null {
    const r = this.canvas.getBoundingClientRect();
    const ndc = new THREE.Vector2(((clientX - r.left) / r.width) * 2 - 1, -((clientY - r.top) / r.height) * 2 + 1);
    this.raycaster.setFromCamera(ndc, this.camera);
    const p = new THREE.Vector3();
    const hit = this.raycaster.ray.intersectPlane(new THREE.Plane(new THREE.Vector3(0, 1, 0), -height), p);
    return hit ? [p.x, p.y, p.z] : null;
  }

  // --------------------------------------------------------------------------------------------
  // Case

  setCase(geom: CaseGeometry | null): void {
    for (const s of this.surfaces) {
      this.model.remove(s.mesh);
      s.geo.dispose();
      (s.mesh.material as THREE.Material).dispose();
    }
    this.surfaces = [];
    for (const l of this.landmarks.values()) {
      this.model.remove(l.obj);
      disposeTree(l.obj);
    }
    this.landmarks.clear();
    this.tissueMaterials.length = 1;
    this.simReplaces = new Set(geom?.simRegion?.replacesSurfaces ?? []);
    this.simSerial = -1;
    this.simMesh.visible = false;
    if (!geom) return;
    for (const data of geom.surfaces) {
      const geo = new THREE.BufferGeometry();
      const scratch = new Float32Array(data.vertexCount * 3);
      scratch.set(data.positions.subarray(0, data.vertexCount * 3));
      geo.setAttribute('position', new THREE.BufferAttribute(scratch, 3));
      geo.setIndex(new THREE.BufferAttribute(data.indices, 1));
      geo.computeVertexNormals();
      const transparent = data.opacity < 1;
      const mat = new THREE.MeshStandardMaterial({
        color: new THREE.Color(data.color[0], data.color[1], data.color[2]),
        transparent,
        opacity: data.opacity,
        depthWrite: !transparent,
        roughness: 0.6,
        side: THREE.DoubleSide,
      });
      // A clip plane may already be active (scene_state usually arrives before the case has
      // finished downloading): new materials must be clipped like the existing ones.
      mat.clippingPlanes = this.clipActive ? [this.clipPlane] : null;
      this.tissueMaterials.push(mat);
      const mesh = new THREE.Mesh(geo, mat);
      mesh.name = `surface:${data.id}`;
      mesh.frustumCulled = false;
      this.model.add(mesh);
      this.surfaces.push({ data, geo, mesh, scratch, lastPhase: Number.NaN });
    }
    for (const l of geom.landmarks) this.addLandmark(l);
  }

  private addLandmark(l: Landmark): void {
    const base = new THREE.Color(l.kind === 'hard_limit' ? 0xff5252 : 0xffb74d);
    const mats: LandmarkEntry['mats'] = [];
    const group = new THREE.Group();
    group.name = `landmark:${l.id}`;
    const g = l.geometry;
    let anchor: Vec3;
    if (g.type === 'sphere') {
      const m = new THREE.MeshBasicMaterial({ color: base, wireframe: true, transparent: true, opacity: 0.55 });
      mats.push(m);
      const s = new THREE.Mesh(new THREE.SphereGeometry(g.radius_m, 18, 12), m);
      s.position.set(...g.center);
      group.add(s);
      const mm = new THREE.MeshBasicMaterial({ color: base, transparent: true, opacity: 0.12, depthWrite: false });
      mats.push(mm);
      const margin = new THREE.Mesh(new THREE.SphereGeometry(g.radius_m + l.uncertainty_margin_m, 18, 12), mm);
      margin.position.set(...g.center);
      group.add(margin);
      anchor = [g.center[0], g.center[1] + g.radius_m, g.center[2]];
    } else if (g.type === 'point') {
      const m = new THREE.MeshBasicMaterial({ color: base });
      mats.push(m);
      const s = new THREE.Mesh(new THREE.SphereGeometry(0.0015, 10, 8), m);
      s.position.set(...g.position);
      group.add(s);
      anchor = g.position;
    } else {
      const m = new THREE.LineBasicMaterial({ color: base });
      mats.push(m);
      const geo = new THREE.BufferGeometry().setFromPoints(g.points.map((p) => new THREE.Vector3(...p)));
      group.add(g.closed ? new THREE.LineLoop(geo, m) : new THREE.Line(geo, m));
      anchor = g.points[0] ?? [0, 0, 0];
    }
    const lab = label(l.label, l.kind === 'hard_limit' ? 'lm-hard' : 'lm-adv');
    lab.position.set(anchor[0], anchor[1] + 0.004, anchor[2]);
    group.add(lab);
    this.model.add(group);
    this.landmarks.set(l.id, { data: l, obj: group, mats, base });
  }

  // --------------------------------------------------------------------------------------------
  // Per frame

  update(input: FrameInput): void {
    const s = input.scene;
    if (s) {
      const t = s.model_transform;
      this.model.position.set(...t.translation);
      this.model.quaternion.set(t.rotation[0], t.rotation[1], t.rotation[2], t.rotation[3]).normalize();
      this.model.scale.setScalar(t.scale);
    }
    this.model.updateMatrixWorld(true);

    // Simulation mesh: drawn only with a coherent (positions, topology) pair of the same version.
    const simVisible = !!(s?.sim.active && input.sim);
    if (input.sim && input.sim.serial !== this.simSerial) {
      const g = this.simMesh.geometry;
      g.setAttribute('position', new THREE.BufferAttribute(input.sim.positions, 3));
      g.setIndex(new THREE.BufferAttribute(input.sim.indices, 1));
      g.computeVertexNormals();
      this.simSerial = input.sim.serial;
    }
    this.simMesh.visible = simVisible;

    for (const e of this.surfaces) {
      e.mesh.visible = !(simVisible && this.simReplaces.has(e.data.id));
      if (e.mesh.visible && e.lastPhase !== input.phase) {
        interpolatePhase(e.data.positions, e.data.phaseCount, e.data.vertexCount, input.phase, e.scratch);
        (e.geo.getAttribute('position') as THREE.BufferAttribute).needsUpdate = true;
        e.geo.computeVertexNormals();
        e.lastPhase = input.phase;
      }
    }

    // Clip plane (case frame): hides dot(p - point, normal) < 0, the same convention as three.js.
    const clip = s?.clip_plane ?? null;
    if (clip) {
      const n = new THREE.Vector3(...clip.normal).normalize();
      const p = new THREE.Vector3(...clip.point);
      this.clipPlane.setFromNormalAndCoplanarPoint(n, p).applyMatrix4(this.model.matrixWorld);
      this.clipHelper.position.copy(p);
      this.clipHelper.quaternion.setFromUnitVectors(new THREE.Vector3(0, 0, 1), n);
    }
    if (!!clip !== this.clipActive) {
      this.clipActive = !!clip;
      for (const m of this.tissueMaterials) m.clippingPlanes = clip ? [this.clipPlane] : null;
    }
    this.clipHelper.visible = !!clip;

    // Landmark highlight: margin warnings and pending risks reported by the runtime.
    const hot = new Set<string>();
    for (const w of s?.warnings ?? []) if (w.code === 'landmark_margin_violated' && w.subject) hot.add(w.subject);
    for (const r of s?.pending_risks ?? []) if (r.landmark_id) hot.add(r.landmark_id);
    for (const [id, e] of this.landmarks) {
      const c = hot.has(id) ? HIGHLIGHT : e.base;
      for (const m of e.mats) m.color.copy(c);
      (e.obj.children.find((o) => o instanceof CSS2DObject) as CSS2DObject | undefined)?.element.classList.toggle('hot', hot.has(id));
    }

    this.updateOverlays(s?.measurements ?? [], s?.annotations ?? []);

    const hands = s?.hands ?? [];
    this.hands.left.set(hands.find((h) => h.handedness === 'left'));
    this.hands.right.set(hands.find((h) => h.handedness === 'right'));
    this.ghosts.left.set(input.ghostHands.find((h) => h.handedness === 'left'));
    this.ghosts.right.set(input.ghostHands.find((h) => h.handedness === 'right'));
  }

  private updateOverlays(ms: Measurement[], as: Annotation[]): void {
    const key = JSON.stringify([ms.map((m) => [m.id, m.points, m.value, m.stale]), as.map((a) => [a.id, a.position, a.label, a.visible])]);
    if (key === this.overlayKey) return;
    this.overlayKey = key;
    for (const c of [...this.overlays.children]) {
      this.overlays.remove(c);
      disposeTree(c);
    }
    for (const m of ms) {
      const pts = m.points.map((p) => new THREE.Vector3(...p));
      if (pts.length >= 2) {
        const line = new THREE.Line(new THREE.BufferGeometry().setFromPoints(pts), new THREE.LineBasicMaterial({ color: m.stale ? 0x8a8f98 : 0x7cf29a }));
        this.overlays.add(line);
      }
      const at = pts.length > 0 ? pts.reduce((a, b) => a.clone().add(b)).multiplyScalar(1 / pts.length) : new THREE.Vector3();
      const text = `${m.label ?? m.kind}: ${m.value === null ? '—' : m.value.toFixed(1)} ${m.unit}${m.stale ? ' *' : ''}`;
      const lab = label(text, m.stale ? 'meas stale' : 'meas');
      lab.position.copy(at);
      this.overlays.add(lab);
    }
    for (const a of as) {
      if (!a.visible) continue;
      const mk = new THREE.Mesh(new THREE.OctahedronGeometry(0.002), new THREE.MeshBasicMaterial({ color: 0xb388ff }));
      mk.position.set(...a.position);
      this.overlays.add(mk);
      const lab = label(a.text ? `${a.label}: ${a.text}` : a.label, 'note');
      lab.position.set(a.position[0], a.position[1] + 0.004, a.position[2]);
      this.overlays.add(lab);
    }
  }

  render(): void {
    this.controls.update();
    this.renderer.render(this.scene, this.camera);
    this.labels.render(this.scene, this.camera);
  }

  dispose(): void {
    this.controls.dispose();
    this.renderer.dispose();
  }
}
