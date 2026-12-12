//! Input scripts (`specs/input-script.md`): the document and its deterministic expansion into
//! hand frames, peripheral changes and commands.
//!
//! A script replaces the hand sensor and the peripheral node in unattended runs. The
//! expansion uses only integer arithmetic for time and the canonical poses of
//! [`crate::synth_hand`] for geometry, so two expansions of the same script by the same
//! binary are identical bit by bit.

use glam::Quat;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::command::RuntimeCommand;
use crate::common::{CaseRef, Quaternion, SessionUser, Vec3};
use crate::error::{check, ContractError, Validate};
use crate::hand::{Hand, HandFrame, Handedness};
use crate::ids::Slug;
use crate::math::quat_from_contract;
use crate::peripheral::PeripheralInputs;
use crate::serde_util::{narrow, optional, ConstU32};
use crate::synth_hand::{PlacedJoints, PoseKind, PosePlacement, SynthHand};

/// `source` of every hand frame generated from a script.
pub const SCRIPT_SOURCE: &str = "sim.script";

/// Largest `t_ms` and `duration_ms`: one day.
pub const MAX_SCRIPT_MS: u32 = 86_400_000;

/// Largest number of steps of a script.
pub const MAX_STEPS: usize = 100_000;

/// Largest `operator_index` of an `open_session` step.
pub const MAX_OPERATOR_INDEX: u8 = 15;

str_enum! {
    /// How a hand keyframe is reached from the previous one.
    pub enum Interpolation {
        /// Hold the previous keyframe and jump at the keyframe time.
        Step => "step",
        /// Blend with weight `u`.
        Linear => "linear",
        /// Blend with weight `3u^2 - 2u^3`.
        Smoothstep => "smoothstep",
    }
}

impl Interpolation {
    /// Blend weight for a progress `u` in [0, 1) between two keyframes.
    #[must_use]
    pub fn weight(self, u: f64) -> f64 {
        match self {
            Interpolation::Step => 0.0,
            Interpolation::Linear => u,
            Interpolation::Smoothstep => u * u * (3.0 - 2.0 * u),
        }
    }

    /// Largest slope of [`Interpolation::weight`]: how much faster than uniform motion the
    /// blend can move. `step` has no bound (it jumps), so it reports `None`.
    #[must_use]
    pub const fn max_slope(self) -> Option<f64> {
        match self {
            Interpolation::Step => None,
            Interpolation::Linear => Some(1.0),
            Interpolation::Smoothstep => Some(1.5),
        }
    }
}

/// One step of a script, discriminated by `action`. Every step has a time `t_ms` counted
/// from the start of the script.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScriptStep {
    /// A keyframe of one hand.
    HandPose {
        /// Time of the keyframe, milliseconds.
        t_ms: u32,
        /// Which hand.
        hand: Handedness,
        /// Canonical pose.
        pose: PoseKind,
        /// Position of the palm joint, metres, table frame.
        #[serde(deserialize_with = "narrow::vec3")]
        position: Vec3,
        /// Orientation `[x, y, z, w]`; identity (palm down, fingers towards -Z) if absent.
        #[serde(
            default,
            deserialize_with = "narrow::optional_quaternion",
            skip_serializing_if = "Option::is_none"
        )]
        orientation: Option<Quaternion>,
        /// How this keyframe is reached from the previous one of the same hand.
        interpolation: Interpolation,
        /// Tracking confidence from this keyframe on; 1 if absent.
        #[serde(
            default,
            deserialize_with = "narrow::optional_unit",
            skip_serializing_if = "Option::is_none"
        )]
        confidence: Option<f32>,
    },
    /// The hand disappears until its next `hand_pose` (simulated tracking loss).
    HandRemove {
        /// Time, milliseconds.
        t_ms: u32,
        /// Which hand.
        hand: Handedness,
    },
    /// A change of the simulated peripheral; absent members keep their value.
    Peripheral {
        /// Time, milliseconds.
        t_ms: u32,
        /// Clutch pedal held down.
        #[serde(
            default,
            deserialize_with = "optional",
            skip_serializing_if = "Option::is_none"
        )]
        clutch: Option<bool>,
        /// Stop asserted.
        #[serde(
            default,
            deserialize_with = "optional",
            skip_serializing_if = "Option::is_none"
        )]
        stop: Option<bool>,
        /// Auxiliary button held down.
        #[serde(
            default,
            deserialize_with = "optional",
            skip_serializing_if = "Option::is_none"
        )]
        aux: Option<bool>,
        /// Link with the node.
        #[serde(
            default,
            deserialize_with = "optional",
            skip_serializing_if = "Option::is_none"
        )]
        connected: Option<bool>,
    },
    /// A runtime command issued at that time, with origin `script`.
    Command {
        /// Time, milliseconds.
        t_ms: u32,
        /// The command.
        command: RuntimeCommand,
    },
    /// Shortcut for `confirm_case_identity`, `set_operator` and `start_session`
    /// (see [`open_session_commands`]).
    OpenSession {
        /// Time, milliseconds.
        t_ms: u32,
        /// Position of the operator in `authorized_users`, 0..=15.
        operator_index: u8,
    },
}

impl ScriptStep {
    /// Time of the step in milliseconds from the start of the script.
    #[must_use]
    pub const fn t_ms(&self) -> u32 {
        match self {
            ScriptStep::HandPose { t_ms, .. }
            | ScriptStep::HandRemove { t_ms, .. }
            | ScriptStep::Peripheral { t_ms, .. }
            | ScriptStep::Command { t_ms, .. }
            | ScriptStep::OpenSession { t_ms, .. } => *t_ms,
        }
    }

    /// The value of the `action` member.
    #[must_use]
    pub const fn action(&self) -> &'static str {
        match self {
            ScriptStep::HandPose { .. } => "hand_pose",
            ScriptStep::HandRemove { .. } => "hand_remove",
            ScriptStep::Peripheral { .. } => "peripheral",
            ScriptStep::Command { .. } => "command",
            ScriptStep::OpenSession { .. } => "open_session",
        }
    }
}

