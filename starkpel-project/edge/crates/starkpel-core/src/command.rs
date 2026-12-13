//! Runtime commands (`runtime-command.schema.json`).
//!
//! One command is `{"name": ..., "params": {...}}`; `params` is always present, even when
//! empty. The same DTO is the `data` of the WebSocket client message `command`, the content of
//! a `command` step of an input script and the `command` record of the session log.

use serde::{Deserialize, Serialize};

use crate::common::{check_phase, CaseRef, DestructiveTool, Mode, Plan, PlanStage, Tool};
use crate::error::{check, ContractError, Validate};
use crate::ids::UserId;
use crate::serde_util::{nullable, optional};

str_enum! {
    /// The sixteen command names, in contract order.
    pub enum CommandName {
        SetTool => "set_tool",
        SetMode => "set_mode",
        Playback => "playback",
        Undo => "undo",
        Reset => "reset",
        Snapshot => "snapshot",
        StartRecording => "start_recording",
        StopRecording => "stop_recording",
        ArmTool => "arm_tool",
        DisarmTool => "disarm_tool",
        AcknowledgeRisk => "acknowledge_risk",
        SetOperator => "set_operator",
        SubmitPlan => "submit_plan",
        ConfirmCaseIdentity => "confirm_case_identity",
        StartSession => "start_session",
        EndSession => "end_session",
    }
}

str_enum! {
    /// What `reset` restores.
    pub enum ResetScope {
        View => "view",
        Rehearsal => "rehearsal",
        All => "all",
    }
}

str_enum! {
    /// What `snapshot` does with a slot.
    pub enum SnapshotAction {
        Save => "save",
        Restore => "restore",
    }
}

str_enum! {
    /// The two snapshot slots, for A/B comparison.
    pub enum SnapshotSlot {
        A => "a",
        B => "b",
    }
}

/// A command for the runtime.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "name",
    content = "params",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum RuntimeCommand {
    /// Selects the interaction tool.
    SetTool {
        /// Tool to select.
        tool: Tool,
    },
    /// Switches between the planning (4D) and rehearsal modes.
    SetMode {
        /// Mode to enter.
        mode: Mode,
    },
    /// Controls the playback of the motion sequence; at least one member is present.
    Playback {
        /// Play or pause.
        #[serde(
            default,
            deserialize_with = "optional",
            skip_serializing_if = "Option::is_none"
        )]
        playing: Option<bool>,
        /// Seek to a phase position.
        #[serde(
            default,
            deserialize_with = "optional",
            skip_serializing_if = "Option::is_none"
        )]
        phase: Option<f64>,
        /// Playback speed factor, 0.05 to 4.
        #[serde(
            default,
            deserialize_with = "optional",
            skip_serializing_if = "Option::is_none"
        )]
        speed: Option<f64>,
    },
    /// Undoes the last destructive action.
    Undo {},
    /// Restores the view, the rehearsal or both.
    Reset {
        /// What to restore.
        scope: ResetScope,
    },
    /// Saves or restores a snapshot of the rehearsal.
    Snapshot {
        /// Save or restore.
        action: SnapshotAction,
        /// Slot to use.
        slot: SnapshotSlot,
    },
    /// Starts recording a take.
    StartRecording {
        /// Optional label, 1 to 80 characters, without patient identifiers.
        #[serde(deserialize_with = "nullable")]
        label: Option<String>,
    },
    /// Stops the current take.
    StopRecording {},
    /// Arms a destructive tool.
    ArmTool {
        /// Tool to arm.
        tool: DestructiveTool,
    },
    /// Disarms the armed tool.
    DisarmTool {},
    /// Acknowledges a pending risk event.
    AcknowledgeRisk {
        /// Identifier of the risk event, from 1.
        risk_id: u64,
    },
    /// Declares who operates from now on.
    SetOperator {
        /// One of the authorised users of the ticket.
        user_id: UserId,
    },
    /// Submits the plan form before or after the rehearsal.
    SubmitPlan {
        /// Which form.
        stage: PlanStage,
        /// The form.
        plan: Plan,
    },
    /// Confirms the identity of the loaded case.
    ConfirmCaseIdentity(CaseRef),
    /// Starts the rehearsal session.
    StartSession {},
    /// Ends the rehearsal session.
    EndSession {},
}

