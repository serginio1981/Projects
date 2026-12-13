//! A/B alternatives (UC-16): two named slots, each with a snapshot of the scene, the
//! simulation snapshot the runtime keeps (any type `S`), and a summary of geometric metrics
//! the runtime fills in.
//!
//! The comparison shows both values side by side and their difference. It never ranks or
//! recommends an alternative (RC-30): there is no "better" here.

use starkpel_core::command::SnapshotSlot;
use starkpel_core::ids::Slug;
use starkpel_core::ws::SnapshotInfo;
use starkpel_core::{ContractError, Validate};

use crate::scene::{SceneError, SceneSnapshot, SceneState};

/// Smallest distance from the removed or remaining tissue to one landmark, as the runtime
/// measured it.
#[derive(Debug, Clone, PartialEq)]
pub struct LandmarkMinDistance {
    /// Landmark identifier.
    pub landmark_id: Slug,
    /// Distance in millimetres.
    pub distance_mm: f64,
}

/// Geometric metrics of one alternative, filled in by the runtime. A `None` means "not
/// measured", never zero.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AlternativeSummary {
    /// Volume removed, mm³.
    pub removed_volume_mm3: f64,
    /// Smallest residual wall thickness measured, mm.
    pub min_residual_thickness_mm: Option<f64>,
    /// Smallest distance to each landmark, in the order the runtime gives them.
    pub landmark_min_distances: Vec<LandmarkMinDistance>,
}

/// One saved alternative.
#[derive(Debug, Clone, PartialEq)]
pub struct Alternative<S> {
    /// Slot that holds it.
    pub slot: SnapshotSlot,
    /// Tick at which it was saved.
    pub tick: u64,
    /// Scene part.
    pub scene: SceneSnapshot,
    /// Simulation part, kept by the runtime (`None` without a simulation region).
    pub sim: Option<S>,
    /// Metrics at that moment.
    pub summary: AlternativeSummary,
}

/// A value of A, a value of B and `b - a` when both exist.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MetricPair {
    /// Value in slot A.
    pub a: Option<f64>,
    /// Value in slot B.
    pub b: Option<f64>,
    /// `b - a` when both are present.
    pub difference: Option<f64>,
}

impl MetricPair {
    fn new(a: Option<f64>, b: Option<f64>) -> Self {
        Self {
            a,
            b,
            difference: a.zip(b).map(|(a, b)| b - a),
        }
    }
}

/// Side-by-side summary of A and B. Values only: no ranking, no verdict.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    /// Volume removed, mm³.
    pub removed_volume_mm3: MetricPair,
    /// Smallest residual wall thickness, mm.
    pub min_residual_thickness_mm: MetricPair,
    /// Per landmark named in A or B (A's order first, then those only in B), mm.
    pub landmark_min_distances: Vec<(Slug, MetricPair)>,
}

/// The two alternative slots.
#[derive(Debug, Clone, PartialEq)]
pub struct Alternatives<S> {
    a: Option<Alternative<S>>,
    b: Option<Alternative<S>>,
}

impl<S> Default for Alternatives<S> {
    fn default() -> Self {
        Self { a: None, b: None }
    }
}

impl<S: Clone> Alternatives<S> {
    /// Both slots empty.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn slot_mut(&mut self, slot: SnapshotSlot) -> &mut Option<Alternative<S>> {
        match slot {
            SnapshotSlot::A => &mut self.a,
            SnapshotSlot::B => &mut self.b,
        }
    }

    /// The alternative in a slot.
    #[must_use]
    pub fn get(&self, slot: SnapshotSlot) -> Option<&Alternative<S>> {
        match slot {
            SnapshotSlot::A => self.a.as_ref(),
            SnapshotSlot::B => self.b.as_ref(),
        }
    }

    /// `snapshot save`: stores the scene of `scene`, the simulation part and the summary in
    /// `slot`, replacing what was there. The summary is checked (finite, non-negative
    /// values). Returns whether something was replaced.
    pub fn save(
        &mut self,
        slot: SnapshotSlot,
        tick: u64,
        scene: &SceneState,
        sim: Option<S>,
        summary: AlternativeSummary,
    ) -> Result<bool, SceneError> {
        let info = SnapshotInfo {
            slot,
            tick,
            removed_volume_mm3: summary.removed_volume_mm3,
        };
        info.validate()?;
        let values = summary
            .min_residual_thickness_mm
            .into_iter()
            .chain(summary.landmark_min_distances.iter().map(|d| d.distance_mm));
        for v in values {
            if !v.is_finite() || v < 0.0 {
                return Err(SceneError::NonFinite);
            }
        }
        let replaced = self
            .slot_mut(slot)
            .replace(Alternative {
                slot,
                tick,
                scene: scene.snapshot(),
                sim,
                summary,
            })
            .is_some();
        Ok(replaced)
    }

    /// `snapshot restore`: makes the scene part of `slot` current in `scene` (which disarms)
    /// and returns the alternative so that the runtime restores the simulation part. `None`
    /// for an empty slot (`unknown_snapshot`); nothing changes then.
    pub fn restore(
        &self,
        slot: SnapshotSlot,
        scene: &mut SceneState,
    ) -> Result<Option<&Alternative<S>>, SceneError> {
        let Some(alternative) = self.get(slot) else {
            return Ok(None);
        };
        scene.restore(&alternative.scene)?;
        Ok(Some(alternative))
    }

    /// Empties both slots (for instance at the end of a session).
    pub fn clear(&mut self) {
        self.a = None;
        self.b = None;
    }

    /// `scene_state.history.snapshots`: the occupied slots, A first.
    pub fn snapshot_infos(&self) -> Result<Vec<SnapshotInfo>, ContractError> {
        let infos: Vec<SnapshotInfo> = [&self.a, &self.b]
            .into_iter()
            .flatten()
            .map(|alt| SnapshotInfo {
                slot: alt.slot,
                tick: alt.tick,
                removed_volume_mm3: alt.summary.removed_volume_mm3,
            })
            .collect();
        for (i, info) in infos.iter().enumerate() {
            info.validate()
                .map_err(|e| e.at(&format!("history.snapshots[{i}]")))?;
        }
        Ok(infos)
    }

    /// The side-by-side summary of the two slots; `None` unless both are occupied.
    #[must_use]
    pub fn compare(&self) -> Option<Comparison> {
        let (a, b) = (self.a.as_ref()?, self.b.as_ref()?);
        let (sa, sb) = (&a.summary, &b.summary);
        let find = |list: &[LandmarkMinDistance], id: &Slug| {
            list.iter()
                .find(|d| d.landmark_id == *id)
                .map(|d| d.distance_mm)
        };
        let mut ids: Vec<Slug> = Vec::new();
        for d in sa
            .landmark_min_distances
            .iter()
            .chain(&sb.landmark_min_distances)
        {
            if !ids.contains(&d.landmark_id) {
                ids.push(d.landmark_id.clone());
            }
        }
        let landmark_min_distances = ids
            .into_iter()
            .map(|id| {
                let pair = MetricPair::new(
                    find(&sa.landmark_min_distances, &id),
                    find(&sb.landmark_min_distances, &id),
                );
                (id, pair)
            })
            .collect();
        Some(Comparison {
            removed_volume_mm3: MetricPair::new(
                Some(sa.removed_volume_mm3),
                Some(sb.removed_volume_mm3),
            ),
            min_residual_thickness_mm: MetricPair::new(
                sa.min_residual_thickness_mm,
                sb.min_residual_thickness_mm,
            ),
            landmark_min_distances,
        })
    }
}
