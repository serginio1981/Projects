//! The loaded case: immutable data built by [`crate::load_bundle`] after every check passed.

use glam::{DVec3, Vec3};
use starkpel_core::common::{CaseRef, Transform};
use starkpel_core::crypto::Sha256Hex;
use starkpel_core::ids::{KeyId, Slug};
use starkpel_core::manifest::{CaseManifest, ProcedureTemplate};
use starkpel_core::ws::CaseSummary;
use thiserror::Error;

use crate::landmarks::LandmarkSet;
use crate::playback::{interpolate_phase, PlaybackError};

/// A rule of the content of the blobs (`specs/case-bundle.md`, section 7, group B) that does
/// not hold. Indices count elements of the flat array or items (triangles, tetrahedra).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ContentError {
    /// The number of values does not match the declared counts.
    #[error("the arrays do not have the declared shape")]
    ShapeMismatch,
    /// A value is NaN or infinite.
    #[error("non-finite value at element {element}")]
    NonFinite {
        /// Index in the flat array of `f32` values.
        element: u64,
    },
    /// An index is not below the number of vertices or nodes.
    #[error("index {value} at element {element} is not below {limit}")]
    IndexOutOfRange {
        /// Index in the flat array of `u32` values.
        element: u64,
        /// The index found.
        value: u32,
        /// Number of vertices or nodes.
        limit: u64,
    },
    /// A list that must be strictly increasing is not.
    #[error("element {element} is not greater than the previous one")]
    NotIncreasing {
        /// First offending element.
        element: u64,
    },
    /// A triangle or tetrahedron uses the same vertex or node twice.
    #[error("item {item} repeats a vertex or node")]
    RepeatedIndex {
        /// Index of the triangle or tetrahedron.
        item: u64,
    },
    /// A tetrahedron is not positively oriented: `dot(cross(b - a, c - a), d - a) <= 0`.
    #[error("tetrahedron {item} is not positively oriented")]
    NotPositive {
        /// Index of the tetrahedron.
        item: u64,
    },
}

fn check_finite(values: &[Vec3]) -> Result<(), ContentError> {
    for (i, v) in values.iter().enumerate() {
        for (k, c) in v.to_array().iter().enumerate() {
            if !c.is_finite() {
                return Err(ContentError::NonFinite {
                    element: (i * 3 + k) as u64,
                });
            }
        }
    }
    Ok(())
}

fn check_items<const N: usize>(items: &[[u32; N]], limit: usize) -> Result<(), ContentError> {
    for (i, item) in items.iter().enumerate() {
        for (k, &value) in item.iter().enumerate() {
            if value as usize >= limit {
                return Err(ContentError::IndexOutOfRange {
                    element: (i * N + k) as u64,
                    value,
                    limit: limit as u64,
                });
            }
        }
        for a in 0..N {
            for b in (a + 1)..N {
                if item[a] == item[b] {
                    return Err(ContentError::RepeatedIndex { item: i as u64 });
                }
            }
        }
    }
    Ok(())
}

/// Six times the signed volume of the tetrahedron `(a, b, c, d)`, in binary64 from the binary32
/// positions: `dot(cross(b - a, c - a), d - a)`.
#[must_use]
pub fn tet_signed_volume6(a: Vec3, b: Vec3, c: Vec3, d: Vec3) -> f64 {
    let (a, b, c, d) = (a.as_dvec3(), b.as_dvec3(), c.as_dvec3(), d.as_dvec3());
    (b - a).cross(c - a).dot(d - a)
}

/// One anatomical surface with its positions in every recorded phase.
///
/// Positions are stored phase by phase (`[phase][vertex]`), in metres, in the case frame.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceData {
    id: Slug,
    phase_count: usize,
    vertex_count: usize,
    positions: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
}

impl SurfaceData {
    /// Builds a surface and checks its content: `positions` holds `phase_count *
    /// vertex_count` finite points, every triangle index is below `vertex_count` and no
    /// triangle repeats a vertex. `phase_count` must be at least 1.
    pub fn new(
        id: Slug,
        phase_count: usize,
        vertex_count: usize,
        positions: Vec<Vec3>,
        triangles: Vec<[u32; 3]>,
    ) -> Result<Self, ContentError> {
        if phase_count == 0 || phase_count.checked_mul(vertex_count) != Some(positions.len()) {
            return Err(ContentError::ShapeMismatch);
        }
        check_finite(&positions)?;
        check_items(&triangles, vertex_count)?;
        Ok(Self {
            id,
            phase_count,
            vertex_count,
            positions,
            triangles,
        })
    }

    /// Identifier of the surface in the manifest.
    #[must_use]
    pub fn id(&self) -> &Slug {
        &self.id
    }

    /// Number of recorded phases.
    #[must_use]
    pub fn phase_count(&self) -> usize {
        self.phase_count
    }

