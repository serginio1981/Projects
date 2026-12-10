//! The plug-in interface for tissue models and the value types that cross it.

use glam::Vec3;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::Quality;
use crate::error::SimError;
use crate::geom::pack_bits;
use crate::region::{BladeSweep, Region};

/// Handle of an active grab, returned by [`TissueModel::grab_begin`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct GrabId(pub u32);

/// Measurements taken at the end of a successful step.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StepStats {
    /// Index of the step that produced these statistics (0 for the first step).
    pub step_index: u64,
    /// Substeps used by the step.
    pub substeps: u32,
    /// Largest relative edge-length deviation `|L - L0| / L0` over the live edges. With a
    /// non-zero compliance this is a strain, not a solver residual.
    pub max_distance_error: f32,
    /// Largest relative volume deviation `|V - V0| / V0` over the live tetrahedra.
    pub max_volume_error: f32,
    /// Largest edge stretch ratio `L / L0` over the live edges (0 when there are none).
    pub max_stretch: f32,
    /// Kinetic energy of the dynamic nodes in joules.
    pub kinetic_energy: f32,
    /// Largest distance, in metres, between a grabbed node and its attachment target
    /// (0 when nothing is grabbed).
    pub max_grab_distance: f32,
    /// Number of live edges whose stretch ratio exceeds the configured stretch limit.
    pub overstretched_edges: u32,
    /// Over-stretch warning: `overstretched_edges > 0`. Tearing is not modelled.
    pub overstretch: bool,
}

/// Result of an element-removal operation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RemovalReport {
    /// Number of tetrahedra removed by this operation.
    pub tets_removed: u32,
    /// Sum of the rest volumes of the removed tetrahedra, in cubic metres.
    pub rest_volume_removed: f64,
}

impl RemovalReport {
    /// A report for an operation that removed nothing.
    pub const NONE: RemovalReport = RemovalReport {
        tets_removed: 0,
        rest_volume_removed: 0.0,
    };
}

/// One stretch of live tissue crossed by a ray: the ray is inside tissue for parameters in
/// `[t_enter, t_exit]`, measured in metres from the ray origin along the normalised direction.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RayInterval {
    /// Distance from the origin at which the ray enters tissue (0 if the origin is inside).
    pub t_enter: f32,
    /// Distance from the origin at which the ray leaves tissue.
    pub t_exit: f32,
}

impl RayInterval {
    /// Length of the interval in metres.
    pub fn length(&self) -> f32 {
        self.t_exit - self.t_enter
    }
}

/// Sum of the lengths of the intervals, in metres.
pub fn total_thickness(intervals: &[RayInterval]) -> f32 {
    intervals.iter().map(RayInterval::length).sum()
}

/// Result of [`TissueModel::nearest_node`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NearestNode {
    /// Index of the nearest active node.
    pub node: u32,
    /// Distance to it in metres.
    pub distance: f32,
}

/// Result of [`TissueModel::distance_to_surface`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SurfaceProximity {
    /// Unsigned distance from the query point to the surface, in metres.
    pub distance: f32,
    /// Closest point on the surface.
    pub point: Vec3,
    /// Index into [`TissueModel::surface_triangles`] of the triangle holding that point.
    pub triangle: u32,
}

/// State hash of the session-log contract for an arbitrary particle set.
///
/// SHA-256 over the positions (`x`, `y`, `z` of each particle as little-endian `f32`, in
/// particle order) followed by the removed-tetrahedron bitmap: `ceil(removed.len() / 8)` bytes,
/// tetrahedron `i` in bit `i % 8` (least significant bit first) of byte `i / 8`, `1` = removed,
/// unused bits zero.
///
/// The hash covers raw bit patterns: `-0.0` and `0.0` hash differently. Every
/// [`TissueModel::state_hash`] must return this function applied to its positions and removal
/// flags, so that a replay can be checked whatever the model.
pub fn state_hash_of(positions: &[Vec3], removed: &[bool]) -> [u8; 32] {
    let mut bytes = Vec::with_capacity(positions.len() * 12);
    for p in positions {
        bytes.extend_from_slice(&p.x.to_le_bytes());
        bytes.extend_from_slice(&p.y.to_le_bytes());
        bytes.extend_from_slice(&p.z.to_le_bytes());
    }
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    hasher.update(pack_bits(removed));
    hasher.finalize().into()
}

