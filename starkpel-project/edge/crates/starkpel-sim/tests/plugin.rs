//! The tissue model is replaceable: a second model, defined here with nothing but the public
//! API of the crate, goes through the same interface checks as the XPBD model.
//!
//! The second model is deliberately not XPBD and not physical: every live node relaxes
//! towards its rest position and grabbed nodes towards their targets. It exists to prove that
//! `TissueModel` can be implemented outside the crate (snapshots, state hash, bitmaps and mesh
//! fingerprint included) and that the code driving a model does not depend on which one it is.

mod common;

use common::{canonical_sorted, edge_report, reference_surface};
use glam::Vec3;
use starkpel_sim::{
    pack_bits, state_hash_of, unpack_bits, BladeSweep, GrabId, GrabNode, GrabState, Material,
    NearestNode, Quality, RayInterval, Region, RemovalReport, SimConfig, SimError, Snapshot,
    StepStats, SurfaceProximity, TetMesh, TissueModel, XpbdTissue, NO_TET,
};

/// Outward faces of a positively oriented tetrahedron; face `k` is opposite local node `k`,
/// as documented by `TetMesh::neighbors`.
const FACES: [[usize; 3]; 4] = [[1, 2, 3], [0, 3, 2], [0, 1, 3], [0, 2, 1]];

/// A shape-memory toy model. It answers the spatial queries it has no use for with "nothing"
/// (`ray_thickness`, `distance_to_surface`) and does not cut (`incise`); the driver below only
/// relies on what the interface promises for every model.
struct RelaxTissue {
    fingerprint: [u8; 32],
    rest: Vec<Vec3>,
    tets: Vec<[u32; 4]>,
    neighbors: Vec<[u32; 4]>,
    rest_volume: Vec<f64>,
    pos: Vec<Vec3>,
    removed: Vec<bool>,
    active: Vec<bool>,
    surface: Vec<[u32; 3]>,
    surface_version: u32,
    grabs: Vec<GrabState>,
    next_grab_id: u32,
    step_index: u64,
    substeps: u32,
}

impl RelaxTissue {
    fn new(mesh: &TetMesh) -> Self {
        let mut model = Self {
            fingerprint: mesh.fingerprint(),
            rest: mesh.nodes().to_vec(),
            tets: mesh.tets().to_vec(),
            neighbors: mesh.neighbors().to_vec(),
            rest_volume: (0..mesh.tets().len())
                .map(|t| mesh.tet_volume(t).unwrap_or(0.0))
                .collect(),
            pos: mesh.nodes().to_vec(),
            removed: vec![false; mesh.tets().len()],
            active: Vec::new(),
            surface: Vec::new(),
            surface_version: 0,
            grabs: Vec::new(),
            next_grab_id: 0,
            step_index: 0,
            substeps: Quality::Medium.substeps(),
        };
        model.rebuild();
        model
    }

    fn rebuild(&mut self) {
        self.active = vec![false; self.rest.len()];
        self.surface.clear();
        for (t, tet) in self.tets.iter().enumerate() {
            if self.removed[t] {
                continue;
            }
            for &node in tet {
                self.active[node as usize] = true;
            }
            for (f, face) in FACES.iter().enumerate() {
                let other = self.neighbors[t][f];
                if other == NO_TET || self.removed[other as usize] {
                    self.surface.push(face.map(|k| tet[k]));
                }
            }
        }
        let active = &self.active;
        for grab in &mut self.grabs {
            grab.nodes.retain(|g| active[g.node as usize]);
        }
    }
}

impl TissueModel for RelaxTissue {
    fn node_count(&self) -> usize {
        self.rest.len()
    }

    fn tet_count(&self) -> usize {
        self.tets.len()
    }

    fn live_tet_count(&self) -> usize {
        self.removed.iter().filter(|r| !**r).count()
    }

    fn positions(&self) -> &[Vec3] {
        &self.pos
    }

    fn step_index(&self) -> u64 {
        self.step_index
    }

    fn set_quality(&mut self, quality: Quality) {
        self.substeps = quality.substeps();
    }

    fn step(&mut self) -> Result<StepStats, SimError> {
        let rate = 1.0 - 0.5_f32.powi(self.substeps as i32 / 4);
        for i in 0..self.pos.len() {
            if self.active[i] {
                let p = self.pos[i];
                self.pos[i] = p + (self.rest[i] - p) * rate;
            }
        }
        let mut max_grab_distance = 0.0_f32;
        for grab in &self.grabs {
            for g in &grab.nodes {
                let target = grab.target + g.offset;
                let p = self.pos[g.node as usize];
                let moved = p + (target - p) * g.weight;
                self.pos[g.node as usize] = moved;
                max_grab_distance = max_grab_distance.max((target - moved).length());
            }
        }
        let stats = StepStats {
            step_index: self.step_index,
            substeps: self.substeps,
            max_distance_error: 0.0,
            max_volume_error: 0.0,
            max_stretch: 0.0,
            kinetic_energy: 0.0,
            max_grab_distance,
            overstretched_edges: 0,
            overstretch: false,
        };
        self.step_index += 1;
        Ok(stats)
    }