    /// Number of vertices (the same in every phase).
    #[must_use]
    pub fn vertex_count(&self) -> usize {
        self.vertex_count
    }

    /// Triangles, counter-clockwise seen from outside.
    #[must_use]
    pub fn triangles(&self) -> &[[u32; 3]] {
        &self.triangles
    }

    /// Positions of every phase, phase by phase.
    #[must_use]
    pub fn positions(&self) -> &[Vec3] {
        &self.positions
    }

    /// Positions of one recorded phase.
    #[must_use]
    pub fn phase_positions(&self, phase_index: usize) -> Option<&[Vec3]> {
        if phase_index >= self.phase_count {
            return None;
        }
        let start = phase_index * self.vertex_count;
        self.positions.get(start..start + self.vertex_count)
    }

    /// Positions at a continuous phase position (`specs/case-bundle.md`, section 3): linear
    /// interpolation between phase `floor(phase)` and the next one, cyclically. `phase` is
    /// reduced modulo the phase count, so `phase_count` is the same as 0. Writes into `out`,
    /// which must have `vertex_count` points; nothing is allocated.
    pub fn surface_at(&self, phase: f64, out: &mut [Vec3]) -> Result<(), PlaybackError> {
        interpolate_phase(
            &self.positions,
            self.phase_count,
            self.vertex_count,
            phase,
            out,
        )
    }
}

/// Which blob of the simulation region a content error is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimRegionBlob {
    /// `sim_region.nodes`.
    Nodes,
    /// `sim_region.tetrahedra`.
    Tetrahedra,
    /// `sim_region.fixed_nodes`.
    FixedNodes,
}

/// A content error of the simulation region, with the blob it is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("{blob:?}: {error}")]
pub struct SimRegionContentError {
    /// The blob.
    pub blob: SimRegionBlob,
    /// The rule that does not hold.
    pub error: ContentError,
}

/// The tetrahedral mesh of the simulation region, at its rest phase, in the case frame.
#[derive(Debug, Clone, PartialEq)]
pub struct SimRegionData {
    nodes: Vec<Vec3>,
    tetrahedra: Vec<[u32; 4]>,
    fixed_nodes: Vec<u32>,
    rest_phase_index: u16,
}

impl SimRegionData {
    /// Builds the region and checks its content: finite nodes; tetrahedron and fixed-node
    /// indices below the node count; no tetrahedron repeats a node; every tetrahedron
    /// positively oriented; fixed nodes strictly increasing.
    pub fn new(
        nodes: Vec<Vec3>,
        tetrahedra: Vec<[u32; 4]>,
        fixed_nodes: Vec<u32>,
        rest_phase_index: u16,
    ) -> Result<Self, SimRegionContentError> {
        let err = |blob| move |error| SimRegionContentError { blob, error };
        check_finite(&nodes).map_err(err(SimRegionBlob::Nodes))?;
        check_items(&tetrahedra, nodes.len()).map_err(err(SimRegionBlob::Tetrahedra))?;
        for (i, t) in tetrahedra.iter().enumerate() {
            // In range: `check_items` above checked every index against `nodes.len()`.
            let p = t.map(|k| nodes[k as usize]);
            // Only a strictly positive volume passes; a NaN volume (impossible with finite
            // nodes) compares as `None` and is refused too.
            let volume = tet_signed_volume6(p[0], p[1], p[2], p[3]);
            if volume.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
                return Err(err(SimRegionBlob::Tetrahedra)(ContentError::NotPositive {
                    item: i as u64,
                }));
            }
        }
        let fixed_items: Vec<[u32; 1]> = fixed_nodes.iter().map(|&k| [k]).collect();
        check_items(&fixed_items, nodes.len()).map_err(err(SimRegionBlob::FixedNodes))?;
        for (i, pair) in fixed_nodes.windows(2).enumerate() {
            if pair[1] <= pair[0] {
                return Err(err(SimRegionBlob::FixedNodes)(
                    ContentError::NotIncreasing {
                        element: (i + 1) as u64,
                    },
                ));
            }
        }
        Ok(Self {
            nodes,
            tetrahedra,
            fixed_nodes,
            rest_phase_index,
        })
    }

    /// Node positions at the rest phase, metres, case frame.
    #[must_use]
    pub fn nodes(&self) -> &[Vec3] {
        &self.nodes
    }

    /// Tetrahedra (positively oriented).
    #[must_use]
    pub fn tetrahedra(&self) -> &[[u32; 4]] {
        &self.tetrahedra
    }

    /// Anchored nodes, strictly increasing.
    #[must_use]
    pub fn fixed_nodes(&self) -> &[u32] {
        &self.fixed_nodes
    }

    /// Recorded phase the mesh corresponds to.
    #[must_use]
    pub fn rest_phase_index(&self) -> u16 {
        self.rest_phase_index
    }

    /// Centroid of tetrahedron `index` at rest, or `None` if there is no such tetrahedron.
    #[must_use]
    pub fn rest_centroid(&self, index: usize) -> Option<Vec3> {
        let t = self.tetrahedra.get(index)?;
        // Indexing cannot panic: `new` checked every node index against `nodes.len()` and the
        // fields are private and never changed afterwards.
        let sum: DVec3 = t.iter().map(|&k| self.nodes[k as usize].as_dvec3()).sum();
        Some((sum / 4.0).as_vec3())
    }

    /// Total rest volume in cubic metres (sum of the tetrahedra, binary64).
    #[must_use]
    pub fn rest_volume_m3(&self) -> f64 {
        self.tetrahedra
            .iter()
            .map(|t| {
                let p = t.map(|k| self.nodes[k as usize]);
                tet_signed_volume6(p[0], p[1], p[2], p[3]) / 6.0
            })
            .sum()
    }
}

