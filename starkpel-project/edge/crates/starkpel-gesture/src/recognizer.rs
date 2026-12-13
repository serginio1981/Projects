//! Gesture recognizers: state machines with hysteresis and dwell times.
//!
//! Each hand has one slot that holds at most one gesture at a time
//! (`idle -> candidate -> active -> idle`). A gesture becomes active after its entry condition
//! has held for `dwell.enter` ticks and ends after its hold condition has failed for
//! `dwell.exit` ticks. The hold condition is looser than the entry condition (hysteresis), so
//! noise around one threshold cannot toggle the gesture. When several entry conditions hold,
//! the priority is `pinch > point > grab > flat_hand > open_palm`.
//!
//! `two_hand_pinch` combines two active pinches (only while the caller enables it, which the
//! interaction engine does with the `navigate` tool): when it starts, both pinches end with
//! `superseded`.
//!
//! Every `start` gets exactly one `end`: on release (`released`), on tracking loss
//! (`tracking_lost`), when a two-hand pinch takes over (`superseded`) and on reset
//! (`cancelled`).
//!
//! Dwell times are counted in ticks between evaluations; a slot is only evaluated in a tick in
//! which its hand has a new accepted observation, so stale data never starts or ends anything.

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use starkpel_core::gesture_event::{
    FlatHandParams, GestureEndReason, GestureEvent, GestureHand, GestureKind, GestureParams,
    GesturePhase, GrabParams, OpenPalmParams, PinchParams, PointParams, TwoHandPinchParams,
};
use starkpel_core::hand::{Finger, Handedness};
use starkpel_core::math::quat_to_contract;

use crate::config::{ensure, in_range, ConfigError};
use crate::features::HandFeatures;

/// Ticks a condition must hold before a change of state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DwellTicks {
    /// Ticks the entry condition must hold before `start`.
    pub enter: u32,
    /// Ticks the hold condition must fail before `end`.
    pub exit: u32,
}

/// Dwell times of every gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DwellConfig {
    /// `pinch`.
    pub pinch: DwellTicks,
    /// `grab`.
    pub grab: DwellTicks,
    /// `point`.
    pub point: DwellTicks,
    /// `flat_hand`.
    pub flat_hand: DwellTicks,
    /// `open_palm`.
    pub open_palm: DwellTicks,
    /// `two_hand_pinch`.
    pub two_hand_pinch: DwellTicks,
}

/// Thresholds (with hysteresis) and dwell times of the recognizers.
///
/// Apertures are relative to the hand scale (see [`crate::features`]); extension ratios are
/// the contract's (1 = straight finger).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RecognizerConfig {
    /// `pinch` starts at or below this relative aperture.
    pub pinch_enter_rel: f32,
    /// `pinch` holds while the relative aperture is below this value.
    pub pinch_exit_rel: f32,
    /// `grab` starts when the four long fingers are at or below this extension.
    pub grab_enter_extension: f32,
    /// `grab` holds while the four long fingers are below this extension.
    pub grab_exit_extension: f32,
    /// `point` starts with the index at or above this extension...
    pub point_index_enter: f32,
    /// ...and holds while the index stays at or above this one.
    pub point_index_exit: f32,
    /// `point` starts with middle, ring and little at or below this extension...
    pub point_others_enter: f32,
    /// ...and holds while they stay below this one.
    pub point_others_exit: f32,
    /// `flat_hand` and `open_palm` start with the five fingers at or above this extension...
    pub extended_enter: f32,
    /// ...and hold while they stay at or above this one.
    pub extended_exit: f32,
    /// `flat_hand` starts at or below this relative pinch aperture (thumb against the hand)...
    pub flat_aperture_enter_rel: f32,
    /// ...and holds while it stays at or below this one.
    pub flat_aperture_exit_rel: f32,
    /// `flat_hand` starts at or below this flatness deviation...
    pub flat_deviation_enter_rel: f32,
    /// ...and holds while it stays at or below this one.
    pub flat_deviation_exit_rel: f32,
    /// `open_palm` starts at or above this relative pinch aperture (thumb spread)...
    pub open_aperture_enter_rel: f32,
    /// ...and holds while it stays at or above this one.
    pub open_aperture_exit_rel: f32,
    /// `two_hand_pinch` only starts with the pinch points at least this far apart, metres.
    pub two_hand_min_separation_m: f32,
    /// Dwell times.
    pub dwell: DwellConfig,
}