    fn grab_begin(&mut self, center: Vec3, radius: f32) -> Option<GrabId> {
        if !center.is_finite() || !radius.is_finite() || radius <= 0.0 {
            return None;
        }
        let nodes: Vec<GrabNode> = self
            .pos
            .iter()
            .enumerate()
            .filter(|(i, _)| self.active[*i])
            .map(|(i, p)| GrabNode {
                node: i as u32,
                offset: *p - center,
                weight: 1.0 - (*p - center).length() / radius,
            })
            .filter(|g| g.weight > 0.0)
            .collect();
        if nodes.is_empty() {
            return None;
        }
        let id = GrabId(self.next_grab_id);
        self.next_grab_id = self.next_grab_id.checked_add(1)?;
        self.grabs.push(GrabState {
            id,
            target: center,
            nodes,
        });
        Some(id)
    }

    fn grab_move(&mut self, id: GrabId, target: Vec3) -> Result<(), SimError> {
        if !target.is_finite() {
            return Err(SimError::InvalidParameter("grab target must be finite"));
        }
        let grab = self
            .grabs
            .iter_mut()
            .find(|g| g.id == id)
            .ok_or(SimError::UnknownGrab(id.0))?;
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

    fn grab_count(&self) -> usize {
        self.grabs.len()
    }

    fn resect(&mut self, region: &Region) -> RemovalReport {
        if !region.is_valid() {
            return RemovalReport::NONE;
        }
        let mut report = RemovalReport::NONE;
        for (t, tet) in self.tets.iter().enumerate() {
            let centroid = tet.iter().map(|n| self.pos[*n as usize]).sum::<Vec3>() * 0.25;
            if !self.removed[t] && region.contains(centroid) {
                self.removed[t] = true;
                report.tets_removed += 1;
                report.rest_volume_removed += self.rest_volume[t];
            }
        }
        if report.tets_removed > 0 {
            self.rebuild();
            self.surface_version += 1;
        }
        report
    }

    fn incise(&mut self, _sweep: &BladeSweep) -> RemovalReport {
        RemovalReport::NONE
    }

    fn surface_triangles(&self) -> &[[u32; 3]] {
        &self.surface
    }

    fn surface_version(&self) -> u32 {
        self.surface_version
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            mesh_fingerprint: self.fingerprint,
            positions: self.pos.clone(),
            velocities: vec![Vec3::ZERO; self.pos.len()],
            tet_count: self.tets.len() as u32,
            removed_bitmap: pack_bits(&self.removed),
            fixed_bitmap: pack_bits(&vec![false; self.pos.len()]),
            grabs: self.grabs.clone(),
            next_grab_id: self.next_grab_id,
            step_index: self.step_index,
        }
    }

    fn restore(&mut self, snapshot: &Snapshot) -> Result<(), SimError> {
        let n = self.pos.len();
        if snapshot.positions.len() != n
            || snapshot.velocities.len() != n
            || snapshot.tet_count as usize != self.tets.len()
        {
            return Err(SimError::SnapshotMismatch("counts differ"));
        }
        if snapshot.mesh_fingerprint != self.fingerprint {
            return Err(SimError::SnapshotMismatch("mesh fingerprint differs"));
        }
        let removed = unpack_bits(&snapshot.removed_bitmap, self.tets.len())
            .ok_or(SimError::SnapshotMismatch("removed bitmap is malformed"))?;
        unpack_bits(&snapshot.fixed_bitmap, n)
            .filter(|fixed| fixed.iter().all(|f| !*f))
            .ok_or(SimError::SnapshotMismatch("this model has no fixed nodes"))?;
        let finite = snapshot.positions.iter().all(|p| p.is_finite())
            && snapshot.velocities.iter().all(|v| *v == Vec3::ZERO);
        let grabs_ok = snapshot.grabs.iter().all(|grab| {
            grab.target.is_finite()
                && grab.id.0 < snapshot.next_grab_id
                && grab.nodes.iter().all(|g| {
                    (g.node as usize) < n
                        && g.offset.is_finite()
                        && g.weight > 0.0
                        && g.weight <= 1.0
                })
        });
        if !finite || !grabs_ok {
            return Err(SimError::SnapshotMismatch("contents are malformed"));
        }
        let topology_changed = removed != self.removed;
        self.pos.clone_from(&snapshot.positions);
        self.removed = removed;
        self.grabs.clone_from(&snapshot.grabs);
        self.next_grab_id = snapshot.next_grab_id;
        self.step_index = snapshot.step_index;
        self.rebuild();
        if topology_changed {
            self.surface_version += 1;
        }
        Ok(())
    }