/// Whether and how the signature of the manifest was checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureStatus {
    /// Steps 3 and 4 passed with this key of the trust store.
    Verified {
        /// Key that signed `manifest.json`.
        key_id: KeyId,
    },
    /// The development policy skipped steps 3 and 4: nothing is known about who wrote the
    /// manifest. The viewer must show it (`hello.case.signature_verified` = false).
    NotVerified,
}

/// A case bundle that passed every check of `specs/case-bundle.md`, section 6 (or every check
/// but the signature, under the explicit development policy). Immutable.
#[derive(Debug, Clone)]
pub struct CaseData {
    manifest: CaseManifest,
    manifest_bytes: Vec<u8>,
    manifest_sha256: Sha256Hex,
    signature: SignatureStatus,
    surfaces: Vec<SurfaceData>,
    sim_region: Option<SimRegionData>,
    landmarks: LandmarkSet,
}

impl CaseData {
    pub(crate) fn new(
        manifest: CaseManifest,
        manifest_bytes: Vec<u8>,
        signature: SignatureStatus,
        surfaces: Vec<SurfaceData>,
        sim_region: Option<SimRegionData>,
    ) -> Self {
        let landmarks = LandmarkSet::from_manifest(&manifest.landmarks);
        Self {
            manifest_sha256: Sha256Hex::of(&manifest_bytes),
            manifest,
            manifest_bytes,
            signature,
            surfaces,
            sim_region,
            landmarks,
        }
    }

    /// The decoded manifest.
    #[must_use]
    pub fn manifest(&self) -> &CaseManifest {
        &self.manifest
    }

    /// The exact bytes of `manifest.json` that were verified.
    #[must_use]
    pub fn manifest_bytes(&self) -> &[u8] {
        &self.manifest_bytes
    }

    /// SHA-256 of [`Self::manifest_bytes`]: the identity of the bundle.
    #[must_use]
    pub fn manifest_sha256(&self) -> Sha256Hex {
        self.manifest_sha256
    }

    /// How the signature was checked.
    #[must_use]
    pub fn signature(&self) -> &SignatureStatus {
        &self.signature
    }

    /// `true` only when steps 3 and 4 passed.
    #[must_use]
    pub fn signature_verified(&self) -> bool {
        matches!(self.signature, SignatureStatus::Verified { .. })
    }

    /// Identifier, version and manifest hash.
    #[must_use]
    pub fn case_ref(&self) -> CaseRef {
        CaseRef {
            case_id: self.manifest.case_id,
            case_version: self.manifest.case_version,
            manifest_sha256: self.manifest_sha256,
        }
    }

    /// Surfaces in manifest order.
    #[must_use]
    pub fn surfaces(&self) -> &[SurfaceData] {
        &self.surfaces
    }

    /// A surface by identifier.
    #[must_use]
    pub fn surface(&self, id: &str) -> Option<&SurfaceData> {
        self.surfaces.iter().find(|s| s.id.as_str() == id)
    }

    /// The simulation region, if the case can be rehearsed.
    #[must_use]
    pub fn sim_region(&self) -> Option<&SimRegionData> {
        self.sim_region.as_ref()
    }

    /// Landmarks with their distance queries.
    #[must_use]
    pub fn landmarks(&self) -> &LandmarkSet {
        &self.landmarks
    }

    /// Procedure template.
    #[must_use]
    pub fn template(&self) -> &ProcedureTemplate {
        &self.manifest.procedure_template
    }

    /// Number of recorded phases.
    #[must_use]
    pub fn phase_count(&self) -> u16 {
        self.manifest.anatomy.cycle.phase_count
    }

    /// Model transform of the default view of the template, or the contract default.
    #[must_use]
    pub fn default_model_transform(&self) -> Transform {
        self.manifest.procedure_template.default_model_transform()
    }