impl RecognizerConfig {
    /// Default values (provisional). They are the thresholds of the architecture document
    /// (section 7.3), with the apertures divided by the scale of the canonical hand
    /// (0.0925 m): 0.015 m -> 0.16, 0.030 m -> 0.32, 0.080 m -> 0.86, 0.095 m -> 1.03. The
    /// flatness condition of `flat_hand` and the minimum separation of `two_hand_pinch` are
    /// additions of this crate.
    pub const DEFAULT: RecognizerConfig = RecognizerConfig {
        pinch_enter_rel: 0.16,
        pinch_exit_rel: 0.32,
        grab_enter_extension: 0.50,
        grab_exit_extension: 0.65,
        point_index_enter: 0.90,
        point_index_exit: 0.80,
        point_others_enter: 0.50,
        point_others_exit: 0.65,
        extended_enter: 0.90,
        extended_exit: 0.80,
        flat_aperture_enter_rel: 0.86,
        flat_aperture_exit_rel: 1.03,
        flat_deviation_enter_rel: 0.08,
        flat_deviation_exit_rel: 0.12,
        open_aperture_enter_rel: 1.03,
        open_aperture_exit_rel: 0.86,
        two_hand_min_separation_m: 0.02,
        dwell: DwellConfig {
            pinch: DwellTicks { enter: 4, exit: 2 },
            grab: DwellTicks { enter: 4, exit: 2 },
            point: DwellTicks { enter: 4, exit: 2 },
            flat_hand: DwellTicks { enter: 12, exit: 4 },
            open_palm: DwellTicks { enter: 24, exit: 4 },
            two_hand_pinch: DwellTicks { enter: 2, exit: 2 },
        },
    };