    fn removed_volume(&self) -> f64 {
        (0..self.tets.len())
            .filter(|t| self.removed[*t])
            .map(|t| self.rest_volume[t])
            .sum()
    }

    fn ray_thickness(&self, _origin: Vec3, _direction: Vec3) -> Vec<RayInterval> {
        Vec::new()
    }

    fn nearest_node(&self, point: Vec3) -> Option<NearestNode> {
        if !point.is_finite() {
            return None;
        }
        let mut best: Option<NearestNode> = None;
        for (i, p) in self.pos.iter().enumerate() {
            let distance = (*p - point).length();
            if self.active[i] && best.is_none_or(|b| distance < b.distance) {
                best = Some(NearestNode {
                    node: i as u32,
                    distance,
                });
            }
        }
        best
    }

    fn distance_to_surface(&self, _point: Vec3) -> Option<SurfaceProximity> {
        None
    }

    fn state_hash(&self) -> [u8; 32] {
        state_hash_of(&self.pos, &self.removed)
    }
}

/// Drives a model through the interface only and checks what the interface promises for every
/// implementation. Returns the state hash after every step.
fn drive(model: &mut dyn TissueModel, mesh: &TetMesh) -> Vec<[u8; 32]> {
    let removed_flags = |model: &dyn TissueModel| -> Vec<bool> {
        unpack_bits(model.snapshot().removed_bitmap(), model.tet_count())
            .expect("a model produces a well-formed bitmap")
    };
    let check = |model: &dyn TissueModel, context: &str| {
        let removed = removed_flags(model);
        // The state hash is the contract hash of the positions and the removed set.
        assert_eq!(
            model.state_hash(),
            state_hash_of(model.positions(), &removed),
            "{context}: state hash"
        );
        assert_eq!(
            model.removed_tet_count(),
            removed.iter().filter(|r| **r).count(),
            "{context}: removed count"
        );
        assert_eq!(
            model.live_tet_count() + model.removed_tet_count(),
            model.tet_count(),
            "{context}: counts"
        );
        // The surface is the boundary of the live tetrahedra: closed and oriented.
        assert_eq!(
            canonical_sorted(model.surface_triangles()),
            reference_surface(mesh.nodes(), mesh.tets(), |t| removed[t]),
            "{context}: surface"
        );
        assert_eq!(edge_report(model.surface_triangles()).unbalanced, 0);
        let removed_volume: f64 = (0..mesh.tets().len())
            .filter(|t| removed[*t])
            .map(|t| mesh.tet_volume(t).unwrap())
            .sum();
        assert!(
            (model.removed_volume() - removed_volume).abs() <= 1e-12 * mesh.total_volume(),
            "{context}: removed volume"
        );
    };

    assert_eq!(model.node_count(), mesh.nodes().len());
    assert_eq!(model.tet_count(), mesh.tets().len());
    assert_eq!(model.positions(), mesh.nodes());
    assert_eq!((model.step_index(), model.surface_version()), (0, 0));
    check(model, "new model");

    let mut hashes = Vec::new();
    let mut advance = |model: &mut dyn TissueModel, steps: u64| {
        for _ in 0..steps {
            let index = model.step_index();
            let stats = model.step().expect("step");
            assert_eq!(stats.step_index, index);
            assert_eq!(model.step_index(), index + 1);
            hashes.push(model.state_hash());
        }
    };

    // Grab a corner, pull it, let the model follow.
    let corner = Vec3::splat(0.04);
    let grab = model
        .grab_begin(corner, 0.012)
        .expect("a node at the corner");
    assert_eq!(model.grab_count(), 1);
    assert!(model.grab_begin(Vec3::splat(10.0), 0.01).is_none());
    assert!(model.grab_begin(corner, f32::NAN).is_none());
    assert_eq!(
        model.grab_move(GrabId(grab.0 + 7), corner),
        Err(SimError::UnknownGrab(grab.0 + 7))
    );
    assert!(model
        .grab_move(grab, Vec3::new(f32::INFINITY, 0.0, 0.0))
        .is_err());
    model.grab_move(grab, corner + Vec3::splat(0.004)).unwrap();
    let rest_hash = model.state_hash();
    advance(model, 12);
    assert_ne!(
        model.state_hash(),
        rest_hash,
        "the grab must move the tissue"
    );
    let corner_node = model.nearest_node(corner + Vec3::splat(0.004)).unwrap();
    assert!(
        corner_node.distance < 0.004,
        "the corner node must have approached the target, it is {} m away",
        corner_node.distance
    );
    check(model, "after the grab");

    // Checkpoint, resect, undo.
    model.set_quality(Quality::High);
    let checkpoint = model.snapshot();
    assert_eq!(checkpoint.step_index(), 12);
    assert_eq!(checkpoint.mesh_fingerprint, mesh.fingerprint());
    let hash = model.state_hash();
    let surface = model.surface_triangles().to_vec();
    let report = model.resect(&Region::sphere(Vec3::new(0.01, 0.02, 0.02), 0.0105));
    assert!(report.tets_removed >= 12, "{report:?}");
    assert_eq!(model.removed_tet_count(), report.tets_removed as usize);
    assert_eq!(model.removed_volume(), report.rest_volume_removed);
    assert_eq!(model.surface_version(), 1);
    assert_ne!(
        model.state_hash(),
        hash,
        "the removed set is part of the hash"
    );
    assert_eq!(
        model.resect(&Region::sphere(Vec3::splat(f32::NAN), 1.0)),
        RemovalReport::NONE
    );
    assert_eq!(model.surface_version(), 1);
    check(model, "after the resection");
    advance(model, 6);
    check(model, "six steps after the resection");

    model.restore(&checkpoint).unwrap();
    assert_eq!(model.state_hash(), hash);
    assert_eq!(model.surface_triangles(), surface);
    assert_eq!((model.step_index(), model.removed_tet_count()), (12, 0));
    assert_eq!(
        model.surface_version(),
        2,
        "a restore that changes topology counts"
    );
    assert_eq!(model.grab_count(), 1);
    check(model, "after the undo");

    // A snapshot of another mesh, or a corrupt one, is refused and changes nothing.
    let mut foreign = checkpoint.clone();
    foreign.mesh_fingerprint[0] ^= 1;
    let mut truncated = checkpoint.clone();
    truncated.positions.pop();
    let mut bad_bitmap = checkpoint.clone();
    bad_bitmap.removed_bitmap.push(0);
    let mut not_finite = checkpoint.clone();
    not_finite.positions[0].x = f32::NAN;
    for snapshot in [&foreign, &truncated, &bad_bitmap, &not_finite] {
        assert!(matches!(
            model.restore(snapshot),
            Err(SimError::SnapshotMismatch(_))
        ));
        assert_eq!(model.state_hash(), hash);
    }

    // Release and continue.
    assert!(model.grab_end(grab));
    assert!(!model.grab_end(grab));
    assert_eq!(model.release_all_grabs(), 0);
    advance(model, 12);
    check(model, "at the end");
    assert_eq!(model.step_index(), 24);
    hashes
}