impl RuntimeCommand {
    /// The name of the command.
    #[must_use]
    pub const fn name(&self) -> CommandName {
        match self {
            RuntimeCommand::SetTool { .. } => CommandName::SetTool,
            RuntimeCommand::SetMode { .. } => CommandName::SetMode,
            RuntimeCommand::Playback { .. } => CommandName::Playback,
            RuntimeCommand::Undo {} => CommandName::Undo,
            RuntimeCommand::Reset { .. } => CommandName::Reset,
            RuntimeCommand::Snapshot { .. } => CommandName::Snapshot,
            RuntimeCommand::StartRecording { .. } => CommandName::StartRecording,
            RuntimeCommand::StopRecording {} => CommandName::StopRecording,
            RuntimeCommand::ArmTool { .. } => CommandName::ArmTool,
            RuntimeCommand::DisarmTool {} => CommandName::DisarmTool,
            RuntimeCommand::AcknowledgeRisk { .. } => CommandName::AcknowledgeRisk,
            RuntimeCommand::SetOperator { .. } => CommandName::SetOperator,
            RuntimeCommand::SubmitPlan { .. } => CommandName::SubmitPlan,
            RuntimeCommand::ConfirmCaseIdentity(_) => CommandName::ConfirmCaseIdentity,
            RuntimeCommand::StartSession {} => CommandName::StartSession,
            RuntimeCommand::EndSession {} => CommandName::EndSession,
        }
    }
}

