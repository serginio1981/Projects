//! XPBD soft tissue on a tetrahedral mesh.

use glam::{DVec3, Vec3};
use sha2::{Digest, Sha256};

use crate::config::{Material, Quality, SimConfig};
use crate::error::{MeshError, SimError};
use crate::geom::{
    closest_point_on_triangle, pack_bits, ray_tet_interval, segment_hits_triangle, signed_volume,
    unpack_bits, TET_EDGES, TET_FACES,
};
use crate::kernel::{
    substep, AttachConstraint, ConstraintSet, DistanceConstraint, Particles, SubstepParams,
    VolumeConstraint,
};
use crate::mesh::{TetMesh, NO_TET};
use crate::model::{
    GrabId, GrabNode, GrabState, NearestNode, RayInterval, RemovalReport, Snapshot, StepStats,
    SurfaceProximity, TissueModel,
};
use crate::region::{BladeSweep, Region};

/// Gaps between consecutive ray intervals shorter than this (m) are closed, and intervals
/// shorter than this are dropped: they are rounding artefacts of adjacent tetrahedra.
const RAY_MERGE_TOLERANCE: f64 = 1.0e-7;

/// Soft tissue simulated with small-step XPBD on a tetrahedral mesh.
///
/// Constraints: one distance constraint per unique edge of the live tetrahedra and one volume
/// constraint per live tetrahedron, both with compliance (see [`Material`]). Node masses are
/// lumped: each live tetrahedron gives a quarter of `density * rest volume` to each of its
/// nodes. Fixed nodes and nodes without live tetrahedra have zero inverse mass.
///
/// Everything is single threaded and iterates in index order, so the results depend only on
/// the sequence of calls and their arguments.
#[derive(Debug, Clone)]
pub struct XpbdTissue {
    material: Material,
    config: SimConfig,

    // Immutable topology and rest data.
    tets: Vec<[u32; 4]>,
    neighbors: Vec<[u32; 4]>,
    rest_positions: Vec<Vec3>,
    rest_volume: Vec<f64>,
    total_rest_volume: f64,
    edges: Vec<[u32; 2]>,
    edge_rest: Vec<f32>,
    tet_edges: Vec<[u32; 6]>,

    // Dynamic state (what a snapshot stores).
    pos: Vec<Vec3>,
    vel: Vec<Vec3>,
    removed: Vec<bool>,
    fixed: Vec<bool>,
    grabs: Vec<GrabState>,
    next_grab_id: u32,
    step_index: u64,

    // Monotonic counter, deliberately not part of snapshots.
    surface_version: u32,

    // Derived from (removed, fixed, material); rebuilt from scratch by `rebuild_derived`.
    mass: Vec<f32>,
    inv_mass: Vec<f32>,
    node_active: Vec<bool>,
    edge_use: Vec<u32>,
    active_edges: Vec<DistanceConstraint>,
    active_tets: Vec<VolumeConstraint>,
    surface: Vec<[u32; 3]>,
    removed_volume: f64,
    removed_count: u32,

    // Scratch buffers.
    disp: Vec<Vec3>,
    backup_pos: Vec<Vec3>,
    backup_vel: Vec<Vec3>,
    attach: Vec<AttachConstraint>,
}

