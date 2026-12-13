//! Arming of the destructive tools: nothing destructive without arming, short and long presses
//! of the auxiliary pedal exactly at the threshold, and every disarm cause.

mod common;

use common::*;
use starkpel_core::common::{ArmingCause, DestructiveTool, Tool, ToolArming};
use starkpel_core::hand::Handedness;
use starkpel_core::synth_hand::PoseKind;
use starkpel_gesture::{Action, ActionEndReason, ArmError, GestureConfig, RuntimeGate, StepOutput};

const R: Handedness = Handedness::Right;

fn arming_changes(actions: &[Action]) -> Vec<ToolArming> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Arming(change) => Some(*change),
            _ => None,
        })
        .collect()
}

fn armed(tool: Tool) -> Session {
    let mut s = Session::with_defaults();
    s.set_tool(tool);
    // Arming needs a step that saw the peripheral connected (fail-safe initial state).
    s.absent(1);
    let out = s
        .engine
        .arm(tool.as_destructive().unwrap(), ArmingCause::AuxLongPress)
        .unwrap();
    assert_eq!(arming_changes(&out.actions).len(), 1);
    s.command(out);
    s
}

#[test]
fn unarmed_destructive_tools_do_nothing() {
    for (tool, pose) in [
        (Tool::Resect, PoseKind::Pinch),
        (Tool::Incise, PoseKind::Flat),
    ] {
        let mut s = Session::with_defaults();
        s.set_tool(tool);
        s.peripheral = CLUTCH;
        s.form(pose, R, RIGHT_PALM, 40);
        s.drag(
            pose,
            R,
            RIGHT_PALM,
            RIGHT_PALM + glam::Vec3::X * 0.03,
            30,
            10,
        );
        assert!(
            s.events().iter().any(|e| e.acting),
            "{tool}: gestures act-enabled"
        );
        assert!(!s.actions().iter().any(Action::is_destructive), "{tool}");
        // Armed but with a risk event pending: still nothing.
        let mut s = armed(tool);
        s.peripheral = CLUTCH;
        s.gate = RuntimeGate {
            risk_pending: true,
            ..RuntimeGate::OPEN
        };
        s.form(pose, R, RIGHT_PALM, 40);
        assert!(!s.actions().iter().any(Action::is_destructive), "{tool}");
    }
}

/// Presses the auxiliary pedal for `pressed` consecutive steps, then releases it; returns the
/// tick of the first pressed step and the outputs.
fn press_aux(s: &mut Session, pressed: u64) -> (u64, StepOutput) {
    s.peripheral.aux_pressed = false;
    s.absent(3);
    s.peripheral.aux_pressed = true;
    let first = s.tick + 1;
    let mut all = s.absent(pressed as u32);
    s.peripheral.aux_pressed = false;
    merge(&mut all, s.absent(3));
    (first, all)
}