    /// The `case` member of the WebSocket `hello` (`ws::CaseSummary`).
    #[must_use]
    pub fn case_summary(&self) -> CaseSummary {
        let m = &self.manifest;
        CaseSummary {
            case_id: m.case_id,
            case_version: m.case_version,
            manifest_sha256: self.manifest_sha256,
            title: m.title.clone(),
            synthetic: m.synthetic,
            signature_verified: self.signature_verified(),
            phase_count: u32::from(m.anatomy.cycle.phase_count),
            cycle_duration_ms: m.anatomy.cycle.cycle_duration_ms,
            has_sim_region: self.sim_region.is_some(),
            rest_phase_index: self
                .sim_region
                .as_ref()
                .map(|r| u32::from(r.rest_phase_index)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slug(s: &str) -> Slug {
        Slug::new(s).unwrap()
    }

    fn cube_nodes() -> Vec<Vec3> {
        (0..8)
            .map(|i| Vec3::new((i & 1) as f32, ((i >> 1) & 1) as f32, ((i >> 2) & 1) as f32))
            .collect()
    }

    #[test]
    fn surface_content_rules() {
        let tri = vec![[0, 1, 2]];
        let pos = vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::ONE, Vec3::X, Vec3::Y];
        let s = SurfaceData::new(slug("s"), 2, 3, pos.clone(), tri.clone()).unwrap();
        assert_eq!(s.phase_positions(1).unwrap()[0], Vec3::ONE);
        assert!(s.phase_positions(2).is_none());
        assert_eq!(
            SurfaceData::new(slug("s"), 2, 4, pos.clone(), tri.clone()),
            Err(ContentError::ShapeMismatch)
        );
        assert_eq!(
            SurfaceData::new(slug("s"), 0, 3, vec![], tri.clone()),
            Err(ContentError::ShapeMismatch)
        );
        let mut nan = pos.clone();
        nan[4].y = f32::NAN;
        assert_eq!(
            SurfaceData::new(slug("s"), 2, 3, nan, tri.clone()),
            Err(ContentError::NonFinite { element: 13 })
        );
        assert_eq!(
            SurfaceData::new(slug("s"), 2, 3, pos.clone(), vec![[0, 1, 3]]),
            Err(ContentError::IndexOutOfRange {
                element: 2,
                value: 3,
                limit: 3
            })
        );
        assert_eq!(
            SurfaceData::new(slug("s"), 2, 3, pos, vec![[0, 1, 2], [2, 1, 2]]),
            Err(ContentError::RepeatedIndex { item: 1 })
        );
    }

    #[test]
    fn sim_region_content_rules() {
        let nodes = cube_nodes();
        // (0, 1, 2, 4): b - a = X, c - a = Y, d - a = Z: positive, volume 1/6.
        let good = SimRegionData::new(nodes.clone(), vec![[0, 1, 2, 4]], vec![0, 3], 0).unwrap();
        assert!((good.rest_volume_m3() - 1.0 / 6.0).abs() < 1e-12);
        assert_eq!(good.rest_centroid(0), Some(Vec3::splat(0.25)));
        assert_eq!(good.rest_centroid(1), None);
        let fail = |tets: Vec<[u32; 4]>, fixed: Vec<u32>| {
            SimRegionData::new(nodes.clone(), tets, fixed, 0).unwrap_err()
        };
        assert_eq!(
            fail(vec![[0, 2, 1, 4]], vec![]).error,
            ContentError::NotPositive { item: 0 }
        );
        // Four coplanar nodes: flat.
        assert_eq!(
            fail(vec![[0, 1, 2, 3]], vec![]).error,
            ContentError::NotPositive { item: 0 }
        );
        assert_eq!(
            fail(vec![[0, 1, 1, 4]], vec![]).error,
            ContentError::RepeatedIndex { item: 0 }
        );
        let e = fail(vec![[0, 1, 2, 8]], vec![]);
        assert_eq!(e.blob, SimRegionBlob::Tetrahedra);
        assert_eq!(
            e.error,
            ContentError::IndexOutOfRange {
                element: 3,
                value: 8,
                limit: 8
            }
        );
        let e = fail(vec![[0, 1, 2, 4]], vec![2, 2]);
        assert_eq!(e.blob, SimRegionBlob::FixedNodes);
        assert_eq!(e.error, ContentError::NotIncreasing { element: 1 });
        let e = fail(vec![[0, 1, 2, 4]], vec![9]);
        assert_eq!(e.blob, SimRegionBlob::FixedNodes);
        let mut bad = nodes;
        bad[7].z = f32::INFINITY;
        let e = SimRegionData::new(bad, vec![], vec![], 0).unwrap_err();
        assert_eq!(e.blob, SimRegionBlob::Nodes);
        assert_eq!(e.error, ContentError::NonFinite { element: 23 });
    }
}