    /// Checks ranges and that every entry condition implies its hold condition.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let unit = |v: f32| in_range(f64::from(v), 0.0, 1.0);
        let rel = |v: f32| in_range(f64::from(v), 0.0, 10.0);
        ensure(
            rel(self.pinch_enter_rel) && rel(self.pinch_exit_rel),
            "recognizers.pinch_enter_rel",
            "pinch apertures must be in [0, 10]",
        )?;
        ensure(
            self.pinch_enter_rel < self.pinch_exit_rel,
            "recognizers.pinch_exit_rel",
            "must be greater than pinch_enter_rel",
        )?;
        ensure(
            unit(self.grab_enter_extension)
                && unit(self.grab_exit_extension)
                && self.grab_enter_extension < self.grab_exit_extension,
            "recognizers.grab_exit_extension",
            "grab extensions must be in [0, 1], exit greater than enter",
        )?;
        ensure(
            unit(self.point_index_enter)
                && unit(self.point_index_exit)
                && self.point_index_exit <= self.point_index_enter,
            "recognizers.point_index_exit",
            "point index extensions must be in [0, 1], exit not above enter",
        )?;
        ensure(
            unit(self.point_others_enter)
                && unit(self.point_others_exit)
                && self.point_others_enter < self.point_others_exit,
            "recognizers.point_others_exit",
            "point extensions of the other fingers must be in [0, 1], exit greater than enter",
        )?;
        ensure(
            unit(self.extended_enter)
                && unit(self.extended_exit)
                && self.extended_exit <= self.extended_enter,
            "recognizers.extended_exit",
            "extensions must be in [0, 1], exit not above enter",
        )?;
        ensure(
            rel(self.flat_aperture_enter_rel)
                && rel(self.flat_aperture_exit_rel)
                && self.flat_aperture_enter_rel <= self.flat_aperture_exit_rel,
            "recognizers.flat_aperture_exit_rel",
            "flat-hand apertures must be in [0, 10], exit not below enter",
        )?;
        ensure(
            rel(self.flat_deviation_enter_rel)
                && rel(self.flat_deviation_exit_rel)
                && self.flat_deviation_enter_rel <= self.flat_deviation_exit_rel,
            "recognizers.flat_deviation_exit_rel",
            "flatness deviations must be in [0, 10], exit not below enter",
        )?;
        ensure(
            rel(self.open_aperture_enter_rel)
                && rel(self.open_aperture_exit_rel)
                && self.open_aperture_exit_rel <= self.open_aperture_enter_rel,
            "recognizers.open_aperture_exit_rel",
            "open-palm apertures must be in [0, 10], exit not above enter",
        )?;
        ensure(
            in_range(f64::from(self.two_hand_min_separation_m), 0.0, 1.0),
            "recognizers.two_hand_min_separation_m",
            "must be in [0, 1] m",
        )?;
        let d = &self.dwell;
        ensure(
            [
                d.pinch,
                d.grab,
                d.point,
                d.flat_hand,
                d.open_palm,
                d.two_hand_pinch,
            ]
            .iter()
            .all(|t| t.enter <= MAX_DWELL_TICKS && t.exit <= MAX_DWELL_TICKS),
            "recognizers.dwell",
            "dwell times must be at most 1200 ticks",
        )
    }

    /// Dwell times of a gesture.
    #[must_use]
    pub fn dwell(&self, kind: GestureKind) -> DwellTicks {
        let d = &self.dwell;
        match kind {
            GestureKind::Pinch => d.pinch,
            GestureKind::Grab => d.grab,
            GestureKind::Point => d.point,
            GestureKind::FlatHand => d.flat_hand,
            GestureKind::OpenPalm => d.open_palm,
            GestureKind::TwoHandPinch => d.two_hand_pinch,
        }
    }

    /// Entry condition of a one-hand gesture (`false` for `two_hand_pinch`).
    #[must_use]
    pub fn enters(&self, kind: GestureKind, f: &HandFeatures) -> bool {
        let long = long_fingers(f);
        match kind {
            GestureKind::Pinch => f.pinch_aperture_rel <= self.pinch_enter_rel,
            GestureKind::Grab => long.iter().all(|&e| e <= self.grab_enter_extension),
            GestureKind::Point => {
                long[0] >= self.point_index_enter
                    && long[1..].iter().all(|&e| e <= self.point_others_enter)
            }
            GestureKind::FlatHand => {
                f.extension.iter().all(|&e| e >= self.extended_enter)
                    && f.pinch_aperture_rel <= self.flat_aperture_enter_rel
                    && f.flatness_deviation_rel <= self.flat_deviation_enter_rel
            }
            GestureKind::OpenPalm => {
                f.extension.iter().all(|&e| e >= self.extended_enter)
                    && f.pinch_aperture_rel >= self.open_aperture_enter_rel
            }
            GestureKind::TwoHandPinch => false,
        }
    }

    /// Hold condition of a one-hand gesture (`false` for `two_hand_pinch`).
    #[must_use]
    pub fn holds(&self, kind: GestureKind, f: &HandFeatures) -> bool {
        let long = long_fingers(f);
        match kind {
            GestureKind::Pinch => f.pinch_aperture_rel < self.pinch_exit_rel,
            GestureKind::Grab => long.iter().all(|&e| e < self.grab_exit_extension),
            GestureKind::Point => {
                long[0] >= self.point_index_exit
                    && long[1..].iter().all(|&e| e < self.point_others_exit)
            }
            GestureKind::FlatHand => {
                f.extension.iter().all(|&e| e >= self.extended_exit)
                    && f.pinch_aperture_rel <= self.flat_aperture_exit_rel
                    && f.flatness_deviation_rel <= self.flat_deviation_exit_rel
            }
            GestureKind::OpenPalm => {
                f.extension.iter().all(|&e| e >= self.extended_exit)
                    && f.pinch_aperture_rel >= self.open_aperture_exit_rel
            }
            GestureKind::TwoHandPinch => false,
        }
    }
}

impl Default for RecognizerConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Largest dwell time accepted (10 s at 120 Hz).
pub const MAX_DWELL_TICKS: u32 = 1200;

/// One-hand gestures in priority order.
pub const ONE_HAND_PRIORITY: [GestureKind; 5] = [
    GestureKind::Pinch,
    GestureKind::Point,
    GestureKind::Grab,
    GestureKind::FlatHand,
    GestureKind::OpenPalm,
];

fn long_fingers(f: &HandFeatures) -> [f32; 4] {
    [
        f.extension_of(Finger::Index),
        f.extension_of(Finger::Middle),
        f.extension_of(Finger::Ring),
        f.extension_of(Finger::Little),
    ]
}

/// Index of a hand in the per-hand arrays: left 0, right 1.
#[must_use]
pub const fn hand_index(handedness: Handedness) -> usize {
    match handedness {
        Handedness::Left => 0,
        Handedness::Right => 1,
    }
}