/// One node held by a grab.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GrabNode {
    /// Index of the held node.
    pub node: u32,
    /// Node position minus grab centre at the moment of grabbing (metres).
    pub offset: Vec3,
    /// Weight in `(0, 1]`, falling linearly with the distance to the grab centre.
    pub weight: f32,
}

/// State of an active grab, as stored in a [`Snapshot`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GrabState {
    /// Handle of the grab.
    pub id: GrabId,
    /// Current target of the grab centre (metres).
    pub target: Vec3,
    /// Nodes held by the grab.
    pub nodes: Vec<GrabNode>,
}

/// Complete dynamic state of a model, for undo.
///
/// A snapshot holds the positions, velocities, removed-tetrahedron bitmap, fixed-node bitmap,
/// active grabs, grab-id counter and step counter, together with the fingerprint of the mesh
/// they belong to. Configuration (material, quality, gravity) and the surface version are not
/// part of it. Restoring a snapshot and replaying the same inputs reproduces the original
/// trajectory bit for bit.
///
/// The fields are public so that a tissue model defined outside this crate can produce and
/// consume snapshots. A snapshot is therefore untrusted input: [`TissueModel::restore`] must
/// validate every field (sizes, bitmaps, finiteness, node indices, fingerprint) and reject the
/// snapshot as a whole without modifying the model. Bitmaps use the packing of
/// [`crate::pack_bits`].
///
/// A model with internal state beyond these fields (for instance a history-dependent
/// material) cannot be captured by this type; that is a declared limit of the interface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Fingerprint of the mesh the state belongs to ([`crate::TetMesh::fingerprint`]).
    pub mesh_fingerprint: [u8; 32],
    /// Node positions in metres, indexed by node.
    pub positions: Vec<Vec3>,
    /// Node velocities in m/s, indexed by node.
    pub velocities: Vec<Vec3>,
    /// Number of tetrahedra of the mesh (including removed ones).
    pub tet_count: u32,
    /// Removed-tetrahedron bitmap (bit `i % 8` of byte `i / 8`, least significant bit first).
    pub removed_bitmap: Vec<u8>,
    /// Fixed-node bitmap, with the same packing.
    pub fixed_bitmap: Vec<u8>,
    /// Active grabs, in creation order.
    pub grabs: Vec<GrabState>,
    /// Id that the next grab will receive.
    pub next_grab_id: u32,
    /// Number of steps completed when the snapshot was taken.
    pub step_index: u64,
}

impl Snapshot {
    /// Node positions stored in the snapshot.
    pub fn positions(&self) -> &[Vec3] {
        &self.positions
    }

    /// Node velocities stored in the snapshot.
    pub fn velocities(&self) -> &[Vec3] {
        &self.velocities
    }

    /// Removed-tetrahedron bitmap (bit `i % 8` of byte `i / 8`, least significant bit first).
    pub fn removed_bitmap(&self) -> &[u8] {
        &self.removed_bitmap
    }

    /// Value of the step counter when the snapshot was taken.
    pub fn step_index(&self) -> u64 {
        self.step_index
    }
}

/// Interface of a pluggable soft-tissue model.
///
/// The edge runtime drives the tissue only through this trait, so that the XPBD
/// implementation of this crate can be replaced by another model. The trait is object safe,
/// and every type that crosses it can be built outside this crate (the integration test
/// `tests/plugin.rs` implements the trait for a second, non-XPBD model and drives both through
/// the same code). Building a model (mesh, material, fixed nodes) is not part of the trait:
/// each implementation has its own constructor.
///
/// Conventions shared by all implementations:
/// - SI units (metres, kilograms, seconds); positions are `f32`;
/// - node and tetrahedron indices are stable for the whole life of the model: removing
///   elements never renumbers anything;
/// - for the same sequence of calls with the same arguments, on the same binary and
///   architecture, the sequence of [`TissueModel::state_hash`] values is identical.
pub trait TissueModel {
    /// Number of nodes (constant; includes nodes that have become inactive).
    fn node_count(&self) -> usize;