impl XpbdTissue {
    /// Builds the model in the rest configuration of `mesh`, with every node free.
    pub fn new(mesh: &TetMesh, material: Material, config: SimConfig) -> Result<Self, SimError> {
        material.validate()?;
        config.validate()?;
        let nodes = mesh.nodes();
        let tets = mesh.tets();

        let rest_volume: Vec<f64> = tets
            .iter()
            .map(|tet| {
                let p = tet.map(|n| nodes[n as usize].as_dvec3());
                signed_volume(p[0], p[1], p[2], p[3])
            })
            .collect();
        let total_rest_volume = rest_volume.iter().sum();

        // Unique edges, sorted by (lower node, higher node). Each (tet, slot) entry is tagged
        // with its key, sorted, and numbered while scanning the runs of equal keys.
        let mut slots: Vec<(u64, u32)> = Vec::with_capacity(tets.len() * 6);
        for (t, tet) in tets.iter().enumerate() {
            for (s, [a, b]) in TET_EDGES.iter().enumerate() {
                let (lo, hi) = (tet[*a].min(tet[*b]), tet[*a].max(tet[*b]));
                slots.push(((u64::from(lo) << 32) | u64::from(hi), (t * 6 + s) as u32));
            }
        }
        slots.sort_unstable();
        let mut edges: Vec<[u32; 2]> = Vec::new();
        let mut tet_edges = vec![[0u32; 6]; tets.len()];
        let mut last_key = None;
        for (key, slot) in slots {
            if last_key != Some(key) {
                if edges.len() >= u32::MAX as usize {
                    return Err(SimError::Mesh(MeshError::TooLarge));
                }
                edges.push([(key >> 32) as u32, key as u32]);
                last_key = Some(key);
            }
            tet_edges[(slot / 6) as usize][(slot % 6) as usize] = (edges.len() - 1) as u32;
        }
        let edge_rest: Vec<f32> =
            edges.iter().map(|[i, j]| (nodes[*i as usize] - nodes[*j as usize]).length()).collect();

        let n = nodes.len();
        let mut tissue = Self {
            material,
            config,
            tets: tets.to_vec(),
            neighbors: mesh.neighbors().to_vec(),
            rest_positions: nodes.to_vec(),
            rest_volume,
            total_rest_volume,
            edge_use: vec![0; edges.len()],
            edges,
            edge_rest,
            tet_edges,
            pos: nodes.to_vec(),
            vel: vec![Vec3::ZERO; n],
            removed: vec![false; tets.len()],
            fixed: vec![false; n],
            grabs: Vec::new(),
            next_grab_id: 0,
            step_index: 0,
            surface_version: 0,
            mass: vec![0.0; n],
            inv_mass: vec![0.0; n],
            node_active: vec![false; n],
            active_edges: Vec::new(),
            active_tets: Vec::new(),
            surface: Vec::new(),
            removed_volume: 0.0,
            removed_count: 0,
            disp: vec![Vec3::ZERO; n],
            backup_pos: nodes.to_vec(),
            backup_vel: vec![Vec3::ZERO; n],
            attach: Vec::new(),
        };
        tissue.rebuild_derived();
        Ok(tissue)
    }

    // ----- configuration -------------------------------------------------------------------

    /// Material in use.
    pub fn material(&self) -> &Material {
        &self.material
    }

    /// Solver configuration in use.
    pub fn config(&self) -> &SimConfig {
        &self.config
    }

    /// Replaces the solver configuration (step length, substeps, gravity, grab compliance,
    /// stretch limit) after validating it.
    pub fn set_config(&mut self, config: SimConfig) -> Result<(), SimError> {
        config.validate()?;
        self.config = config;
        Ok(())
    }

    /// Sets gravity (m/s^2).
    pub fn set_gravity(&mut self, gravity: Vec3) -> Result<(), SimError> {
        self.set_config(SimConfig { gravity, ..self.config })
    }

    /// Sets the number of substeps per step directly (see also [`TissueModel::set_quality`]).
    pub fn set_substeps(&mut self, substeps: u32) -> Result<(), SimError> {
        self.set_config(SimConfig { substeps, ..self.config })
    }

    // ----- fixed nodes ---------------------------------------------------------------------

    /// Fixes the given nodes: their inverse mass becomes zero and their velocity is cleared.
    /// Fixed nodes are dropped from any active grab.
    pub fn fix_nodes(&mut self, nodes: &[u32]) -> Result<(), SimError> {
        self.set_fixed(nodes, true)
    }

    /// Makes the given nodes dynamic again.
    pub fn release_fixed_nodes(&mut self, nodes: &[u32]) -> Result<(), SimError> {
        self.set_fixed(nodes, false)
    }

    fn set_fixed(&mut self, nodes: &[u32], fixed: bool) -> Result<(), SimError> {
        if let Some(&bad) = nodes.iter().find(|&&n| n as usize >= self.pos.len()) {
            return Err(SimError::NodeOutOfRange(bad));
        }
        for &n in nodes {
            self.fixed[n as usize] = fixed;
        }
        self.rebuild_derived();
        Ok(())
    }