/// The handedness stored at an index of the per-hand arrays.
pub(crate) const HANDS: [Handedness; 2] = [Handedness::Left, Handedness::Right];

fn gesture_hand(handedness: Handedness) -> GestureHand {
    match handedness {
        Handedness::Left => GestureHand::Left,
        Handedness::Right => GestureHand::Right,
    }
}

/// What the recognizers need to know about one hand in one tick.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HandView<'a> {
    /// Features of the last accepted observation, if the hand is not lost.
    pub features: Option<&'a HandFeatures>,
    /// `frame_id` and `t_capture_ns` of that observation.
    pub frame: (u64, u64),
    /// Its confidence.
    pub confidence: f32,
    /// A new observation was accepted in this tick.
    pub fresh: bool,
    /// The hand is tracked (not lost, not recovering): gestures can start.
    pub can_start: bool,
}

/// Tick-wide values that go into every event.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EventContext {
    pub tick: u64,
    pub acting: bool,
}

/// A gesture event plus what the interaction machine needs about its gesture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Recognized {
    pub event: GestureEvent,
    /// The pose was reached by a movement observed by the tracker (an observation outside the
    /// hold condition of that gesture preceded the start). A gesture that was already held when
    /// the hand was (re)acquired, or held through a cancellation, is not eligible to start an
    /// action, also when it was held loosely inside the hysteresis band.
    pub eligible: bool,
    /// For one-hand gestures, the hand.
    pub hand: Option<Handedness>,
}

/// An active one-hand gesture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ActiveGesture {
    pub kind: GestureKind,
    pub id: u64,
    pub eligible: bool,
    releasing_since: Option<u64>,
    /// The last `start` or `update` event.
    pub last: GestureEvent,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Slot {
    Idle,
    Candidate {
        kind: GestureKind,
        since: u64,
    },
    Active(ActiveGesture),
    /// The hand's pinch is part of the active two-hand pinch.
    Absorbed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct HandSlot {
    slot: Slot,
    /// Per gesture of [`ONE_HAND_PRIORITY`]: an observation outside its hold condition (the
    /// pose released beyond the exit threshold) was seen since the last start of that gesture,
    /// the last (re)acquisition of the hand or the last cancellation.
    neutral_seen: [bool; 5],
}

impl HandSlot {
    const NEW: HandSlot = HandSlot {
        slot: Slot::Idle,
        neutral_seen: [false; 5],
    };
}

/// Geometry of the two pinch points.
#[derive(Debug, Clone, Copy, PartialEq)]
struct TwoGeometry {
    left: Vec3,
    right: Vec3,
    mid: Vec3,
    separation: f32,
    axis: Option<Vec3>,
}

impl TwoGeometry {
    fn of(left: &HandFeatures, right: &HandFeatures) -> TwoGeometry {
        let (l, r) = (left.pinch_point, right.pinch_point);
        TwoGeometry {
            left: l,
            right: r,
            mid: (l + r) * 0.5,
            separation: l.distance(r),
            axis: (r - l).try_normalize(),
        }
    }
}

/// An active two-hand pinch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ActiveTwoHand {
    pub id: u64,
    pub eligible: bool,
    start: TwoGeometry,
    start_axis: Vec3,
    rotation: Quat,
    releasing_since: Option<u64>,
    /// The last `start` or `update` event.
    pub last: GestureEvent,
}

// One value per engine, copied only when the two-hand state changes: boxing would add an
// allocation without saving memory.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Copy, PartialEq)]
enum TwoState {
    Idle,
    Candidate { since: u64 },
    Active(ActiveTwoHand),
}

/// The recognizers of both hands and of the two-hand pinch.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Recognizers {
    config: RecognizerConfig,
    hands: [HandSlot; 2],
    two: TwoState,
    next_id: u64,
}

impl Recognizers {
    pub(crate) fn new(config: RecognizerConfig) -> Self {
        Self {
            config,
            hands: [HandSlot::NEW; 2],
            two: TwoState::Idle,
            next_id: 1,
        }
    }

    /// The active one-hand gesture of a hand.
    pub(crate) fn active(&self, handedness: Handedness) -> Option<&ActiveGesture> {
        match &self.hands[hand_index(handedness)].slot {
            Slot::Active(a) => Some(a),
            _ => None,
        }
    }

    /// The active two-hand pinch.
    pub(crate) fn active_two_hand(&self) -> Option<&ActiveTwoHand> {
        match &self.two {
            TwoState::Active(t) => Some(t),
            _ => None,
        }
    }