    /// Number of tetrahedra of the original mesh (constant; includes removed ones).
    fn tet_count(&self) -> usize;

    /// Number of tetrahedra that have not been removed.
    fn live_tet_count(&self) -> usize;

    /// Number of tetrahedra removed so far.
    fn removed_tet_count(&self) -> usize {
        self.tet_count() - self.live_tet_count()
    }

    /// Current node positions in metres, indexed by node.
    fn positions(&self) -> &[Vec3];

    /// Number of steps completed so far.
    fn step_index(&self) -> u64;

    /// Selects the quality level (number of substeps of the following steps).
    fn set_quality(&mut self, quality: Quality);

    /// Advances the model by one fixed step.
    ///
    /// On [`SimError::Diverged`] the state from before the step has been restored and the
    /// step counter has not advanced.
    fn step(&mut self) -> Result<StepStats, SimError>;

    /// Grabs the dynamic nodes within `radius` metres of `center` (current configuration).
    /// Returns `None` when there is none, or when the arguments are not finite and positive.
    fn grab_begin(&mut self, center: Vec3, radius: f32) -> Option<GrabId>;

    /// Moves the centre of a grab to `target`; grabbed nodes are pulled towards
    /// `target + (their offset from the centre when grabbed)`.
    fn grab_move(&mut self, id: GrabId, target: Vec3) -> Result<(), SimError>;

    /// Ends a grab. Returns `false` when the id was not active.
    fn grab_end(&mut self, id: GrabId) -> bool;

    /// Ends every grab and returns how many were active.
    fn release_all_grabs(&mut self) -> usize;

    /// Number of active grabs.
    fn grab_count(&self) -> usize;

    /// Removes the live tetrahedra whose centroid, in the current configuration, is inside
    /// `region`.
    fn resect(&mut self, region: &Region) -> RemovalReport;

    /// Removes the live tetrahedra that have an edge, in the current configuration, crossing
    /// the quadrilateral swept by the blade.
    fn incise(&mut self, sweep: &BladeSweep) -> RemovalReport;

    /// Boundary triangles of the live tetrahedra as node-index triples, counter-clockwise
    /// when seen from outside, in a deterministic order.
    fn surface_triangles(&self) -> &[[u32; 3]];

    /// Counter that increases every time the set of live tetrahedra (and so the surface)
    /// changes. It never decreases, not even on [`TissueModel::restore`].
    fn surface_version(&self) -> u32;

    /// Captures the dynamic state.
    fn snapshot(&self) -> Snapshot;

    /// Restores a state captured by [`TissueModel::snapshot`] on a model with the same mesh.
    ///
    /// A snapshot of another mesh (different [`Snapshot::mesh_fingerprint`]) or with
    /// inconsistent contents is rejected with [`SimError::SnapshotMismatch`] and the model is
    /// left untouched.
    fn restore(&mut self, snapshot: &Snapshot) -> Result<(), SimError>;

    /// Accumulated rest volume of all removed tetrahedra, in cubic metres.
    fn removed_volume(&self) -> f64;

    /// Intervals in which the ray from `origin` along `direction` is inside live tissue, in
    /// the current configuration, sorted by distance. Empty when the ray misses the tissue
    /// or the arguments are not usable.
    fn ray_thickness(&self, origin: Vec3, direction: Vec3) -> Vec<RayInterval>;

    /// Active node closest to `point` (lowest index wins ties), or `None` when no node is
    /// active or `point` is not finite.
    fn nearest_node(&self, point: Vec3) -> Option<NearestNode>;

    /// Unsigned distance from `point` to the current surface, or `None` when there is no
    /// surface or `point` is not finite.
    fn distance_to_surface(&self, point: Vec3) -> Option<SurfaceProximity>;

    /// SHA-256 of the state as defined by [`state_hash_of`]: node positions (`x`, `y`, `z` as
    /// little-endian `f32`, in node order) followed by the removed-tetrahedron bitmap
    /// (tetrahedron `i` is bit `i % 8`, least significant bit first, of byte `i / 8`;
    /// `ceil(tet_count / 8)` bytes).
    fn state_hash(&self) -> [u8; 32];
}