    /// Moves a fixed node to `position` (kinematic boundary condition). The neighbouring
    /// tissue follows through the constraints in the next steps.
    pub fn set_fixed_position(&mut self, node: u32, position: Vec3) -> Result<(), SimError> {
        let i = node as usize;
        if i >= self.pos.len() {
            return Err(SimError::NodeOutOfRange(node));
        }
        if !self.fixed[i] {
            return Err(SimError::NodeNotFixed(node));
        }
        if !position.is_finite() {
            return Err(SimError::InvalidParameter("position must be finite"));
        }
        self.pos[i] = position;
        self.vel[i] = Vec3::ZERO;
        Ok(())
    }

    /// Clears every velocity (positions are kept).
    pub fn zero_velocities(&mut self) {
        self.vel.fill(Vec3::ZERO);
    }

    // ----- accessors -----------------------------------------------------------------------

    /// Whether `node` is fixed. Out-of-range indices return `false`.
    pub fn is_node_fixed(&self, node: u32) -> bool {
        self.fixed.get(node as usize).copied().unwrap_or(false)
    }

    /// Whether `node` still belongs to at least one live tetrahedron.
    pub fn is_node_active(&self, node: u32) -> bool {
        self.node_active.get(node as usize).copied().unwrap_or(false)
    }

    /// Lumped node masses in kilograms (zero for inactive nodes; fixed nodes keep their mass
    /// here even though the solver treats them as infinitely heavy).
    pub fn masses(&self) -> &[f32] {
        &self.mass
    }

    /// Inverse masses used by the solver (zero for fixed and inactive nodes).
    pub fn inverse_masses(&self) -> &[f32] {
        &self.inv_mass
    }

    /// Current node velocities in m/s.
    pub fn velocities(&self) -> &[Vec3] {
        &self.vel
    }

    /// Node positions of the rest configuration.
    pub fn rest_positions(&self) -> &[Vec3] {
        &self.rest_positions
    }

    /// Tetrahedra of the original mesh (including removed ones).
    pub fn tets(&self) -> &[[u32; 4]] {
        &self.tets
    }

    /// Whether tetrahedron `tet` has been removed. Out-of-range indices return `false`.
    pub fn is_tet_removed(&self, tet: usize) -> bool {
        self.removed.get(tet).copied().unwrap_or(false)
    }

    /// Rest volume of tetrahedron `tet` in cubic metres.
    pub fn tet_rest_volume(&self, tet: usize) -> Option<f64> {
        self.rest_volume.get(tet).copied()
    }

    /// Rest volume of the whole original mesh in cubic metres.
    pub fn total_rest_volume(&self) -> f64 {
        self.total_rest_volume
    }

    /// Sum of the current (deformed) volumes of the live tetrahedra, in cubic metres.
    pub fn live_volume(&self) -> f64 {
        self.active_tets
            .iter()
            .map(|c| {
                let p = c.nodes.map(|n| self.pos[n as usize].as_dvec3());
                signed_volume(p[0], p[1], p[2], p[3])
            })
            .sum()
    }

    /// Number of unique edges of the original mesh.
    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    /// Number of edges that still belong to a live tetrahedron (active distance constraints).
    pub fn live_edge_count(&self) -> usize {
        self.active_edges.len()
    }

    /// Removed-tetrahedron bitmap exactly as it enters [`TissueModel::state_hash`].
    pub fn removed_bitmap(&self) -> Vec<u8> {
        pack_bits(&self.removed)
    }

    /// Ids of the active grabs, in creation order.
    pub fn grab_ids(&self) -> Vec<GrabId> {
        self.grabs.iter().map(|g| g.id).collect()
    }

    /// Nodes currently held by a grab together with their attachment targets, or `None` for
    /// an unknown id.
    pub fn grab_targets(&self, id: GrabId) -> Option<Vec<(u32, Vec3)>> {
        let grab = self.grabs.iter().find(|g| g.id == id)?;
        Some(grab.nodes.iter().map(|n| (n.node, grab.target + n.offset)).collect())
    }

    // ----- internals -----------------------------------------------------------------------