impl Validate for ScriptStep {
    fn validate(&self) -> Result<(), ContractError> {
        check::int_range("t_ms", u64::from(self.t_ms()), 0, u64::from(MAX_SCRIPT_MS))?;
        match self {
            ScriptStep::HandPose {
                position,
                orientation,
                confidence,
                ..
            } => {
                check::vec3("position", position)?;
                if let Some(q) = orientation {
                    check::quat("orientation", q)?;
                    // `common.quaternion`: a receiver renormalises and rejects a norm below 0.5.
                    quat_from_contract(*q)
                        .map_err(|e| ContractError::new("orientation", e.to_string()))?;
                }
                match confidence {
                    Some(c) => check::unit("confidence", f64::from(*c)),
                    None => Ok(()),
                }
            }
            ScriptStep::HandRemove { .. } => Ok(()),
            ScriptStep::Peripheral {
                clutch,
                stop,
                aux,
                connected,
                ..
            } => check::ensure(
                clutch.is_some() || stop.is_some() || aux.is_some() || connected.is_some(),
                "",
                "a peripheral step must change at least one of clutch, stop, aux, connected",
            ),
            ScriptStep::Command { command, .. } => check::nested("command", command),
            ScriptStep::OpenSession { operator_index, .. } => check::int_range(
                "operator_index",
                u64::from(*operator_index),
                0,
                u64::from(MAX_OPERATOR_INDEX),
            ),
        }
    }
}

/// An input script (`input-script.schema.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputScript {
    /// Format version of the script.
    pub script_format: ConstU32<1>,
    /// Identifier of the script.
    pub name: Slug,
    /// What the script is for, at most 500 characters.
    pub description: String,
    /// Rate at which hand frames are generated, 10..=240 Hz.
    pub hand_frame_rate_hz: u16,
    /// Duration of the script in milliseconds, 1..=86400000. No step is later.
    pub duration_ms: u32,
    /// Steps in non-decreasing order of `t_ms`; steps with the same time apply in list
    /// order.
    pub steps: Vec<ScriptStep>,
}