    /// Latest `start`/`update` event of every active gesture, left hand, right hand, then the
    /// two-hand pinch.
    pub(crate) fn active_events(&self) -> Vec<GestureEvent> {
        let mut out: Vec<GestureEvent> = self
            .hands
            .iter()
            .filter_map(|h| match &h.slot {
                Slot::Active(a) => Some(a.last),
                _ => None,
            })
            .collect();
        if let TwoState::Active(t) = &self.two {
            out.push(t.last);
        }
        out
    }

    fn take_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    /// Forgets which poses were seen neutral: called when a hand is (re)acquired.
    pub(crate) fn hand_reacquired(&mut self, handedness: Handedness) {
        self.hands[hand_index(handedness)].neutral_seen = [false; 5];
    }

    /// Ends the gestures of a lost hand with `tracking_lost`.
    pub(crate) fn hand_lost(
        &mut self,
        handedness: Handedness,
        ctx: EventContext,
        view: &HandView<'_>,
        out: &mut Vec<Recognized>,
    ) {
        if let TwoState::Active(t) = self.two {
            out.push(end_two(&t, GestureEndReason::TrackingLost, ctx, view));
            self.release_absorbed();
            self.two = TwoState::Idle;
        } else if matches!(self.two, TwoState::Candidate { .. }) {
            self.two = TwoState::Idle;
        }
        let slot = &mut self.hands[hand_index(handedness)];
        if let Slot::Active(a) = slot.slot {
            out.push(end_one(
                &a,
                handedness,
                GestureEndReason::TrackingLost,
                ctx,
                view,
            ));
        }
        slot.slot = Slot::Idle;
    }