    /// Recomputes everything that is a pure function of the removed set, the fixed set and
    /// the material: masses, node activity, active constraints, surface and removed volume.
    /// Always starts from scratch so that the result does not depend on the history.
    fn rebuild_derived(&mut self) {
        let n = self.pos.len();
        let mut mass = vec![0.0_f64; n];
        let quarter_density = f64::from(self.material.density) * 0.25;

        self.edge_use.fill(0);
        self.active_tets.clear();
        self.surface.clear();
        self.removed_volume = 0.0;
        self.removed_count = 0;
        for (t, tet) in self.tets.iter().enumerate() {
            let volume = self.rest_volume[t];
            if self.removed[t] {
                self.removed_volume += volume;
                self.removed_count += 1;
                continue;
            }
            for &node in tet {
                mass[node as usize] += quarter_density * volume;
            }
            for &e in &self.tet_edges[t] {
                self.edge_use[e as usize] += 1;
            }
            self.active_tets.push(VolumeConstraint {
                nodes: *tet,
                rest: volume as f32,
                compliance: self.material.volume_compliance * volume as f32,
            });
            for (f, idx) in TET_FACES.iter().enumerate() {
                let other = self.neighbors[t][f];
                if other == NO_TET || self.removed[other as usize] {
                    self.surface.push([tet[idx[0]], tet[idx[1]], tet[idx[2]]]);
                }
            }
        }

        self.active_edges.clear();
        for (e, [i, j]) in self.edges.iter().enumerate() {
            if self.edge_use[e] > 0 {
                let rest = self.edge_rest[e];
                self.active_edges.push(DistanceConstraint {
                    i: *i,
                    j: *j,
                    rest,
                    compliance: self.material.distance_compliance / rest,
                });
            }
        }

        for i in 0..n {
            let m = mass[i] as f32;
            let active = mass[i] > 0.0;
            self.mass[i] = m;
            self.node_active[i] = active;
            self.inv_mass[i] = if active && !self.fixed[i] && m > 0.0 { 1.0 / m } else { 0.0 };
            if self.inv_mass[i] == 0.0 {
                self.vel[i] = Vec3::ZERO;
            }
        }

        // Grabs only hold dynamic nodes.
        let inv_mass = &self.inv_mass;
        for grab in &mut self.grabs {
            grab.nodes.retain(|g| inv_mass[g.node as usize] > 0.0);
        }
    }

    /// Marks the listed live tetrahedra as removed and refreshes the derived data.
    fn apply_removal(&mut self, to_remove: &[u32]) -> RemovalReport {
        if to_remove.is_empty() {
            return RemovalReport::NONE;
        }
        let mut volume = 0.0_f64;
        for &t in to_remove {
            self.removed[t as usize] = true;
            volume += self.rest_volume[t as usize];
        }
        self.rebuild_derived();
        self.surface_version = self.surface_version.wrapping_add(1);
        RemovalReport { tets_removed: to_remove.len() as u32, rest_volume_removed: volume }
    }

    fn measure(&self) -> StepStats {
        let limit = self.config.stretch_limit;
        let mut max_distance_error = 0.0_f32;
        let mut max_stretch = 0.0_f32;
        let mut overstretched_edges = 0u32;
        for c in &self.active_edges {
            let ratio = (self.pos[c.i as usize] - self.pos[c.j as usize]).length() / c.rest;
            max_stretch = max_stretch.max(ratio);
            max_distance_error = max_distance_error.max((ratio - 1.0).abs());
            if ratio > limit {
                overstretched_edges += 1;
            }
        }
        let mut max_volume_error = 0.0_f32;
        for c in &self.active_tets {
            let p0 = self.pos[c.nodes[0] as usize];
            let e1 = self.pos[c.nodes[1] as usize] - p0;
            let e2 = self.pos[c.nodes[2] as usize] - p0;
            let e3 = self.pos[c.nodes[3] as usize] - p0;
            let volume = e1.cross(e2).dot(e3) * (1.0 / 6.0);
            max_volume_error = max_volume_error.max(((volume - c.rest) / c.rest).abs());
        }
        let mut kinetic = 0.0_f64;
        for ((v, &m), &w) in self.vel.iter().zip(&self.mass).zip(&self.inv_mass) {
            if w > 0.0 {
                kinetic += 0.5 * f64::from(m) * f64::from(v.length_squared());
            }
        }
        let mut max_grab_distance = 0.0_f32;
        for a in &self.attach {
            max_grab_distance = max_grab_distance.max((self.pos[a.node as usize] - a.target).length());
        }
        StepStats {
            step_index: self.step_index,
            substeps: self.config.substeps,
            max_distance_error,
            max_volume_error,
            max_stretch,
            kinetic_energy: kinetic as f32,
            max_grab_distance,
            overstretched_edges,
            overstretch: overstretched_edges > 0,
        }
    }