fn test_mesh() -> TetMesh {
    TetMesh::block([4, 4, 4], Vec3::splat(0.04), Vec3::ZERO).unwrap()
}

#[test]
fn a_model_defined_outside_the_crate_passes_the_interface_checks() {
    let mesh = test_mesh();
    let first = drive(&mut RelaxTissue::new(&mesh), &mesh);
    let second = drive(&mut RelaxTissue::new(&mesh), &mesh);
    assert_eq!(first.len(), 30);
    assert_eq!(first, second, "the toy model must be reproducible too");
}

#[test]
fn the_xpbd_model_passes_the_same_interface_checks() {
    let mesh = test_mesh();
    let new_model = || XpbdTissue::new(&mesh, Material::default(), SimConfig::default()).unwrap();
    let first = drive(&mut new_model(), &mesh);
    let second = drive(&mut new_model(), &mesh);
    assert_eq!(first, second);
}

/// The two models are interchangeable behind the interface, and they are really different
/// models: same calls, different trajectories. Their snapshots share one type, so a snapshot
/// of one is a valid starting state for the other on the same mesh, and is refused on another
/// mesh.
#[test]
fn models_are_interchangeable_behind_the_interface() {
    let mesh = test_mesh();
    let mut models: Vec<Box<dyn TissueModel>> = vec![
        Box::new(XpbdTissue::new(&mesh, Material::default(), SimConfig::default()).unwrap()),
        Box::new(RelaxTissue::new(&mesh)),
    ];
    let mut trajectories = Vec::new();
    for model in &mut models {
        trajectories.push(drive(model.as_mut(), &mesh));
    }
    assert_ne!(trajectories[0], trajectories[1]);

    // Hand the state of the toy model over to XPBD.
    let handover = models[1].snapshot();
    models[0].restore(&handover).unwrap();
    assert_eq!(models[0].state_hash(), models[1].state_hash());
    assert_eq!(models[0].step_index(), models[1].step_index());
    models[0].step().unwrap();

    let other_mesh = TetMesh::block([4, 4, 4], Vec3::splat(0.05), Vec3::ZERO).unwrap();
    let mut elsewhere = RelaxTissue::new(&other_mesh);
    assert_eq!(
        elsewhere.restore(&handover),
        Err(SimError::SnapshotMismatch("mesh fingerprint differs"))
    );
    assert_eq!(elsewhere.positions(), other_mesh.nodes());
}