impl Validate for RuntimeCommand {
    fn validate(&self) -> Result<(), ContractError> {
        match self {
            RuntimeCommand::Playback {
                playing,
                phase,
                speed,
            } => {
                check::ensure(
                    playing.is_some() || phase.is_some() || speed.is_some(),
                    "params",
                    "playback needs at least one of playing, phase, speed",
                )?;
                if let Some(phase) = phase {
                    check_phase("params.phase", *phase)?;
                }
                if let Some(speed) = speed {
                    check::num_range("params.speed", *speed, 0.05, 4.0)?;
                }
                Ok(())
            }
            RuntimeCommand::StartRecording { label } => {
                check::opt_str_len("params.label", label, 1, 80)
            }
            RuntimeCommand::AcknowledgeRisk { risk_id } => {
                check::int_range("params.risk_id", *risk_id, 1, crate::MAX_SAFE_INTEGER)
            }
            RuntimeCommand::SubmitPlan { stage, plan } => plan
                .validate_for_stage(*stage)
                .map_err(|e| e.at("params.plan")),
            RuntimeCommand::ConfirmCaseIdentity(case) => check::nested("params", case),
            RuntimeCommand::SetTool { .. }
            | RuntimeCommand::SetMode { .. }
            | RuntimeCommand::Undo {}
            | RuntimeCommand::Reset { .. }
            | RuntimeCommand::Snapshot { .. }
            | RuntimeCommand::StopRecording {}
            | RuntimeCommand::ArmTool { .. }
            | RuntimeCommand::DisarmTool {}
            | RuntimeCommand::SetOperator { .. }
            | RuntimeCommand::StartSession {}
            | RuntimeCommand::EndSession {} => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(value: serde_json::Value) -> Result<RuntimeCommand, serde_json::Error> {
        serde_json::from_value(value)
    }

    #[test]
    fn json_shape() {
        let cases = [
            (
                RuntimeCommand::SetTool { tool: Tool::Clip },
                json!({"name": "set_tool", "params": {"tool": "clip"}}),
            ),
            (
                RuntimeCommand::Undo {},
                json!({"name": "undo", "params": {}}),
            ),
            (
                RuntimeCommand::Playback {
                    playing: Some(false),
                    phase: None,
                    speed: Some(0.5),
                },
                json!({"name": "playback", "params": {"playing": false, "speed": 0.5}}),
            ),
            (
                RuntimeCommand::StartRecording { label: None },
                json!({"name": "start_recording", "params": {"label": null}}),
            ),
            (
                RuntimeCommand::Snapshot {
                    action: SnapshotAction::Save,
                    slot: SnapshotSlot::A,
                },
                json!({"name": "snapshot", "params": {"action": "save", "slot": "a"}}),
            ),
            (
                RuntimeCommand::StartSession {},
                json!({"name": "start_session", "params": {}}),
            ),
        ];
        for (command, value) in cases {
            assert_eq!(serde_json::to_value(&command).unwrap(), value);
            assert_eq!(parse(value).unwrap(), command);
            assert!(command.validate().is_ok());
        }
    }

    #[test]
    fn every_name_is_a_variant() {
        // The names of the enum and of `CommandName` must stay in step.
        let with_empty_params = [
            CommandName::Undo,
            CommandName::StopRecording,
            CommandName::DisarmTool,
            CommandName::StartSession,
            CommandName::EndSession,
        ];
        for &name in CommandName::ALL {
            let value = json!({"name": name.as_str(), "params": {}});
            match parse(value) {
                Ok(command) => {
                    assert!(with_empty_params.contains(&name) || name == CommandName::Playback);
                    assert_eq!(command.name(), name);
                }
                Err(e) => {
                    assert!(!with_empty_params.contains(&name), "{name}: {e}");
                    // The name itself was recognised: the complaint is about the parameters.
                    assert!(!e.to_string().contains("unknown variant"), "{name}: {e}");
                }
            }
        }
        assert_eq!(CommandName::ALL.len(), 16);
    }

    #[test]
    fn strictness() {
        // `params` is required even when empty.
        assert!(parse(json!({"name": "undo"})).is_err());
        // No extra members, neither inside `params` nor next to it.
        assert!(parse(json!({"name": "start_session", "params": {"force": true}})).is_err());
        assert!(parse(json!({"name": "undo", "params": {}, "extra": 1})).is_err());
        assert!(parse(json!({"name": "set_tool", "params": {"tool": "clip", "x": 1}})).is_err());
        // Unknown names and values.
        assert!(parse(json!({"name": "self_destruct", "params": {}})).is_err());
        assert!(parse(json!({"name": "arm_tool", "params": {"tool": "measure"}})).is_err());
        assert!(
            parse(json!({"name": "set_operator", "params": {"user_id": "a@b.example"}})).is_err()
        );
        // Optional members may not be null; the required nullable one may not be missing.
        assert!(parse(json!({"name": "playback", "params": {"playing": null}})).is_err());
        assert!(parse(json!({"name": "start_recording", "params": {}})).is_err());
    }

    #[test]
    fn validation() {
        let empty = parse(json!({"name": "playback", "params": {}})).unwrap();
        assert_eq!(empty.validate().unwrap_err().path, "params");
        let fast = RuntimeCommand::Playback {
            playing: None,
            phase: None,
            speed: Some(8.0),
        };
        assert_eq!(fast.validate().unwrap_err().path, "params.speed");
        let risk = RuntimeCommand::AcknowledgeRisk { risk_id: 0 };
        assert_eq!(risk.validate().unwrap_err().path, "params.risk_id");
        let label = RuntimeCommand::StartRecording {
            label: Some(String::new()),
        };
        assert_eq!(label.validate().unwrap_err().path, "params.label");

        let baseline_with_changed = RuntimeCommand::SubmitPlan {
            stage: PlanStage::Baseline,
            plan: Plan {
                skipped: false,
                approach: Some("anterior".to_owned()),
                depth_mm: Some(10.0),
                length_mm: Some(20.0),
                width_mm: Some(5.0),
                changed: Some(true),
            },
        };
        assert_eq!(
            baseline_with_changed.validate().unwrap_err().path,
            "params.plan.changed"
        );
        let final_skipped = RuntimeCommand::SubmitPlan {
            stage: PlanStage::Final,
            plan: Plan::SKIPPED,
        };
        assert!(final_skipped.validate().is_ok());
    }
}