    fn state_is_finite(&self, stats: &StepStats) -> bool {
        stats.max_stretch.is_finite()
            && stats.max_distance_error.is_finite()
            && stats.max_volume_error.is_finite()
            && stats.kinetic_energy.is_finite()
            && stats.max_grab_distance.is_finite()
            && self.pos.iter().all(|p| p.is_finite())
            && self.vel.iter().all(|v| v.is_finite())
    }
}

impl TissueModel for XpbdTissue {
    fn node_count(&self) -> usize {
        self.pos.len()
    }

    fn tet_count(&self) -> usize {
        self.tets.len()
    }

    fn live_tet_count(&self) -> usize {
        self.active_tets.len()
    }

    fn positions(&self) -> &[Vec3] {
        &self.pos
    }

    fn step_index(&self) -> u64 {
        self.step_index
    }

    fn set_quality(&mut self, quality: Quality) {
        self.config.substeps = quality.substeps();
    }

    fn step(&mut self) -> Result<StepStats, SimError> {
        self.backup_pos.copy_from_slice(&self.pos);
        self.backup_vel.copy_from_slice(&self.vel);

        self.attach.clear();
        for grab in &self.grabs {
            for g in &grab.nodes {
                self.attach.push(AttachConstraint {
                    node: g.node,
                    target: grab.target + g.offset,
                    compliance: self.config.grab_compliance / g.weight,
                });
            }
        }

        let h = self.config.dt / self.config.substeps as f32;
        let params = SubstepParams {
            h,
            gravity: self.config.gravity,
            velocity_scale: (1.0 - self.material.damping * h).max(0.0),
        };
        let constraints = ConstraintSet {
            attach: &self.attach,
            distance: &self.active_edges,
            volume: &self.active_tets,
        };
        for _ in 0..self.config.substeps {
            let mut particles = Particles {
                pos: &mut self.pos,
                vel: &mut self.vel,
                disp: &mut self.disp,
                inv_mass: &self.inv_mass,
            };
            substep(&mut particles, &constraints, params);
        }

        let stats = self.measure();
        if !self.state_is_finite(&stats) {
            self.pos.copy_from_slice(&self.backup_pos);
            self.vel.copy_from_slice(&self.backup_vel);
            return Err(SimError::Diverged { step: self.step_index });
        }
        self.step_index += 1;
        Ok(stats)
    }

    fn grab_begin(&mut self, center: Vec3, radius: f32) -> Option<GrabId> {
        if !center.is_finite() || !radius.is_finite() || radius <= 0.0 {
            return None;
        }
        let next = self.next_grab_id.checked_add(1)?;
        let mut nodes = Vec::new();
        for (i, p) in self.pos.iter().enumerate() {
            if self.inv_mass[i] <= 0.0 {
                continue;
            }
            let offset = *p - center;
            let distance = offset.length();
            if distance < radius {
                nodes.push(GrabNode { node: i as u32, offset, weight: 1.0 - distance / radius });
            }
        }
        // A node exactly at the rim would get weight 0; `distance < radius` can still round
        // to it, so drop non-positive weights explicitly.
        nodes.retain(|g| g.weight > 0.0);
        if nodes.is_empty() {
            return None;
        }
        let id = GrabId(self.next_grab_id);
        self.next_grab_id = next;
        self.grabs.push(GrabState { id, target: center, nodes });
        Some(id)
    }

    fn grab_move(&mut self, id: GrabId, target: Vec3) -> Result<(), SimError> {
        if !target.is_finite() {
            return Err(SimError::InvalidParameter("grab target must be finite"));
        }
        let grab =
            self.grabs.iter_mut().find(|g| g.id == id).ok_or(SimError::UnknownGrab(id.0))?;
        grab.target = target;
        Ok(())
    }