    /// Ends every gesture with `cancelled` and blocks the held poses from being eligible.
    pub(crate) fn cancel_all(
        &mut self,
        ctx: EventContext,
        views: &[HandView<'_>; 2],
        out: &mut Vec<Recognized>,
    ) {
        self.end_two_hand(GestureEndReason::Cancelled, ctx, views, out);
        for (i, slot) in self.hands.iter_mut().enumerate() {
            if let Slot::Active(a) = slot.slot {
                out.push(end_one(
                    &a,
                    HANDS[i],
                    GestureEndReason::Cancelled,
                    ctx,
                    &views[i],
                ));
            }
            slot.slot = Slot::Idle;
            slot.neutral_seen = [false; 5];
        }
    }

    /// Ends the two-hand pinch (if active) with `reason`; its hands go back to idle.
    pub(crate) fn end_two_hand(
        &mut self,
        reason: GestureEndReason,
        ctx: EventContext,
        views: &[HandView<'_>; 2],
        out: &mut Vec<Recognized>,
    ) {
        match self.two {
            TwoState::Active(t) => {
                out.push(end_two(&t, reason, ctx, latest_view(views)));
                self.release_absorbed();
            }
            TwoState::Candidate { .. } | TwoState::Idle => {}
        }
        self.two = TwoState::Idle;
    }

    fn release_absorbed(&mut self) {
        for slot in &mut self.hands {
            if slot.slot == Slot::Absorbed {
                slot.slot = Slot::Idle;
            }
        }
    }

    /// Evaluates the hands that have a new observation, then the two-hand pinch.
    pub(crate) fn update(
        &mut self,
        ctx: EventContext,
        views: &[HandView<'_>; 2],
        two_hand_enabled: bool,
        out: &mut Vec<Recognized>,
    ) {
        if !two_hand_enabled {
            self.end_two_hand(GestureEndReason::Cancelled, ctx, views, out);
        }
        for (i, view) in views.iter().enumerate() {
            if let (true, Some(f)) = (view.fresh, view.features) {
                self.update_hand(i, f, view, ctx, out);
            }
        }
        if two_hand_enabled {
            self.update_two_hand(ctx, views, out);
        }
    }

    fn update_hand(
        &mut self,
        i: usize,
        f: &HandFeatures,
        view: &HandView<'_>,
        ctx: EventContext,
        out: &mut Vec<Recognized>,
    ) {
        let config = self.config;
        let handedness = HANDS[i];
        let slot = &mut self.hands[i];
        // A pose counts as released only outside its hold condition: an observation inside the
        // hysteresis band (looser than the entry threshold, tighter than the exit one) is the
        // same pose held loosely, not a release.
        for (k, kind) in ONE_HAND_PRIORITY.iter().enumerate() {
            if !config.holds(*kind, f) {
                slot.neutral_seen[k] = true;
            }
        }
        match &mut slot.slot {
            Slot::Absorbed => return,
            Slot::Active(a) => {
                if config.holds(a.kind, f) {
                    a.releasing_since = None;
                    let event = one_hand_event(
                        a.kind,
                        a.id,
                        GesturePhase::Update,
                        handedness,
                        f,
                        view,
                        ctx,
                    );
                    a.last = event;
                    out.push(Recognized {
                        event,
                        eligible: a.eligible,
                        hand: Some(handedness),
                    });
                    return;
                }
                let since = *a.releasing_since.get_or_insert(ctx.tick);
                if ctx.tick.saturating_sub(since) < u64::from(config.dwell(a.kind).exit) {
                    return;
                }
                let ended = *a;
                out.push(end_one(
                    &ended,
                    handedness,
                    GestureEndReason::Released,
                    ctx,
                    view,
                ));
                slot.slot = Slot::Idle;
            }
            Slot::Idle | Slot::Candidate { .. } => {}
        }
        if !view.can_start {
            slot.slot = Slot::Idle;
            return;
        }
        let Some(k) = ONE_HAND_PRIORITY
            .iter()
            .position(|kind| config.enters(*kind, f))
        else {
            slot.slot = Slot::Idle;
            return;
        };
        let kind = ONE_HAND_PRIORITY[k];
        let since = match slot.slot {
            Slot::Candidate { kind: c, since } if c == kind => since,
            _ => ctx.tick,
        };
        if ctx.tick.saturating_sub(since) < u64::from(config.dwell(kind).enter) {
            slot.slot = Slot::Candidate { kind, since };
            return;
        }
        let eligible = slot.neutral_seen[k];
        slot.neutral_seen[k] = false;
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let event = one_hand_event(kind, id, GesturePhase::Start, handedness, f, view, ctx);
        self.hands[i].slot = Slot::Active(ActiveGesture {
            kind,
            id,
            eligible,
            releasing_since: None,
            last: event,
        });
        out.push(Recognized {
            event,
            eligible,
            hand: Some(handedness),
        });
    }

    fn update_two_hand(
        &mut self,
        ctx: EventContext,
        views: &[HandView<'_>; 2],
        out: &mut Vec<Recognized>,
    ) {
        let config = self.config;
        let (Some(fl), Some(fr)) = (views[0].features, views[1].features) else {
            // A hand without features is lost: `hand_lost` already ended the gesture.
            if !matches!(self.two, TwoState::Active(_)) {
                self.two = TwoState::Idle;
            }
            return;
        };
        let geometry = TwoGeometry::of(fl, fr);
        match self.two {
            TwoState::Idle | TwoState::Candidate { .. } => {
                let pinches = (
                    self.active(Handedness::Left),
                    self.active(Handedness::Right),
                );
                let (Some(left), Some(right)) = pinches else {
                    self.two = TwoState::Idle;
                    return;
                };
                if left.kind != GestureKind::Pinch
                    || right.kind != GestureKind::Pinch
                    || geometry.separation < config.two_hand_min_separation_m
                {
                    self.two = TwoState::Idle;
                    return;
                }
                let since = match self.two {
                    TwoState::Candidate { since } => since,
                    _ => ctx.tick,
                };
                if ctx.tick.saturating_sub(since) < u64::from(config.dwell.two_hand_pinch.enter) {
                    self.two = TwoState::Candidate { since };
                    return;
                }
                let (left, right) = (*left, *right);
                let Some(axis) = geometry.axis else {
                    self.two = TwoState::Idle;
                    return;
                };
                out.push(end_one(
                    &left,
                    Handedness::Left,
                    GestureEndReason::Superseded,
                    ctx,
                    &views[0],
                ));
                out.push(end_one(
                    &right,
                    Handedness::Right,
                    GestureEndReason::Superseded,
                    ctx,
                    &views[1],
                ));
                for slot in &mut self.hands {
                    slot.slot = Slot::Absorbed;
                }
                let id = self.take_id();
                let eligible = left.eligible && right.eligible;
                let event = two_hand_event(
                    id,
                    GesturePhase::Start,
                    &geometry,
                    &geometry,
                    Quat::IDENTITY,
                    views,
                    ctx,
                );
                self.two = TwoState::Active(ActiveTwoHand {
                    id,
                    eligible,
                    start: geometry,
                    start_axis: axis,
                    rotation: Quat::IDENTITY,
                    releasing_since: None,
                    last: event,
                });
                out.push(Recognized {
                    event,
                    eligible,
                    hand: None,
                });
            }
            TwoState::Active(mut t) => {
                if !(views[0].fresh || views[1].fresh) {
                    return;
                }
                if config.holds(GestureKind::Pinch, fl) && config.holds(GestureKind::Pinch, fr) {
                    t.releasing_since = None;
                    if let Some(axis) = geometry.axis {
                        t.rotation = Quat::from_rotation_arc(t.start_axis, axis).normalize();
                    }
                    let event = two_hand_event(
                        t.id,
                        GesturePhase::Update,
                        &t.start,
                        &geometry,
                        t.rotation,
                        views,
                        ctx,
                    );
                    t.last = event;
                    self.two = TwoState::Active(t);
                    out.push(Recognized {
                        event,
                        eligible: t.eligible,
                        hand: None,
                    });
                    return;
                }
                let since = *t.releasing_since.get_or_insert(ctx.tick);
                if ctx.tick.saturating_sub(since) < u64::from(config.dwell.two_hand_pinch.exit) {
                    self.two = TwoState::Active(t);
                    return;
                }
                out.push(end_two(
                    &t,
                    GestureEndReason::Released,
                    ctx,
                    latest_view(views),
                ));
                self.release_absorbed();
                self.two = TwoState::Idle;
            }
        }
    }
}

/// The view with the most recent observation (for the frame of two-hand events).
fn latest_view<'v, 'a>(views: &'v [HandView<'a>; 2]) -> &'v HandView<'a> {
    if views[1].frame.1 > views[0].frame.1 {
        &views[1]
    } else {
        &views[0]
    }
}

fn contract_vec(v: Vec3) -> [f32; 3] {
    v.to_array()
}

fn confidence(c: f32) -> f64 {
    if c.is_finite() {
        f64::from(c).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn one_hand_event(
    kind: GestureKind,
    id: u64,
    phase: GesturePhase,
    handedness: Handedness,
    f: &HandFeatures,
    view: &HandView<'_>,
    ctx: EventContext,
) -> GestureEvent {
    let (position, params) = match kind {
        GestureKind::Pinch => (
            f.pinch_point,
            GestureParams::Pinch(PinchParams {
                aperture_m: f64::from(f.pinch_aperture_m).clamp(0.0, 1.0),
                strength: f64::from(f.pinch_strength).clamp(0.0, 1.0),
            }),
        ),
        GestureKind::Grab => (
            f.palm_position,
            GestureParams::Grab(GrabParams {
                strength: f64::from(f.grip_strength).clamp(0.0, 1.0),
            }),
        ),
        GestureKind::OpenPalm => (
            f.palm_position,
            GestureParams::OpenPalm(OpenPalmParams {
                normal: contract_vec(f.palm_normal),
            }),
        ),
        GestureKind::Point => (
            f.index_tip,
            GestureParams::Point(PointParams {
                direction: contract_vec(f.index_direction),
            }),
        ),
        // `two_hand_pinch` never reaches this function; a flat hand is the remaining case.
        GestureKind::FlatHand | GestureKind::TwoHandPinch => (
            f.palm_position,
            GestureParams::FlatHand(FlatHandParams {
                normal: contract_vec(f.palm_normal),
                direction: contract_vec(f.finger_direction),
            }),
        ),
    };
    GestureEvent {
        gesture_id: id,
        phase,
        hand: gesture_hand(handedness),
        tick: ctx.tick,
        frame_id: view.frame.0,
        t_capture_ns: view.frame.1,
        confidence: confidence(view.confidence),
        acting: ctx.acting,
        position: contract_vec(position),
        params,
        end_reason: None,
    }
}

fn end_one(
    active: &ActiveGesture,
    handedness: Handedness,
    reason: GestureEndReason,
    ctx: EventContext,
    view: &HandView<'_>,
) -> Recognized {
    let mut event = active.last;
    event.phase = GesturePhase::End;
    event.end_reason = Some(reason);
    event.tick = ctx.tick;
    event.acting = ctx.acting;
    if view.frame.1 >= event.t_capture_ns {
        event.frame_id = view.frame.0;
        event.t_capture_ns = view.frame.1;
    }
    Recognized {
        event,
        eligible: active.eligible,
        hand: Some(handedness),
    }
}

fn end_two(
    active: &ActiveTwoHand,
    reason: GestureEndReason,
    ctx: EventContext,
    view: &HandView<'_>,
) -> Recognized {
    let mut event = active.last;
    event.phase = GesturePhase::End;
    event.end_reason = Some(reason);
    event.tick = ctx.tick;
    event.acting = ctx.acting;
    if view.frame.1 >= event.t_capture_ns {
        event.frame_id = view.frame.0;
        event.t_capture_ns = view.frame.1;
    }
    Recognized {
        event,
        eligible: active.eligible,
        hand: None,
    }
}

fn two_hand_event(
    id: u64,
    phase: GesturePhase,
    start: &TwoGeometry,
    now: &TwoGeometry,
    rotation: Quat,
    views: &[HandView<'_>; 2],
    ctx: EventContext,
) -> GestureEvent {
    let latest = latest_view(views);
    let scale = if phase == GesturePhase::Start {
        1.0
    } else {
        (f64::from(now.separation) / f64::from(start.separation)).clamp(1e-3, 1000.0)
    };
    let translation = if phase == GesturePhase::Start {
        Vec3::ZERO
    } else {
        now.mid - start.mid
    };
    GestureEvent {
        gesture_id: id,
        phase,
        hand: GestureHand::Both,
        tick: ctx.tick,
        frame_id: latest.frame.0,
        t_capture_ns: latest.frame.1,
        confidence: confidence(views[0].confidence.min(views[1].confidence)),
        acting: ctx.acting,
        position: contract_vec(now.mid),
        params: GestureParams::TwoHandPinch(TwoHandPinchParams {
            left: contract_vec(now.left),
            right: contract_vec(now.right),
            separation_m: f64::from(now.separation).clamp(0.0, 10.0),
            scale: if scale.is_finite() { scale } else { 1.0 },
            rotation: quat_to_contract(rotation),
            translation: contract_vec(translation),
        }),
        end_reason: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::FeatureParams;
    use starkpel_core::synth_hand::{PoseKind, SynthHand};

    fn features(kind: PoseKind) -> HandFeatures {
        let joints = SynthHand::embedded().pose_joints(
            kind,
            Handedness::Right,
            Vec3::new(0.0, 0.2, 0.0),
            Quat::IDENTITY,
        );
        HandFeatures::compute(
            &joints,
            Handedness::Right,
            Vec3::ZERO,
            &FeatureParams::DEFAULT,
        )
        .unwrap()
    }

    #[test]
    fn canonical_poses_enter_exactly_their_gesture() {
        let config = RecognizerConfig::DEFAULT;
        let expected = [
            (PoseKind::Open, Some(GestureKind::OpenPalm)),
            (PoseKind::Pinch, Some(GestureKind::Pinch)),
            (PoseKind::Fist, Some(GestureKind::Grab)),
            (PoseKind::Point, Some(GestureKind::Point)),
            (PoseKind::Flat, Some(GestureKind::FlatHand)),
        ];
        for (pose, gesture) in expected {
            let f = features(pose);
            let entered: Vec<GestureKind> = ONE_HAND_PRIORITY
                .iter()
                .copied()
                .filter(|k| config.enters(*k, &f))
                .collect();
            assert_eq!(entered, gesture.into_iter().collect::<Vec<_>>(), "{pose}");
            // Entry implies hold.
            for k in entered {
                assert!(config.holds(k, &f));
            }
        }
    }

    #[test]
    fn invalid_configurations_are_refused() {
        let mut c = RecognizerConfig::DEFAULT;
        c.pinch_enter_rel = c.pinch_exit_rel;
        assert_eq!(
            c.validate().unwrap_err().field,
            "recognizers.pinch_exit_rel"
        );
        let mut c = RecognizerConfig::DEFAULT;
        c.dwell.grab.enter = MAX_DWELL_TICKS + 1;
        assert_eq!(c.validate().unwrap_err().field, "recognizers.dwell");
        let mut c = RecognizerConfig::DEFAULT;
        c.open_aperture_exit_rel = c.open_aperture_enter_rel + 0.1;
        assert!(c.validate().is_err());
        assert_eq!(RecognizerConfig::DEFAULT.validate(), Ok(()));
    }
}