#[test]
fn short_and_long_presses_are_split_exactly_at_the_threshold() {
    let n = GestureConfig::default().interaction.aux_long_press_ticks();
    assert_eq!(n, 72);
    // Pressed during n steps (t0 .. t0+n-1), released at t0+n: short.
    let mut s = Session::with_defaults();
    s.set_tool(Tool::Resect);
    let (t0, out) = press_aux(&mut s, n);
    assert_eq!(
        out.actions,
        vec![Action::NextTool {
            current: Tool::Resect,
            next: Tool::Incise
        }]
    );
    let release_tick = s
        .log
        .iter()
        .position(|o| !o.actions.is_empty())
        .map(|i| i as u64)
        .unwrap();
    // The log has one entry per step plus one for `set_tool` at the start.
    assert_eq!(release_tick, t0 + n);
    // Still pressed at t0+n: long, reported at that step, nothing at the release.
    let mut s = Session::with_defaults();
    s.set_tool(Tool::Resect);
    let (t0, out) = press_aux(&mut s, n + 1);
    assert_eq!(
        out.actions,
        vec![Action::ArmActiveTool {
            tool: DestructiveTool::Resect
        }]
    );
    let long_tick = s
        .log
        .iter()
        .position(|o| !o.actions.is_empty())
        .map(|i| i as u64)
        .unwrap();
    assert_eq!(long_tick, t0 + n);
    // A long press with a non-destructive tool, or with the tool armed, requests nothing.
    let mut s = Session::with_defaults();
    assert!(press_aux(&mut s, n + 10).1.actions.is_empty());
    let mut s = armed(Tool::Incise);
    assert!(press_aux(&mut s, n + 10).1.actions.is_empty());
    // A press interrupted by the stop is cancelled, and the pedal must be released first.
    let mut s = Session::with_defaults();
    s.set_tool(Tool::Resect);
    s.peripheral.aux_pressed = true;
    s.absent(10);
    s.peripheral.stop_asserted = true;
    s.absent(1);
    s.peripheral.stop_asserted = false;
    let out = s.absent(100);
    assert!(!out
        .actions
        .iter()
        .any(|a| matches!(a, Action::ArmActiveTool { .. })));
    s.peripheral.aux_pressed = false;
    let out = s.absent(1);
    assert!(out.actions.is_empty());
    // The clutch is irrelevant to the pedal.
    let mut s = Session::with_defaults();
    s.set_tool(Tool::Incise);
    s.peripheral.clutch_pressed = true;
    let (_, out) = press_aux(&mut s, 5);
    assert!(out.actions.contains(&Action::NextTool {
        current: Tool::Incise,
        next: Tool::Navigate
    }));
}

#[test]
fn arming_requires_the_active_tool_and_a_ready_peripheral() {
    let mut s = Session::with_defaults();
    s.set_tool(Tool::Resect);
    assert_eq!(
        s.engine
            .arm(DestructiveTool::Incise, ArmingCause::Command)
            .unwrap_err(),
        ArmError::NotActiveTool
    );
    s.peripheral.stop_asserted = true;
    s.absent(1);
    assert_eq!(
        s.engine
            .arm(DestructiveTool::Resect, ArmingCause::Command)
            .unwrap_err(),
        ArmError::PeripheralNotReady
    );
    s.peripheral.stop_asserted = false;
    s.absent(1);
    let out = s
        .engine
        .arm(DestructiveTool::Resect, ArmingCause::Command)
        .unwrap();
    assert!(arming_changes(&out.actions)[0].armed);
    // Arming twice changes nothing.
    let out = s
        .engine
        .arm(DestructiveTool::Resect, ArmingCause::Command)
        .unwrap();
    assert!(out.actions.is_empty());
}

fn last_disarm(s: &Session) -> ToolArming {
    let changes = arming_changes(&s.actions());
    let last = *changes.last().unwrap();
    assert!(!last.armed, "{changes:?}");
    assert!(s.engine.armed().is_none());
    last
}