    fn grab_end(&mut self, id: GrabId) -> bool {
        let before = self.grabs.len();
        self.grabs.retain(|g| g.id != id);
        self.grabs.len() != before
    }

    fn release_all_grabs(&mut self) -> usize {
        let count = self.grabs.len();
        self.grabs.clear();
        count
    }

    fn resect(&mut self, region: &Region) -> RemovalReport {
        if !region.is_valid() {
            return RemovalReport::NONE;
        }
        let mut to_remove = Vec::new();
        for (t, tet) in self.tets.iter().enumerate() {
            if self.removed[t] {
                continue;
            }
            let centroid = (self.pos[tet[0] as usize]
                + self.pos[tet[1] as usize]
                + self.pos[tet[2] as usize]
                + self.pos[tet[3] as usize])
                * 0.25;
            if region.contains(centroid) {
                to_remove.push(t as u32);
            }
        }
        self.apply_removal(&to_remove)
    }

    fn incise(&mut self, sweep: &BladeSweep) -> RemovalReport {
        if !sweep.is_valid() {
            return RemovalReport::NONE;
        }
        let tris = sweep.triangles().map(|t| t.map(|p| p.as_dvec3()));
        let corners = [sweep.a0, sweep.b0, sweep.a1, sweep.b1];
        let lo = corners.iter().fold(Vec3::INFINITY, |acc, p| acc.min(*p));
        let hi = corners.iter().fold(Vec3::NEG_INFINITY, |acc, p| acc.max(*p));

        let mut edge_cut = vec![false; self.edges.len()];
        let mut any = false;
        for (e, [i, j]) in self.edges.iter().enumerate() {
            if self.edge_use[e] == 0 {
                continue;
            }
            let p = self.pos[*i as usize];
            let q = self.pos[*j as usize];
            // Bounding-box rejection (inclusive, so it never discards a true crossing).
            if p.max(q).cmplt(lo).any() || p.min(q).cmpgt(hi).any() {
                continue;
            }
            let (pd, qd) = (p.as_dvec3(), q.as_dvec3());
            if tris.iter().any(|t| segment_hits_triangle(pd, qd, t[0], t[1], t[2])) {
                edge_cut[e] = true;
                any = true;
            }
        }
        if !any {
            return RemovalReport::NONE;
        }
        let mut to_remove = Vec::new();
        for (t, tet_edges) in self.tet_edges.iter().enumerate() {
            if !self.removed[t] && tet_edges.iter().any(|&e| edge_cut[e as usize]) {
                to_remove.push(t as u32);
            }
        }
        self.apply_removal(&to_remove)
    }

    fn surface_triangles(&self) -> &[[u32; 3]] {
        &self.surface
    }

