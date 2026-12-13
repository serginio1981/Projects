// Client-side state derived from the runtime messages. The runtime is the only source of
// truth: this store keeps the newest scene_state (older or superseded ones are dropped and
// counted) and the newest coherent pair of particle positions and surface topology, following
// ws-protocol section 8 (draw positions only with the topology of the same version; checks 8
// and 9 deferred until the first scene_state of the connection).

import {
  checkParticleContext,
  decodeBinaryFrame,
  type BinaryRejectReason,
  type ParticlePositionsFrame,
  type SurfaceTopologyFrame,
} from '../protocol/binary.ts';
import type { LatencyReportData, SceneStateData, ServerHelloData } from '../protocol/types.ts';

export interface SimGeometry {
  version: number;
  tick: number;
  positions: Float32Array;
  indices: Uint32Array;
  /** Incremented every time the pair changes, so the renderer knows when to upload. */
  serial: number;
}

export interface StoreCounters {
  sceneStatesReceived: number;
  /** scene_state messages replaced by a newer one before being drawn. */
  sceneStatesSuperseded: number;
  /** scene_state messages older than the newest one (tick went backwards). */
  sceneStatesStale: number;
  binaryAccepted: number;
  binaryIgnored: number;
  binaryDiscarded: Partial<Record<BinaryRejectReason, number>>;
}

export class SceneStore {
  hello: ServerHelloData | null = null;
  latest: SceneStateData | null = null;
  latestSeq = -1;
  latency: LatencyReportData | null = null;
  private consumed = true;
  private pendingBinary: (ParticlePositionsFrame | SurfaceTopologyFrame)[] = [];
  private topology: SurfaceTopologyFrame | null = null;
  private positions: ParticlePositionsFrame | null = null;
  private sim: SimGeometry | null = null;
  private serial = 0;
  counters: StoreCounters = this.freshCounters();

  private freshCounters(): StoreCounters {
    return {
      sceneStatesReceived: 0,
      sceneStatesSuperseded: 0,
      sceneStatesStale: 0,
      binaryAccepted: 0,
      binaryIgnored: 0,
      binaryDiscarded: {},
    };
  }

  /** New connection: everything from the previous one is discarded (ws-protocol section 10). */
  onHello(hello: ServerHelloData): void {
    const sameBoot = this.hello?.runtime_boot_id === hello.runtime_boot_id;
    this.hello = hello;
    this.latest = null;
    this.latestSeq = -1;
    this.consumed = true;
    this.pendingBinary = [];
    this.topology = null;
    this.positions = null;
    this.sim = null;
    if (!sameBoot) this.latency = null;
  }

  onDisconnect(): void {
    this.pendingBinary = [];
  }

  private discard(reason: BinaryRejectReason): void {
    this.counters.binaryDiscarded[reason] = (this.counters.binaryDiscarded[reason] ?? 0) + 1;
  }

  /** Returns true if the scene_state was kept as the newest one. */
  onSceneState(seq: number, data: SceneStateData): boolean {
    this.counters.sceneStatesReceived += 1;
    const first = this.latest === null;
    if (this.latest && data.tick < this.latest.tick) {
      this.counters.sceneStatesStale += 1;
      return false;
    }
    if (!this.consumed) this.counters.sceneStatesSuperseded += 1;
    this.latest = data;
    this.latestSeq = seq;
    this.consumed = false;
    if (first && this.pendingBinary.length > 0) {
      const pending = this.pendingBinary;
      this.pendingBinary = [];
      for (const f of pending) {
        const reason = checkParticleContext(f, data.sim.particle_count);
        if (reason) this.discard(reason);
        else this.accept(f);
      }
    }
    return true;
  }

  onLatencyReport(data: LatencyReportData): void {
    this.latency = data;
  }

  onBinary(buf: ArrayBuffer): void {
    const ctx = this.latest ? { particleCount: this.latest.sim.particle_count } : {};
    const r = decodeBinaryFrame(buf, ctx);
    if (!r.ok) {
      if (r.action === 'ignore') this.counters.binaryIgnored += 1;
      else this.discard(r.reason);
      return;
    }
    if (!this.latest) {
      // Checks 8 and 9 are deferred until the first scene_state; keep the newest of each kind.
      this.pendingBinary = this.pendingBinary.filter((f) => f.kind !== r.frame.kind);
      this.pendingBinary.push(r.frame);
      return;
    }
    this.accept(r.frame);
  }

  private accept(f: ParticlePositionsFrame | SurfaceTopologyFrame): void {
    this.counters.binaryAccepted += 1;
    if (f.kind === 'topology') this.topology = f;
    else this.positions = f;
    const t = this.topology;
    const p = this.positions;
    // Only a pair with the same version is drawn; otherwise the last coherent pair stays.
    if (t && p && t.version === p.version) {
      if (!this.sim || this.sim.version !== t.version || this.sim.positions !== p.positions || this.sim.indices !== t.indices) {
        this.serial += 1;
        this.sim = { version: t.version, tick: p.tick, positions: p.positions, indices: t.indices, serial: this.serial };
      }
    }
  }

  /** Coherent simulation geometry (positions and topology of the same version), if any. */
  get simGeometry(): SimGeometry | null {
    return this.sim;
  }

  /** The newest scene_state for drawing; marks it consumed. */
  takeScene(): { scene: SceneStateData; fresh: boolean } | null {
    if (!this.latest) return null;
    const fresh = !this.consumed;
    this.consumed = true;
    return { scene: this.latest, fresh };
  }
}