impl Validate for InputScript {
    /// The rules of the schema and the two the schema does not express
    /// (`specs/input-script.md`, section 6): steps in non-decreasing order of `t_ms` and none
    /// later than `duration_ms`. A script that breaks any of them is rejected as a whole.
    fn validate(&self) -> Result<(), ContractError> {
        check::str_len("description", &self.description, 0, 500)?;
        check::int_range(
            "hand_frame_rate_hz",
            u64::from(self.hand_frame_rate_hz),
            10,
            240,
        )?;
        check::int_range(
            "duration_ms",
            u64::from(self.duration_ms),
            1,
            u64::from(MAX_SCRIPT_MS),
        )?;
        check::min_items("steps", self.steps.len(), 1)?;
        check::max_items("steps", self.steps.len(), MAX_STEPS)?;
        let mut previous = 0u32;
        for (i, step) in self.steps.iter().enumerate() {
            step.validate().map_err(|e| e.at(&format!("steps[{i}]")))?;
            let t_ms = step.t_ms();
            if t_ms < previous {
                return check::fail(
                    &format!("steps[{i}].t_ms"),
                    "steps must be in non-decreasing order of t_ms",
                );
            }
            if t_ms > self.duration_ms {
                return check::fail(&format!("steps[{i}].t_ms"), "is later than duration_ms");
            }
            previous = t_ms;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Time rules
// ---------------------------------------------------------------------------------------------

/// Fixed step, counted from the start of the script, at which a step with time `t_ms`
/// applies: `ceil(t_ms x tick_rate_hz / 1000)`, in exact integer arithmetic.
#[must_use]
pub fn step_tick_offset(t_ms: u32, tick_rate_hz: u32) -> u64 {
    (u64::from(t_ms) * u64::from(tick_rate_hz)).div_ceil(1000)
}

/// Fixed step, counted from the start of the script, at which hand frame `k` applies:
/// `ceil(k x tick_rate_hz / hand_frame_rate_hz)`, in exact integer arithmetic.
///
/// `hand_frame_rate_hz` must not be 0 (a validated script has at least 10).
#[must_use]
pub fn frame_tick_offset(k: u64, tick_rate_hz: u32, hand_frame_rate_hz: u16) -> u64 {
    (u128::from(k) * u128::from(tick_rate_hz))
        .div_ceil(u128::from(hand_frame_rate_hz.max(1)))
        .try_into()
        .unwrap_or(u64::MAX)
}

/// Nanoseconds from the start of the script to hand frame `k`: `k x 10^9 / hand_frame_rate_hz`
/// rounded down (the contract does not say how to round a time that is not a whole number
/// of nanoseconds; see the README).
#[must_use]
pub fn frame_time_ns(k: u64, hand_frame_rate_hz: u16) -> u64 {
    (u128::from(k) * 1_000_000_000 / u128::from(hand_frame_rate_hz.max(1)))
        .try_into()
        .unwrap_or(u64::MAX)
}

/// Number of hand frames of a script: every `k` from 0 while
/// `k x 1000 / hand_frame_rate_hz <= duration_ms`.
#[must_use]
pub fn frame_count(duration_ms: u32, hand_frame_rate_hz: u16) -> u64 {
    u64::from(duration_ms) * u64::from(hand_frame_rate_hz) / 1000 + 1
}

// ---------------------------------------------------------------------------------------------
// open_session
// ---------------------------------------------------------------------------------------------

/// Why an `open_session` step cannot be expanded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum OpenSessionError {
    /// `authorized_users` has no user at that position.
    #[error("operator_index {index} is out of range: {available} authorized user(s)")]
    NoSuchOperator {
        /// The index asked for.
        index: u8,
        /// How many users the session permit lists.
        available: usize,
    },
}

/// The three commands an `open_session` step stands for, in order: `confirm_case_identity`
/// with the identifiers of the loaded case, `set_operator` with the user at `operator_index`
/// of `authorized_users`, and `start_session`.
///
/// The runtime issues them as ordinary commands with origin `script`; if one is rejected the
/// following ones are still issued. The contract does not say what to do when there is no
/// user at that index: this function reports it and the caller decides.
pub fn open_session_commands(
    case: CaseRef,
    authorized_users: &[SessionUser],
    operator_index: u8,
) -> Result<[RuntimeCommand; 3], OpenSessionError> {
    let operator = authorized_users.get(usize::from(operator_index)).ok_or(
        OpenSessionError::NoSuchOperator {
            index: operator_index,
            available: authorized_users.len(),
        },
    )?;
    Ok([
        RuntimeCommand::ConfirmCaseIdentity(case),
        RuntimeCommand::SetOperator {
            user_id: operator.user_id.clone(),
        },
        RuntimeCommand::StartSession {},
    ])
}

// ---------------------------------------------------------------------------------------------
// Expansion
// ---------------------------------------------------------------------------------------------

/// Why a script cannot be compiled.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ScriptError {
    /// The script breaks a rule of its contract; it is rejected as a whole.
    #[error("script rejected: {0}")]
    Contract(#[from] ContractError),
    /// The tick rate is outside 1..=1000 Hz (the range of the runtime contracts).
    #[error("tick rate {0} Hz is outside 1..=1000")]
    TickRate(u32),
}

/// Something a script makes happen.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptEvent {
    /// The simulated peripheral reads this from now on. The fail-safe rule is already
    /// applied: without a link, clutch and auxiliary read released and the stop asserted.
    Peripheral(PeripheralInputs),
    /// A command to issue with origin `script`.
    Command(RuntimeCommand),
    /// An `open_session` shortcut; expand it with [`open_session_commands`].
    OpenSession {
        /// Position of the operator in `authorized_users`.
        operator_index: u8,
    },
    /// A hand-tracking frame.
    HandFrame(HandFrame),
}

/// A [`ScriptEvent`] with the fixed step at which it applies.
#[derive(Debug, Clone, PartialEq)]
pub struct TimedEvent {
    /// Fixed steps after the one at which the script started (`tick_0`).
    pub tick_offset: u64,
    /// What happens.
    pub event: ScriptEvent,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Keyframe {
    t_ms: u32,
    placement: PosePlacement,
    interpolation: Interpolation,
    confidence: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum TrackItem {
    Key(Keyframe),
    Remove { t_ms: u32 },
}

impl TrackItem {
    const fn t_ms(&self) -> u32 {
        match self {
            TrackItem::Key(key) => key.t_ms,
            TrackItem::Remove { t_ms } => *t_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct TimedStep {
    t_ms: u32,
    event: ScriptEvent,
}

const fn track_index(hand: Handedness) -> usize {
    match hand {
        Handedness::Left => 0,
        Handedness::Right => 1,
    }
}

/// A validated script prepared for expansion at a given tick rate.
///
/// Frames can be generated in any order ([`CompiledScript::hand_frame`]) or everything can be
/// walked in the order it applies ([`CompiledScript::events`]). Nothing here reads a clock:
/// the caller supplies the runtime instant of the start of the script.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledScript {
    name: Slug,
    source: Slug,
    tick_rate_hz: u32,
    hand_frame_rate_hz: u16,
    duration_ms: u32,
    /// Keyframe tracks: left, right.
    tracks: [Vec<TrackItem>; 2],
    /// Peripheral, command and open-session steps, in list order.
    steps: Vec<TimedStep>,
    final_peripheral: PeripheralInputs,
    hand: SynthHand,
}

impl CompiledScript {
    /// Validates `script` and prepares it, with the canonical hand embedded in the crate.
    pub fn new(script: &InputScript, tick_rate_hz: u32) -> Result<Self, ScriptError> {
        Self::with_hand(script, tick_rate_hz, SynthHand::embedded().clone())
    }

    /// Like [`CompiledScript::new`] with an explicit canonical hand.
    pub fn with_hand(
        script: &InputScript,
        tick_rate_hz: u32,
        hand: SynthHand,
    ) -> Result<Self, ScriptError> {
        if !(1..=1000).contains(&tick_rate_hz) {
            return Err(ScriptError::TickRate(tick_rate_hz));
        }
        script.validate()?;
        let source =
            Slug::new(SCRIPT_SOURCE).map_err(|e| ContractError::new("source", e.to_string()))?;

        let mut tracks: [Vec<TrackItem>; 2] = [Vec::new(), Vec::new()];
        let mut steps = Vec::new();
        // What the script has asked of each input so far; absent members keep their value.
        let mut commanded = PeripheralInputs::INITIAL;
        for (i, step) in script.steps.iter().enumerate() {
            match step {
                ScriptStep::HandPose {
                    t_ms,
                    hand,
                    pose,
                    position,
                    orientation,
                    interpolation,
                    confidence,
                } => {
                    let orientation = match orientation {
                        // Validated above; the error path is kept instead of a panic.
                        Some(q) => quat_from_contract(*q).map_err(|e| {
                            ContractError::new(format!("steps[{i}].orientation"), e.to_string())
                        })?,
                        None => Quat::IDENTITY,
                    };
                    let key = Keyframe {
                        t_ms: *t_ms,
                        placement: PosePlacement {
                            kind: *pose,
                            position: glam::Vec3::from_array(*position),
                            orientation,
                        },
                        interpolation: *interpolation,
                        confidence: confidence.unwrap_or(1.0),
                    };
                    let track = &mut tracks[track_index(*hand)];
                    match track.last_mut() {
                        // Two keyframes of a hand at the same time: the last one wins.
                        Some(TrackItem::Key(last)) if last.t_ms == *t_ms => *last = key,
                        _ => track.push(TrackItem::Key(key)),
                    }
                }
                ScriptStep::HandRemove { t_ms, hand } => {
                    tracks[track_index(*hand)].push(TrackItem::Remove { t_ms: *t_ms });
                }
                ScriptStep::Peripheral {
                    t_ms,
                    clutch,
                    stop,
                    aux,
                    connected,
                } => {
                    commanded = PeripheralInputs {
                        connected: connected.unwrap_or(commanded.connected),
                        clutch_pressed: clutch.unwrap_or(commanded.clutch_pressed),
                        stop_asserted: stop.unwrap_or(commanded.stop_asserted),
                        aux_pressed: aux.unwrap_or(commanded.aux_pressed),
                    };
                    steps.push(TimedStep {
                        t_ms: *t_ms,
                        event: ScriptEvent::Peripheral(commanded.fail_safe()),
                    });
                }
                ScriptStep::Command { t_ms, command } => {
                    steps.push(TimedStep {
                        t_ms: *t_ms,
                        event: ScriptEvent::Command(command.clone()),
                    });
                }
                ScriptStep::OpenSession {
                    t_ms,
                    operator_index,
                } => steps.push(TimedStep {
                    t_ms: *t_ms,
                    event: ScriptEvent::OpenSession {
                        operator_index: *operator_index,
                    },
                }),
            }
        }
        Ok(Self {
            name: script.name.clone(),
            source,
            tick_rate_hz,
            hand_frame_rate_hz: script.hand_frame_rate_hz,
            duration_ms: script.duration_ms,
            tracks,
            steps,
            final_peripheral: commanded.fail_safe(),
            hand,
        })
    }

    /// Name of the script.
    #[must_use]
    pub fn name(&self) -> &Slug {
        &self.name
    }

    /// Tick rate the script was compiled for.
    #[must_use]
    pub const fn tick_rate_hz(&self) -> u32 {
        self.tick_rate_hz
    }

    /// Rate of the hand frames.
    #[must_use]
    pub const fn hand_frame_rate_hz(&self) -> u16 {
        self.hand_frame_rate_hz
    }

    /// Duration of the script in milliseconds.
    #[must_use]
    pub const fn duration_ms(&self) -> u32 {
        self.duration_ms
    }

    /// Number of hand frames the script generates (`frame_id` 0 to this minus one).
    #[must_use]
    pub fn frame_count(&self) -> u64 {
        frame_count(self.duration_ms, self.hand_frame_rate_hz)
    }

    /// Fixed step, counted from `tick_0`, at which hand frame `k` applies.
    #[must_use]
    pub fn frame_tick_offset(&self, k: u64) -> u64 {
        frame_tick_offset(k, self.tick_rate_hz, self.hand_frame_rate_hz)
    }

    /// Fixed step, counted from `tick_0`, of the end of the script (`duration_ms`). Every
    /// event applies at or before it.
    #[must_use]
    pub fn end_tick_offset(&self) -> u64 {
        step_tick_offset(self.duration_ms, self.tick_rate_hz)
    }

    /// State the simulated peripheral is left in when the script ends (it keeps its last
    /// state). A well-formed script ends with the clutch released.
    #[must_use]
    pub const fn final_peripheral(&self) -> PeripheralInputs {
        self.final_peripheral
    }

    fn joints_at(&self, handedness: Handedness, k: u64) -> Option<(PlacedJoints, f32)> {
        let track = &self.tracks[track_index(handedness)];
        let rate = u64::from(self.hand_frame_rate_hz);
        // Times are compared as integers in units of 1/rate ms: frame k is at k x 1000 and a
        // keyframe at t_ms x rate.
        let now = k * 1000;
        let passed = track.partition_point(|item| u64::from(item.t_ms()) * rate <= now);
        let TrackItem::Key(a) = track[..passed].last()? else {
            return None;
        };
        let hold = || {
            self.hand.pose_joints(
                a.placement.kind,
                handedness,
                a.placement.position,
                a.placement.orientation,
            )
        };
        let joints = match track.get(passed) {
            Some(TrackItem::Key(b)) if b.interpolation != Interpolation::Step => {
                let elapsed = now - u64::from(a.t_ms) * rate;
                if elapsed == 0 {
                    hold()
                } else {
                    // `b` is later than `now`, so the span is positive and u is in (0, 1).
                    let span = u64::from(b.t_ms - a.t_ms) * rate;
                    // Both integers are far below 2^53: the conversions are exact.
                    let u = elapsed as f64 / span as f64;
                    self.hand.interpolate_f64(
                        handedness,
                        &a.placement,
                        &b.placement,
                        b.interpolation.weight(u),
                    )
                }
            }
            _ => hold(),
        };
        Some((joints, a.confidence))
    }

    /// The hands present at frame `k`, `left` before `right`. Empty beyond the last frame.
    #[must_use]
    pub fn hands_at_frame(&self, k: u64) -> Vec<Hand> {
        if k >= self.frame_count() {
            return Vec::new();
        }
        Handedness::ALL
            .iter()
            .filter_map(|&handedness| {
                self.joints_at(handedness, k)
                    .map(|(joints, confidence)| Hand::from_vec3(handedness, confidence, &joints))
            })
            .collect()
    }

    /// Hand frame `k`, or `None` beyond the last one. `t0_ns` is the runtime instant of the
    /// start of the script; the frame carries `frame_id` = `k`, `source` = `sim.script` and
    /// `t_capture_ns` = `t0_ns` + the time of the frame.
    #[must_use]
    pub fn hand_frame(&self, k: u64, t0_ns: u64) -> Option<HandFrame> {
        if k >= self.frame_count() {
            return None;
        }
        Some(HandFrame {
            frame_id: k,
            t_capture_ns: t0_ns.saturating_add(frame_time_ns(k, self.hand_frame_rate_hz)),
            source: self.source.clone(),
            hands: self.hands_at_frame(k),
        })
    }

    /// Everything the script makes happen, in the order it applies.
    ///
    /// Events are ordered by script time, which also orders them by fixed step. A step and
    /// a hand frame at exactly the same time come out step first, so a change is in force
    /// when the frame of that instant is processed; steps with the same time keep their list
    /// order.
    #[must_use]
    pub fn events(&self, t0_ns: u64) -> ScriptEvents<'_> {
        ScriptEvents {
            script: self,
            t0_ns,
            next_step: 0,
            next_frame: 0,
        }
    }
}

/// Iterator over the events of a [`CompiledScript`]; see [`CompiledScript::events`].
#[derive(Debug, Clone)]
pub struct ScriptEvents<'a> {
    script: &'a CompiledScript,
    t0_ns: u64,
    next_step: usize,
    next_frame: u64,
}

impl Iterator for ScriptEvents<'_> {
    type Item = TimedEvent;

    fn next(&mut self) -> Option<TimedEvent> {
        let script = self.script;
        let step = script.steps.get(self.next_step);
        let frame_pending = self.next_frame < script.frame_count();
        let rate = u64::from(script.hand_frame_rate_hz);
        let step_first = match step {
            // Same units as in `joints_at`: 1/rate ms.
            Some(step) => !frame_pending || u64::from(step.t_ms) * rate <= self.next_frame * 1000,
            None => false,
        };
        if step_first {
            let step = step?;
            self.next_step += 1;
            return Some(TimedEvent {
                tick_offset: step_tick_offset(step.t_ms, script.tick_rate_hz),
                event: step.event.clone(),
            });
        }
        let k = self.next_frame;
        let frame = script.hand_frame(k, self.t0_ns)?;
        self.next_frame += 1;
        Some(TimedEvent {
            tick_offset: script.frame_tick_offset(k),
            event: ScriptEvent::HandFrame(frame),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hand::HandJoint;
    use serde_json::json;

    fn script(value: serde_json::Value) -> InputScript {
        serde_json::from_value(value).unwrap()
    }

    fn base(steps: serde_json::Value) -> serde_json::Value {
        json!({
            "script_format": 1, "name": "unit-test", "description": "",
            "hand_frame_rate_hz": 60, "duration_ms": 1000, "steps": steps,
        })
    }

    fn pose(
        t_ms: u32,
        hand: &str,
        pose: &str,
        position: [f32; 3],
        interpolation: &str,
    ) -> serde_json::Value {
        json!({"t_ms": t_ms, "action": "hand_pose", "hand": hand, "pose": pose,
               "position": position, "interpolation": interpolation})
    }

    fn compile(value: serde_json::Value) -> CompiledScript {
        CompiledScript::new(&script(value), 120).unwrap()
    }

    fn palm(script: &CompiledScript, hand: Handedness, k: u64) -> Option<glam::Vec3> {
        script
            .hands_at_frame(k)
            .iter()
            .find(|h| h.handedness == hand)
            .map(|h| h.joint(HandJoint::Palm))
    }

    #[test]
    fn time_rules_use_exact_integer_arithmetic() {
        // ceil(t_ms x rate / 1000)
        assert_eq!(step_tick_offset(0, 120), 0);
        assert_eq!(step_tick_offset(1, 120), 1);
        assert_eq!(step_tick_offset(8, 120), 1);
        assert_eq!(step_tick_offset(9, 120), 2);
        assert_eq!(step_tick_offset(25, 120), 3);
        assert_eq!(step_tick_offset(1000, 120), 120);
        assert_eq!(step_tick_offset(MAX_SCRIPT_MS, 1000), 86_400_000);
        // ceil(k x tick_rate / frame_rate)
        assert_eq!(frame_tick_offset(0, 120, 60), 0);
        assert_eq!(frame_tick_offset(1, 120, 60), 2);
        assert_eq!(frame_tick_offset(1, 120, 90), 2);
        assert_eq!(frame_tick_offset(3, 120, 90), 4);
        assert_eq!(frame_tick_offset(1, 120, 240), 1);
        assert_eq!(frame_tick_offset(2, 120, 240), 1);
        assert_eq!(frame_tick_offset(3, 120, 240), 2);
        // k x 1000 / rate <= duration
        assert_eq!(frame_count(1000, 60), 61);
        assert_eq!(frame_count(1, 60), 1);
        assert_eq!(frame_count(16, 60), 1);
        assert_eq!(frame_count(17, 60), 2);
        assert_eq!(frame_count(100, 30), 4);
        assert_eq!(frame_count(MAX_SCRIPT_MS, 240), 20_736_001);
        assert_eq!(frame_time_ns(0, 60), 0);
        assert_eq!(frame_time_ns(1, 60), 16_666_666);
        assert_eq!(frame_time_ns(3, 60), 50_000_000);
        assert_eq!(frame_time_ns(60, 60), 1_000_000_000);
        // A 30 Hz frame never lands between ticks at 120 Hz; a 90 Hz one sometimes does.
        for k in 0..1000u64 {
            assert_eq!(frame_tick_offset(k, 120, 30), k * 4);
            let exact = (k as f64) * 120.0 / 90.0;
            assert_eq!(
                frame_tick_offset(k, 120, 90),
                exact.ceil() as u64,
                "k = {k}"
            );
        }
    }

    #[test]
    fn interpolation_weights() {
        for u in [0.0, 0.25, 0.5, 0.75, 1.0] {
            assert_eq!(Interpolation::Step.weight(u), 0.0);
            assert_eq!(Interpolation::Linear.weight(u), u);
            let s = Interpolation::Smoothstep.weight(u);
            assert!((s - (3.0 * u * u - 2.0 * u * u * u)).abs() < 1e-15);
        }
        assert_eq!(Interpolation::Smoothstep.weight(0.5), 0.5);
        // The slope bound holds on a fine grid.
        let n = 10_000;
        for kind in [Interpolation::Linear, Interpolation::Smoothstep] {
            let bound = kind.max_slope().unwrap();
            for i in 0..n {
                let (u0, u1) = (f64::from(i) / f64::from(n), f64::from(i + 1) / f64::from(n));
                let slope = (kind.weight(u1) - kind.weight(u0)) * f64::from(n);
                assert!(slope <= bound + 1e-9, "{kind} at {u0}: {slope}");
                assert!(slope >= 0.0, "{kind} must not go backwards");
            }
        }
        assert_eq!(Interpolation::Step.max_slope(), None);
    }

    #[test]
    fn document_rules() {
        let good = base(json!([pose(0, "right", "open", [0.0, 0.2, 0.0], "step")]));
        script(good.clone()).validate().unwrap();
        let check = |edit: &dyn Fn(&mut serde_json::Value)| {
            let mut doc = good.clone();
            edit(&mut doc);
            serde_json::from_value::<InputScript>(doc)
                .map_err(|e| e.to_string())
                .and_then(|s| s.validate().map_err(|e| e.to_string()))
        };
        assert!(check(&|d| d["hand_frame_rate_hz"] = json!(9)).is_err());
        assert!(check(&|d| d["hand_frame_rate_hz"] = json!(241)).is_err());
        assert!(check(&|d| d["duration_ms"] = json!(0)).is_err());
        assert!(check(&|d| d["duration_ms"] = json!(86_400_001)).is_err());
        assert!(check(&|d| d["steps"] = json!([])).is_err());
        assert!(check(&|d| d["script_format"] = json!(2)).is_err());
        assert!(check(&|d| d["name"] = json!("Has Space")).is_err());
        assert!(check(&|d| d["description"] = json!("x".repeat(501))).is_err());
        assert!(check(&|d| d["extra"] = json!(1)).is_err());
        assert!(check(&|d| d["steps"][0]["t_ms"] = json!(-1)).is_err());
        assert!(check(&|d| d["steps"][0]["t_ms"] = json!(1.5)).is_err());
        assert!(check(&|d| d["steps"][0]["action"] = json!("teleport")).is_err());
        assert!(check(&|d| d["steps"][0]["pose"] = json!("wave")).is_err());
        assert!(check(&|d| d["steps"][0]["hand"] = json!("both")).is_err());
        assert!(check(&|d| d["steps"][0]["interpolation"] = json!("cubic")).is_err());
        assert!(check(&|d| d["steps"][0]["position"] = json!([0.0, 2.0e6, 0.0])).is_err());
        assert!(check(&|d| d["steps"][0]["confidence"] = json!(1.5)).is_err());
        assert!(check(&|d| d["steps"][0]["confidence"] = json!(null)).is_err());
        assert!(check(&|d| d["steps"][0]["orientation"] = json!([0.0, 0.0, 0.0, 2.0])).is_err());
        // A quaternion the schema accepts but that cannot be normalised.
        assert!(check(&|d| d["steps"][0]["orientation"] = json!([0.0, 0.0, 0.0, 0.0])).is_err());
        assert!(check(&|d| d["steps"][0]["orientation"] = json!([0.0, 0.0, 0.0, 0.999])).is_ok());
        assert!(check(&|d| d["steps"][0]["stop"] = json!(true)).is_err());
        assert!(check(&|d| d["steps"] = json!([{"t_ms": 0, "action": "peripheral"}])).is_err());
        assert!(
            check(&|d| d["steps"] = json!([{"t_ms": 0, "action": "peripheral", "aux": true}]))
                .is_ok()
        );
        assert!(check(
            &|d| d["steps"] = json!([{"t_ms": 0, "action": "open_session", "operator_index": 16}])
        )
        .is_err());
        assert!(check(
            &|d| d["steps"] = json!([{"t_ms": 0, "action": "open_session", "operator_index": 15}])
        )
        .is_ok());
        assert!(
            check(&|d| d["steps"] = json!([{"t_ms": 0, "action": "command",
            "command": {"name": "set_tool", "params": {"tool": "laser"}}}]))
            .is_err()
        );
        assert!(
            check(&|d| d["steps"] = json!([{"t_ms": 0, "action": "command",
            "command": {"name": "end_session", "params": {}}}]))
            .is_ok()
        );
    }

    #[test]
    fn a_script_out_of_order_or_past_its_end_is_rejected_whole() {
        let unordered = base(json!([
            pose(500, "right", "open", [0.0, 0.2, 0.0], "step"),
            pose(499, "right", "pinch", [0.0, 0.2, 0.0], "linear"),
        ]));
        let error = script(unordered.clone()).validate().unwrap_err();
        assert_eq!(error.path, "steps[1].t_ms");
        assert!(matches!(
            CompiledScript::new(&script(unordered), 120),
            Err(ScriptError::Contract(e)) if e.path == "steps[1].t_ms"
        ));
        let late = base(json!([pose(
            1001,
            "right",
            "open",
            [0.0, 0.2, 0.0],
            "step"
        )]));
        assert_eq!(script(late).validate().unwrap_err().path, "steps[0].t_ms");
        // Equal times and a step exactly at the end are fine.
        let edge = base(json!([
            pose(1000, "right", "open", [0.0, 0.2, 0.0], "step"),
            {"t_ms": 1000, "action": "peripheral", "clutch": false},
        ]));
        script(edge).validate().unwrap();
        let good = script(base(json!([pose(
            0,
            "right",
            "open",
            [0.0, 0.2, 0.0],
            "step"
        )])));
        assert_eq!(
            CompiledScript::new(&good, 0).unwrap_err(),
            ScriptError::TickRate(0)
        );
        assert_eq!(
            CompiledScript::new(&good, 1001).unwrap_err(),
            ScriptError::TickRate(1001)
        );
        assert!(CompiledScript::new(&good, 1000).is_ok());
    }

    #[test]
    fn hands_appear_hold_and_disappear() {
        let compiled = compile(base(json!([
            pose(100, "right", "open", [0.1, 0.2, 0.0], "linear"),
            pose(300, "left", "fist", [-0.1, 0.2, 0.0], "step"),
            {"t_ms": 500, "action": "hand_remove", "hand": "right"},
            pose(700, "right", "pinch", [0.2, 0.2, 0.0], "linear"),
        ])));
        assert_eq!(compiled.frame_count(), 61);
        // Frame k is at k x 16.67 ms. 100 ms is exactly frame 6; 500 ms is frame 30.
        assert!(
            compiled.hands_at_frame(5).is_empty(),
            "absent before the first keyframe"
        );
        assert_eq!(
            compiled.hands_at_frame(6).len(),
            1,
            "present at its keyframe time"
        );
        assert_eq!(
            palm(&compiled, Handedness::Right, 6),
            Some(glam::Vec3::new(0.1, 0.2, 0.0))
        );
        // Left appears at 300 ms = frame 18; both listed left first.
        assert_eq!(compiled.hands_at_frame(17).len(), 1);
        let both = compiled.hands_at_frame(18);
        assert_eq!(both.len(), 2);
        assert_eq!(both[0].handedness, Handedness::Left);
        assert_eq!(both[1].handedness, Handedness::Right);
        // Right holds its only keyframe until it is removed at frame 30.
        assert_eq!(
            palm(&compiled, Handedness::Right, 29),
            Some(glam::Vec3::new(0.1, 0.2, 0.0))
        );
        assert_eq!(palm(&compiled, Handedness::Right, 30), None);
        assert_eq!(palm(&compiled, Handedness::Right, 41), None);
        // The first keyframe after a removal appears at its time; its interpolation is unused,
        // so there is no blend from the pose before the removal.
        assert_eq!(
            palm(&compiled, Handedness::Right, 42),
            Some(glam::Vec3::new(0.2, 0.2, 0.0))
        );
        // After the last keyframe a hand holds until the end.
        assert_eq!(
            palm(&compiled, Handedness::Left, 60),
            Some(glam::Vec3::new(-0.1, 0.2, 0.0))
        );
        assert_eq!(
            palm(&compiled, Handedness::Right, 60),
            Some(glam::Vec3::new(0.2, 0.2, 0.0))
        );
        assert!(compiled.hand_frame(61, 0).is_none());
        assert!(compiled.hands_at_frame(61).is_empty());
        // The frames conform to the hand-frame contract.
        for k in 0..compiled.frame_count() {
            compiled.hand_frame(k, 5_000).unwrap().validate().unwrap();
        }
    }

    #[test]
    fn keyframe_poses_match_the_canonical_hand() {
        let q = [0.0f32, 0.707_106_77, 0.0, 0.707_106_77];
        let compiled = compile(base(json!([
            {"t_ms": 0, "action": "hand_pose", "hand": "left", "pose": "point",
             "position": [0.05, 0.3, -0.1], "orientation": q, "interpolation": "step",
             "confidence": 0.5},
            {"t_ms": 500, "action": "hand_pose", "hand": "left", "pose": "flat",
             "position": [0.0, 0.3, 0.0], "interpolation": "smoothstep"},
        ])));
        let synth = SynthHand::embedded();
        let at_a = compiled.hands_at_frame(0);
        let expected = synth.pose_joints(
            PoseKind::Point,
            Handedness::Left,
            glam::Vec3::new(0.05, 0.3, -0.1),
            quat_from_contract(q).unwrap(),
        );
        assert_eq!(at_a[0].joints_vec3(), expected);
        assert_eq!(at_a[0].confidence, 0.5);
        // Confidence is not interpolated: it changes at the keyframe (frame 30 = 500 ms).
        assert_eq!(compiled.hands_at_frame(29)[0].confidence, 0.5);
        let at_b = compiled.hands_at_frame(30);
        assert_eq!(at_b[0].confidence, 1.0);
        let expected = synth.pose_joints(
            PoseKind::Flat,
            Handedness::Left,
            glam::Vec3::new(0.0, 0.3, 0.0),
            Quat::IDENTITY,
        );
        assert_eq!(at_b[0].joints_vec3(), expected);
        // Half way of a smoothstep the weight is exactly one half.
        let half = compiled.hands_at_frame(15)[0].joints_vec3();
        let a = PosePlacement {
            kind: PoseKind::Point,
            position: glam::Vec3::new(0.05, 0.3, -0.1),
            orientation: quat_from_contract(q).unwrap(),
        };
        let b = PosePlacement {
            kind: PoseKind::Flat,
            position: glam::Vec3::new(0.0, 0.3, 0.0),
            orientation: Quat::IDENTITY,
        };
        assert_eq!(half, synth.interpolate_f64(Handedness::Left, &a, &b, 0.5));
    }

    #[test]
    fn step_interpolation_jumps_and_linear_blends() {
        let compiled = compile(base(json!([
            pose(0, "right", "open", [0.0, 0.2, 0.0], "step"),
            pose(500, "right", "open", [0.3, 0.2, 0.0], "step"),
            pose(1000, "right", "open", [0.0, 0.2, 0.0], "linear"),
        ])));
        // `step`: the first keyframe is held until the second one.
        for k in 0..30 {
            assert_eq!(
                palm(&compiled, Handedness::Right, k),
                Some(glam::Vec3::new(0.0, 0.2, 0.0))
            );
        }
        assert_eq!(
            palm(&compiled, Handedness::Right, 30),
            Some(glam::Vec3::new(0.3, 0.2, 0.0))
        );
        // `linear`: at 750 ms (frame 45) the palm is half way back.
        let mid = palm(&compiled, Handedness::Right, 45).unwrap();
        assert!(
            (mid - glam::Vec3::new(0.15, 0.2, 0.0)).length() < 1e-7,
            "{mid}"
        );
        assert_eq!(
            palm(&compiled, Handedness::Right, 60),
            Some(glam::Vec3::new(0.0, 0.2, 0.0))
        );
    }

    #[test]
    fn same_time_keyframes_and_removals_follow_list_order() {
        // Two keyframes at the same time: the last one wins, also as interpolation target.
        let compiled = compile(base(json!([
            pose(0, "right", "open", [0.0, 0.2, 0.0], "step"),
            pose(500, "right", "open", [0.5, 0.2, 0.0], "step"),
            pose(500, "right", "open", [0.1, 0.2, 0.0], "linear"),
        ])));
        let mid = palm(&compiled, Handedness::Right, 15).unwrap();
        assert!(
            (mid.x - 0.05).abs() < 1e-7,
            "blends towards the last keyframe: {mid}"
        );
        assert_eq!(
            palm(&compiled, Handedness::Right, 30),
            Some(glam::Vec3::new(0.1, 0.2, 0.0))
        );

        // Pose then removal at the same time: absent from that time on.
        let compiled = compile(base(json!([
            pose(0, "right", "open", [0.0, 0.2, 0.0], "step"),
            pose(500, "right", "open", [0.1, 0.2, 0.0], "linear"),
            {"t_ms": 500, "action": "hand_remove", "hand": "right"},
        ])));
        assert!(palm(&compiled, Handedness::Right, 29).is_some());
        assert_eq!(palm(&compiled, Handedness::Right, 30), None);
        // Removal then pose at the same time: present with the new pose.
        let compiled = compile(base(json!([
            pose(0, "right", "open", [0.0, 0.2, 0.0], "step"),
            {"t_ms": 500, "action": "hand_remove", "hand": "right"},
            pose(500, "right", "fist", [0.1, 0.2, 0.0], "linear"),
        ])));
        assert_eq!(
            palm(&compiled, Handedness::Right, 29),
            Some(glam::Vec3::new(0.0, 0.2, 0.0))
        );
        assert_eq!(
            palm(&compiled, Handedness::Right, 30),
            Some(glam::Vec3::new(0.1, 0.2, 0.0))
        );
        // Removing a hand that is not there is harmless.
        let compiled = compile(base(
            json!([{"t_ms": 0, "action": "hand_remove", "hand": "left"}]),
        ));
        assert!(compiled.hands_at_frame(0).is_empty());
    }

    #[test]
    fn peripheral_changes_accumulate_and_respect_the_fail_safe_rule() {
        let compiled = compile(base(json!([
            {"t_ms": 0, "action": "peripheral", "clutch": true},
            {"t_ms": 100, "action": "peripheral", "aux": true},
            {"t_ms": 200, "action": "peripheral", "connected": false},
            {"t_ms": 300, "action": "peripheral", "connected": true, "aux": false},
            {"t_ms": 400, "action": "peripheral", "stop": true, "clutch": false},
        ])));
        let states: Vec<PeripheralInputs> = compiled
            .events(0)
            .filter_map(|e| match e.event {
                ScriptEvent::Peripheral(inputs) => Some(inputs),
                _ => None,
            })
            .collect();
        let state = |connected, clutch_pressed, stop_asserted, aux_pressed| PeripheralInputs {
            connected,
            clutch_pressed,
            stop_asserted,
            aux_pressed,
        };
        assert_eq!(
            states,
            [
                state(true, true, false, false),
                state(true, true, false, true),
                // Link lost: everything reads released and the stop asserted.
                PeripheralInputs::DISCONNECTED,
                // Link back: members the script did not name keep what it last asked for.
                state(true, true, false, false),
                state(true, false, true, false),
            ]
        );
        for inputs in &states {
            inputs.validate().unwrap();
        }
        assert_eq!(compiled.final_peripheral(), state(true, false, true, false));
        // Without peripheral steps the peripheral stays in its initial state.
        let quiet = compile(base(json!([pose(
            0,
            "right",
            "open",
            [0.0, 0.2, 0.0],
            "step"
        )])));
        assert_eq!(quiet.final_peripheral(), PeripheralInputs::INITIAL);
    }

    #[test]
    fn events_come_out_in_script_time_order() {
        let compiled = CompiledScript::new(
            &script(json!({
                "script_format": 1, "name": "order", "description": "",
                "hand_frame_rate_hz": 240, "duration_ms": 20,
                "steps": [
                    {"t_ms": 0, "action": "open_session", "operator_index": 2},
                    {"t_ms": 5, "action": "peripheral", "clutch": true},
                    {"t_ms": 5, "action": "command", "command": {"name": "undo", "params": {}}},
                    {"t_ms": 20, "action": "peripheral", "clutch": false},
                ],
            })),
            120,
        )
        .unwrap();
        // Frames at 0, 4.17, 8.33, 12.5, 16.67 ms (k x 1000 / 240 <= 20).
        assert_eq!(compiled.frame_count(), 5);
        let summary: Vec<(u64, String)> = compiled
            .events(1_000)
            .map(|e| {
                let what = match &e.event {
                    ScriptEvent::OpenSession { operator_index } => format!("open {operator_index}"),
                    ScriptEvent::Peripheral(p) => format!("clutch {}", p.clutch_pressed),
                    ScriptEvent::Command(c) => format!("command {}", c.name()),
                    ScriptEvent::HandFrame(f) => {
                        format!("frame {} @{}", f.frame_id, f.t_capture_ns)
                    }
                };
                (e.tick_offset, what)
            })
            .collect();
        let expected = [
            (0, "open 2"), // a step at the time of a frame goes first
            (0, "frame 0 @1000"),
            (1, "frame 1 @4167666"), // 4.17 ms is before the steps at 5 ms, same tick
            (1, "clutch true"),
            (1, "command undo"), // same time: list order
            (1, "frame 2 @8334333"),
            (2, "frame 3 @12501000"),
            (2, "frame 4 @16667666"),
            (3, "clutch false"),
        ];
        let expected: Vec<(u64, String)> = expected
            .iter()
            .map(|(tick, what)| (*tick, (*what).to_owned()))
            .collect();
        assert_eq!(summary, expected);
        assert_eq!(compiled.end_tick_offset(), 3);
        assert_eq!(compiled.name().as_str(), "order");
        assert_eq!(
            (
                compiled.tick_rate_hz(),
                compiled.hand_frame_rate_hz(),
                compiled.duration_ms()
            ),
            (120, 240, 20)
        );
    }

    #[test]
    fn open_session_expands_to_three_commands() {
        use crate::common::SessionRole;
        use crate::ids::UserId;
        let case = CaseRef {
            case_id: crate::ids::CaseId::parse("11111111-2222-4333-8444-555555555555").unwrap(),
            case_version: 3,
            manifest_sha256: crate::crypto::Sha256Hex::ZERO,
        };
        let users = [
            SessionUser {
                user_id: UserId::new("user-a").unwrap(),
                role: SessionRole::ALL[0],
            },
            SessionUser {
                user_id: UserId::new("user-b").unwrap(),
                role: SessionRole::ALL[0],
            },
        ];
        let commands = open_session_commands(case, &users, 1).unwrap();
        assert_eq!(commands[0], RuntimeCommand::ConfirmCaseIdentity(case));
        assert_eq!(
            commands[1],
            RuntimeCommand::SetOperator {
                user_id: UserId::new("user-b").unwrap()
            }
        );
        assert_eq!(commands[2], RuntimeCommand::StartSession {});
        for command in &commands {
            command.validate().unwrap();
        }
        assert_eq!(
            open_session_commands(case, &users, 2),
            Err(OpenSessionError::NoSuchOperator {
                index: 2,
                available: 2
            })
        );
        assert!(open_session_commands(case, &[], 0).is_err());
    }
}