    fn surface_version(&self) -> u32 {
        self.surface_version
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            positions: self.pos.clone(),
            velocities: self.vel.clone(),
            tet_count: self.tets.len() as u32,
            removed_bitmap: pack_bits(&self.removed),
            fixed_bitmap: pack_bits(&self.fixed),
            grabs: self.grabs.clone(),
            next_grab_id: self.next_grab_id,
            step_index: self.step_index,
        }
    }

    fn restore(&mut self, snapshot: &Snapshot) -> Result<(), SimError> {
        let n = self.pos.len();
        if snapshot.positions.len() != n || snapshot.velocities.len() != n {
            return Err(SimError::SnapshotMismatch("node count differs"));
        }
        if snapshot.tet_count as usize != self.tets.len() {
            return Err(SimError::SnapshotMismatch("tetrahedron count differs"));
        }
        let removed = unpack_bits(&snapshot.removed_bitmap, self.tets.len())
            .ok_or(SimError::SnapshotMismatch("removed bitmap is malformed"))?;
        let fixed = unpack_bits(&snapshot.fixed_bitmap, n)
            .ok_or(SimError::SnapshotMismatch("fixed bitmap is malformed"))?;
        if !snapshot.positions.iter().all(|p| p.is_finite())
            || !snapshot.velocities.iter().all(|v| v.is_finite())
        {
            return Err(SimError::SnapshotMismatch("non-finite position or velocity"));
        }
        for grab in &snapshot.grabs {
            let ok = grab.target.is_finite()
                && grab.id.0 < snapshot.next_grab_id
                && grab.nodes.iter().all(|g| {
                    (g.node as usize) < n
                        && g.offset.is_finite()
                        && g.weight.is_finite()
                        && g.weight > 0.0
                });
            if !ok {
                return Err(SimError::SnapshotMismatch("grab data is malformed"));
            }
        }

        let topology_changed = removed != self.removed;
        self.pos.copy_from_slice(&snapshot.positions);
        self.vel.copy_from_slice(&snapshot.velocities);
        self.removed = removed;
        self.fixed = fixed;
        self.grabs.clone_from(&snapshot.grabs);
        self.next_grab_id = snapshot.next_grab_id;
        self.step_index = snapshot.step_index;
        self.rebuild_derived();
        if topology_changed {
            self.surface_version = self.surface_version.wrapping_add(1);
        }
        Ok(())
    }

    fn removed_volume(&self) -> f64 {
        self.removed_volume
    }

    fn ray_thickness(&self, origin: Vec3, direction: Vec3) -> Vec<RayInterval> {
        if !origin.is_finite() || !direction.is_finite() {
            return Vec::new();
        }
        let d = direction.as_dvec3();
        let len = d.length();
        if len <= 0.0 || !len.is_finite() {
            return Vec::new();
        }
        let d = d / len;
        let o = origin.as_dvec3();
        let mut hits: Vec<(f64, f64)> = Vec::new();
        for c in &self.active_tets {
            let p: [DVec3; 4] = c.nodes.map(|n| self.pos[n as usize].as_dvec3());
            if let Some(interval) = ray_tet_interval(o, d, p) {
                hits.push(interval);
            }
        }
        hits.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (start, end) in hits {
            match merged.last_mut() {
                Some(last) if start <= last.1 + RAY_MERGE_TOLERANCE => {
                    if end > last.1 {
                        last.1 = end;
                    }
                }
                _ => merged.push((start, end)),
            }
        }
        merged
            .into_iter()
            .filter(|(start, end)| end - start > RAY_MERGE_TOLERANCE)
            .map(|(start, end)| RayInterval { t_enter: start as f32, t_exit: end as f32 })
            .collect()
    }

    fn nearest_node(&self, point: Vec3) -> Option<NearestNode> {
        if !point.is_finite() {
            return None;
        }
        let mut best: Option<(u32, f32)> = None;
        for (i, p) in self.pos.iter().enumerate() {
            if !self.node_active[i] {
                continue;
            }
            let d2 = (*p - point).length_squared();
            if best.is_none_or(|(_, b)| d2 < b) {
                best = Some((i as u32, d2));
            }
        }
        best.map(|(node, d2)| NearestNode { node, distance: d2.sqrt() })
    }

    fn distance_to_surface(&self, point: Vec3) -> Option<SurfaceProximity> {
        if !point.is_finite() {
            return None;
        }
        let p = point.as_dvec3();
        let mut best: Option<(u32, f64, DVec3)> = None;
        for (t, tri) in self.surface.iter().enumerate() {
            let [a, b, c] = tri.map(|n| self.pos[n as usize].as_dvec3());
            let q = closest_point_on_triangle(p, a, b, c);
            let d2 = (p - q).length_squared();
            if best.is_none_or(|(_, b2, _)| d2 < b2) {
                best = Some((t as u32, d2, q));
            }
        }
        best.map(|(triangle, d2, q)| SurfaceProximity {
            distance: d2.sqrt() as f32,
            point: q.as_vec3(),
            triangle,
        })
    }

    fn state_hash(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        let mut buffer = Vec::with_capacity(self.pos.len() * 12);
        for p in &self.pos {
            buffer.extend_from_slice(&p.x.to_le_bytes());
            buffer.extend_from_slice(&p.y.to_le_bytes());
            buffer.extend_from_slice(&p.z.to_le_bytes());
        }
        hasher.update(buffer);
        hasher.update(pack_bits(&self.removed));
        hasher.finalize().into()
    }
}