#[test]
fn every_disarm_cause() {
    // Tool change.
    let mut s = armed(Tool::Resect);
    s.set_tool(Tool::Incise);
    assert_eq!(last_disarm(&s).cause, ArmingCause::ToolChanged);

    // Stop asserted, with the stroke in progress ended.
    let mut s = armed(Tool::Resect);
    s.peripheral = CLUTCH;
    s.form(PoseKind::Pinch, R, RIGHT_PALM, 10);
    assert!(s.actions().iter().any(Action::is_destructive));
    s.peripheral.stop_asserted = true;
    s.step(vec![toward(PoseKind::Pinch, 1.0, R, RIGHT_PALM)]);
    assert_eq!(last_disarm(&s).cause, ArmingCause::StopAsserted);
    assert_eq!(assert_actions_paired(&s.actions()), 0);

    // Peripheral lost.
    let mut s = armed(Tool::Incise);
    s.peripheral.connected = false;
    s.absent(1);
    assert_eq!(last_disarm(&s).cause, ArmingCause::PeripheralLost);

    // Tracking lost while acting.
    let mut s = armed(Tool::Resect);
    s.peripheral = CLUTCH;
    s.form(PoseKind::Pinch, R, RIGHT_PALM, 10);
    s.absent(12);
    assert_eq!(last_disarm(&s).cause, ArmingCause::TrackingLost);
    let ends: Vec<_> = s
        .actions()
        .into_iter()
        .filter_map(|a| a.phase().filter(|p| p.is_end()))
        .collect();
    assert_eq!(ends.len(), 1);

    // External order (command, mode change, operator change...).
    for cause in [
        ArmingCause::Command,
        ArmingCause::ModeChanged,
        ArmingCause::OperatorChange,
        ArmingCause::Reset,
        ArmingCause::SessionEnd,
    ] {
        let mut s = armed(Tool::Incise);
        let out = s.engine.disarm(cause);
        s.command(out);
        assert_eq!(last_disarm(&s).cause, cause);
    }

    // Clutch released for the configured time, counted from the later of release and arming.
    let mut config = GestureConfig::default();
    config.interaction.disarm_after_clutch_released_ms = 100;
    let timeout = config.interaction.disarm_timeout_ticks();
    assert_eq!(timeout, 12);
    let mut s = Session::new(config);
    s.set_tool(Tool::Resect);
    s.peripheral = CLUTCH;
    s.absent(5);
    s.peripheral = IDLE;
    s.absent(1);
    let released = s.tick;
    s.absent(20);
    let out = s
        .engine
        .arm(DestructiveTool::Resect, ArmingCause::Command)
        .unwrap();
    s.command(out);
    let armed_at = s.tick;
    assert!(armed_at > released);
    let out = s.absent((timeout - 1) as u32);
    assert!(arming_changes(&out.actions).is_empty());
    assert!(s.engine.armed().is_some());
    let out = s.absent(1);
    assert_eq!(
        arming_changes(&out.actions),
        vec![ToolArming {
            tick: armed_at + timeout,
            tool: DestructiveTool::Resect,
            armed: false,
            cause: ArmingCause::ClutchReleasedTimeout
        }]
    );
    // Pressing the clutch in time keeps it armed.
    let mut s = Session::new(config);
    s.set_tool(Tool::Incise);
    s.absent(1);
    let out = s
        .engine
        .arm(DestructiveTool::Incise, ArmingCause::Command)
        .unwrap();
    s.command(out);
    // (A hand is kept in view: with the clutch pressed and no hand tracked, the engine reports
    // a tracking loss, which disarms too.)
    let neutral = toward(PoseKind::Pinch, 0.5, R, RIGHT_PALM);
    s.peripheral = CLUTCH;
    s.hold(&[neutral], 40);
    for _ in 0..10 {
        s.peripheral = IDLE;
        s.hold(&[neutral], (timeout - 1) as u32);
        s.peripheral = CLUTCH;
        s.hold(&[neutral], 1);
    }
    assert_eq!(s.engine.armed(), Some(DestructiveTool::Incise));
}

#[test]
fn disarming_ends_the_destructive_action() {
    let mut s = armed(Tool::Incise);
    s.peripheral = CLUTCH;
    s.form(PoseKind::Flat, R, RIGHT_PALM, 20);
    assert!(s.actions().iter().any(Action::is_destructive));
    let out = s.engine.disarm(ArmingCause::Command);
    let end = out
        .actions
        .iter()
        .find_map(|a| a.phase().filter(|p| p.is_end()))
        .unwrap();
    assert_eq!(
        end,
        starkpel_gesture::ActionPhase::End {
            reason: ActionEndReason::Disarmed,
            outcome: starkpel_gesture::ActionOutcome::Discarded
        }
    );
    s.command(out);
    // The flat hand is still held: re-arming does not resume the incision.
    let out = s
        .engine
        .arm(DestructiveTool::Incise, ArmingCause::Command)
        .unwrap();
    s.command(out);
    let out = s.hold(&[toward(PoseKind::Flat, 1.0, R, RIGHT_PALM)], 30);
    assert!(!out.actions.iter().any(Action::is_destructive));
    assert_eq!(assert_actions_paired(&s.actions()), 0);
}
