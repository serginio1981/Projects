//! Command evaluation (`contracts/specs/ws-protocol.md`, section 7.4): three groups of
//! preconditions (case and session, supervisor, the rest), the first failure gives the reason,
//! exactly one `command_result` per command and, during a session, one `command` record.

use super::{CaseData, Engine, LogBody, Session, Snapshot, TickOutputs, UndoEntry, WsEvent};
use starkpel_core::command::{ResetScope, RuntimeCommand, SnapshotAction};
use starkpel_core::common::{
    ArmingCause, CommandOrigin, CommandRejectReason as R, CommandStatus, Mode, PlanStage,
    SessionEndReason, SupervisorState, Tool,
};
use starkpel_core::crypto::Sha256Hex;
use starkpel_core::ids::SessionId;
use starkpel_core::serde_util::{ConstBool, ConstU32};
use starkpel_core::session_log::ChainWriter;
use starkpel_core::session_log::{
    CommandRecord, Metric, MetricPlan, OperatorChange, PlanMetricName, RiskAck, SessionStart,
    SimSettings,
};
use starkpel_core::time::Timestamp;
use starkpel_core::ws::{CommandResult, CommandResultData, RiskAction, SessionAction};
use starkpel_core::Validate;
use std::sync::Arc;

type Outcome = Result<Option<CommandResultData>, R>;

/// Whether the command is accepted with the supervisor in `stopped` / `fault` (column S/F).
const fn accepted_in(cmd: &RuntimeCommand, state: SupervisorState) -> bool {
    use RuntimeCommand as C;
    let (stopped, fault) = match cmd {
        C::ConfirmCaseIdentity(_)
        | C::SetOperator { .. }
        | C::EndSession {}
        | C::StartRecording { .. }
        | C::StopRecording {}
        | C::DisarmTool {}
        | C::AcknowledgeRisk { .. }
        | C::SubmitPlan { .. } => (true, true),
        C::StartSession {} => (true, false),
        C::Reset { .. } => (false, true),
        C::SetTool { .. }
        | C::SetMode { .. }
        | C::Playback { .. }
        | C::Undo {}
        | C::Snapshot { .. }
        | C::ArmTool { .. } => (false, false),
    };
    match state {
        SupervisorState::Stopped => stopped,
        SupervisorState::Fault => fault,
        _ => true,
    }
}

impl Engine {
    pub(super) fn command(
        &mut self,
        tick: u64,
        origin: CommandOrigin,
        ref_seq: Option<u64>,
        cmd: RuntimeCommand,
        out: &mut TickOutputs,
    ) {
        self.command_with_id(tick, origin, ref_seq, cmd, None, out);
    }

    pub(super) fn command_with_id(
        &mut self,
        tick: u64,
        origin: CommandOrigin,
        ref_seq: Option<u64>,
        cmd: RuntimeCommand,
        session_id: Option<SessionId>,
        out: &mut TickOutputs,
    ) {
        let name = cmd.name();
        // Only valid commands are evaluated (ws-protocol §7.4). An invalid one (e.g. a NaN phase
        // from an internal source) cannot be represented in the log either, so it is rejected
        // here without a record and without any effect; the WS layer answers `invalid_message`
        // before it ever gets this far.
        if cmd.validate().is_err() {
            out.events.push(WsEvent::CommandResult(CommandResult {
                tick,
                origin,
                ref_seq,
                name,
                status: CommandStatus::Rejected,
                reason: Some(R::OutOfRange),
                result: None,
            }));
            return;
        }
        let logged_before = self.session.is_some();
        let is_end = matches!(cmd, RuntimeCommand::EndSession {});
        // Derived records of the command go after its own record, except for end_session,
        // whose record must be followed directly by session_end.
        let mut derived = TickOutputs::default();
        self.deferred = Some(Vec::new());
        let outcome = self.evaluate(tick, origin, &cmd, session_id, &mut derived);
        let deferred = self.deferred.take().unwrap_or_default();
        let (status, reason, result) = match outcome {
            Ok(result) => (CommandStatus::Applied, None, result),
            Err(r) => (CommandStatus::Rejected, Some(r), None),
        };
        let record = LogBody::Command(CommandRecord {
            tick,
            origin,
            command: cmd,
            status,
            reason,
        });
        let mut result = result;
        // Lines appended during evaluation (only `session_start` of a new session).
        out.records.append(&mut derived.records);
        if is_end && status == CommandStatus::Applied {
            for body in deferred {
                self.append(out, body);
            }
            self.append(out, record);
            if let Some(data) = self.close_session(tick, SessionEndReason::Completed, out) {
                result = Some(data);
            }
        } else {
            if logged_before && self.session.is_some() {
                self.append(out, record);
            }
            for body in deferred {
                self.append(out, body);
            }
        }
        out.events.append(&mut derived.events);
        out.session_started = out.session_started.or(derived.session_started);
        out.events.push(WsEvent::CommandResult(CommandResult {
            tick,
            origin,
            ref_seq,
            name,
            status,
            reason,
            result,
        }));
    }

    fn group1(&self, case: bool, no_session: bool, session: bool, permit: bool) -> Result<(), R> {
        if case && self.loaded.is_none() {
            return Err(R::NoCaseLoaded);
        }
        if no_session && self.session.is_some() {
            return Err(R::SessionActive);
        }
        if session && self.session.is_none() {
            return Err(R::NoSession);
        }
        if permit && self.permit.is_none() {
            return Err(R::NotAuthorized);
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn evaluate(
        &mut self,
        tick: u64,
        origin: CommandOrigin,
        cmd: &RuntimeCommand,
        session_id: Option<SessionId>,
        out: &mut TickOutputs,
    ) -> Outcome {
        use RuntimeCommand as C;
        // Group 1: case and session.
        match cmd {
            C::ConfirmCaseIdentity(_) | C::StartSession {} => {
                self.group1(true, true, false, true)?
            }
            C::SetOperator { .. } => {
                self.group1(true, false, false, false)?;
                if self.session.is_none() && self.permit.is_none() {
                    return Err(R::NotAuthorized);
                }
            }
            _ => self.group1(false, false, true, false)?,
        }
        // Group 2: supervisor.
        let state = self.evaluate_state();
        if !accepted_in(cmd, state) {
            return Err(R::SupervisorBlocked);
        }
        if matches!(cmd, C::ArmTool { .. }) && !supervisor_allows(state) {
            return Err(R::SupervisorBlocked);
        }
        // Group 3 and effects.
        match cmd {
            C::ConfirmCaseIdentity(case_ref) => {
                let loaded = self.loaded.as_ref().ok_or(R::NoCaseLoaded)?;
                if loaded.case.case_ref() != *case_ref {
                    return Err(R::CaseMismatch);
                }
                self.identity_confirmed = true;
                Ok(None)
            }
            C::SetOperator { user_id } => {
                let users = match &self.session {
                    Some(s) => &s.permit.authorized_users,
                    None => {
                        &self
                            .permit
                            .as_ref()
                            .ok_or(R::NotAuthorized)?
                            .authorized_users
                    }
                };
                if !users.iter().any(|u| &u.user_id == user_id) {
                    return Err(R::UnauthorizedUser);
                }
                if self.operator.as_ref() == Some(user_id) {
                    return Ok(None);
                }
                let from = self.operator.replace(user_id.clone());
                if self.session.is_some() {
                    let step = self.gesture.cancel_all();
                    self.absorb(tick, step, false, out);
                    let step = self.gesture.disarm(ArmingCause::OperatorChange);
                    self.absorb(tick, step, false, out);
                    self.release_grabs();
                    self.operator_handover = true;
                    if let Some(from) = from.clone() {
                        self.log(
                            out,
                            LogBody::OperatorChange(OperatorChange {
                                tick,
                                from,
                                to: user_id.clone(),
                            }),
                        );
                    }
                }
                out.events.push(WsEvent::OperatorChanged {
                    tick,
                    from,
                    to: user_id.clone(),
                });
                Ok(None)
            }
            C::StartSession {} => {
                if !self.identity_confirmed {
                    return Err(R::IdentityNotConfirmed);
                }
                let operator = self.operator.clone().ok_or(R::NoOperator)?;
                self.open_session(tick, operator, session_id, out)
                    .map(|id| {
                        Some(CommandResultData {
                            session_id: Some(id),
                            ..CommandResultData::default()
                        })
                    })
            }
            C::EndSession {} => {
                // Actions in progress end before the `command` record; the rest of the
                // effects follow it in `close_session`.
                let step = self.gesture.cancel_all();
                self.absorb(tick, step, false, out);
                Ok(None)
            }
            C::SetTool { tool } => {
                let loaded = self.loaded.as_mut().ok_or(R::NoCaseLoaded)?;
                loaded.scene.set_tool(*tool, &loaded.case)?;
                let step = self.gesture.set_tool(*tool);
                self.absorb(tick, step, false, out);
                self.measure_first = None;
                Ok(None)
            }
            C::SetMode { mode } => {
                let loaded = self.loaded.as_mut().ok_or(R::NoCaseLoaded)?;
                let change = loaded.scene.set_mode(*mode, &loaded.case)?;
                if change.changed && *mode == Mode::Function {
                    let step = self.gesture.disarm(ArmingCause::ModeChanged);
                    self.absorb(tick, step, false, out);
                    self.release_grabs();
                    if change.tool_reset {
                        let step = self.gesture.set_tool(Tool::Navigate);
                        self.absorb(tick, step, false, out);
                    }
                }
                if change.changed {
                    self.measure_first = None;
                }
                Ok(None)
            }
            C::Playback {
                playing,
                phase,
                speed,
            } => {
                let loaded = self.loaded.as_mut().ok_or(R::NoCaseLoaded)?;
                if loaded.scene.mode() != Mode::Function {
                    return Err(R::InvalidInMode);
                }
                if playing.is_none() && phase.is_none() && speed.is_none() {
                    return Err(R::OutOfRange);
                }
                let mut player = loaded.scene.player().clone();
                if let Some(p) = phase {
                    if !(p.is_finite() && *p >= 0.0 && *p < f64::from(player.phase_count())) {
                        return Err(R::OutOfRange);
                    }
                    player.seek_phase(*p).map_err(|_| R::OutOfRange)?;
                }
                if let Some(s) = speed {
                    player.set_speed(*s).map_err(|_| R::OutOfRange)?;
                }
                if let Some(p) = playing {
                    player.set_playing(*p);
                }
                *loaded.scene.player_mut() = player;
                Ok(None)
            }
            C::Undo {} => {
                let entry = self.undo.pop_back().ok_or(R::NothingToUndo)?;
                self.apply_undo(tick, entry, out);
                Ok(None)
            }
            C::Reset { scope } => {
                match scope {
                    ResetScope::View => {
                        let loaded = self.loaded.as_mut().ok_or(R::NoCaseLoaded)?;
                        loaded.scene.reset_view();
                    }
                    ResetScope::Rehearsal => self.reset_rehearsal(tick, out),
                    ResetScope::All => {
                        self.reset_rehearsal(tick, out);
                        let loaded = self.loaded.as_mut().ok_or(R::NoCaseLoaded)?;
                        loaded.scene.reset_all();
                        let step = self.gesture.set_tool(Tool::Navigate);
                        self.absorb(tick, step, false, out);
                        self.undo.clear();
                        self.measure_first = None;
                        self.volume_measurement = None;
                    }
                }
                Ok(None)
            }
            C::Snapshot { action, slot } => {
                let summary = self.summary();
                let loaded = self.loaded.as_mut().ok_or(R::NoCaseLoaded)?;
                match action {
                    SnapshotAction::Save => {
                        let sim = loaded.tissue.as_ref().map(|t| t.model.snapshot());
                        let hash = loaded
                            .tissue
                            .as_ref()
                            .map(|t| Sha256Hex::from_bytes(t.model.state_hash()));
                        loaded
                            .alternatives
                            .save(*slot, tick, &loaded.scene, sim, summary)
                            .map_err(|_| R::InternalError)?;
                        Ok(Some(CommandResultData {
                            state_sha256: Some(hash),
                            ..CommandResultData::default()
                        }))
                    }
                    SnapshotAction::Restore => {
                        let alt = loaded.alternatives.get(*slot).ok_or(R::UnknownSnapshot)?;
                        let sim: Option<Snapshot> = alt.sim.clone();
                        loaded
                            .alternatives
                            .restore(*slot, &mut loaded.scene)
                            .map_err(|_| R::InternalError)?;
                        if let (Some(t), Some(sim)) = (loaded.tissue.as_mut(), sim) {
                            t.model.release_all_grabs();
                            t.grabs.clear();
                            t.model.restore(&sim).map_err(|_| R::InternalError)?;
                        }
                        let step = self.gesture.disarm(ArmingCause::Command);
                        self.absorb(tick, step, false, out);
                        self.recompute_residual();
                        self.after_topology_change(tick, out);
                        Ok(None)
                    }
                }
            }
            C::StartRecording { label } => {
                let s = self.session.as_mut().ok_or(R::NoSession)?;
                if s.take.is_some() {
                    return Err(R::AlreadyRecording);
                }
                let id = s.next_take_id;
                s.next_take_id += 1;
                s.take = Some((id, label.clone()));
                Ok(Some(CommandResultData {
                    take_id: Some(id),
                    ..CommandResultData::default()
                }))
            }
            C::StopRecording {} => {
                let s = self.session.as_mut().ok_or(R::NoSession)?;
                let (id, _) = s.take.take().ok_or(R::NotRecording)?;
                Ok(Some(CommandResultData {
                    take_id: Some(id),
                    ..CommandResultData::default()
                }))
            }
            C::ArmTool { tool } => {
                let loaded = self.loaded.as_ref().ok_or(R::NoCaseLoaded)?;
                let active = loaded
                    .scene
                    .tool()
                    .as_destructive()
                    .ok_or(R::ToolNotDestructive)?;
                if active != *tool {
                    return Err(R::ToolMismatch);
                }
                let cause = if origin == CommandOrigin::Pedal {
                    ArmingCause::AuxLongPress
                } else {
                    ArmingCause::Command
                };
                let step = self
                    .gesture
                    .arm(*tool, cause)
                    .map_err(|_| R::SupervisorBlocked)?;
                self.absorb(tick, step, true, out);
                Ok(None)
            }
            C::DisarmTool {} => {
                let step = self.gesture.disarm(ArmingCause::Command);
                self.absorb(tick, step, false, out);
                if let Some(l) = self.loaded.as_mut() {
                    l.scene.disarm();
                }
                Ok(None)
            }
            C::AcknowledgeRisk { risk_id } => {
                let pos = self
                    .pending_risks
                    .iter()
                    .position(|r| r.risk_id == *risk_id)
                    .ok_or(R::UnknownRisk)?;
                // Check before removing: a rejected acknowledgement leaves the risk pending.
                let by = self.operator.clone().ok_or(R::NoOperator)?;
                let risk = self.pending_risks.remove(pos);
                self.log(
                    out,
                    LogBody::RiskAck(RiskAck {
                        tick,
                        risk_id: *risk_id,
                        acknowledged_by: by.clone(),
                    }),
                );
                out.events.push(WsEvent::Risk {
                    action: RiskAction::Acknowledged,
                    tick,
                    risk,
                    acknowledged_by: Some(by),
                });
                Ok(None)
            }
            C::SubmitPlan { stage, plan } => {
                let s = self.session.as_ref().ok_or(R::NoSession)?;
                let done = match stage {
                    PlanStage::Baseline => s.plan_baseline,
                    PlanStage::Final => s.plan_final,
                };
                if done {
                    return Err(R::AlreadySubmitted);
                }
                if plan.validate_for_stage(*stage).is_err() {
                    return Err(R::OutOfRange);
                }
                let operator = self.operator.clone().ok_or(R::NoOperator)?;
                let name = match stage {
                    PlanStage::Baseline => PlanMetricName::PlanBaseline,
                    PlanStage::Final => PlanMetricName::PlanFinal,
                };
                self.log(
                    out,
                    LogBody::Metric(Metric::Plan(MetricPlan {
                        tick,
                        name,
                        operator,
                        plan: plan.clone(),
                    })),
                );
                if let Some(s) = self.session.as_mut() {
                    match stage {
                        PlanStage::Baseline => s.plan_baseline = true,
                        PlanStage::Final => s.plan_final = true,
                    }
                }
                Ok(None)
            }
        }
    }

    fn apply_undo(&mut self, tick: u64, entry: UndoEntry, out: &mut TickOutputs) {
        match entry {
            UndoEntry::Maneuver(snap) => {
                if let Some(t) = self.loaded.as_mut().and_then(|l| l.tissue.as_mut()) {
                    t.model.release_all_grabs();
                    t.grabs.clear();
                    if t.model.restore(&snap).is_err() {
                        self.internal_error = true;
                    }
                }
                self.recompute_residual();
                self.after_topology_change(tick, out);
            }
            UndoEntry::Measurement(id) => {
                let removed = self
                    .loaded
                    .as_mut()
                    .and_then(|l| l.scene.remove_measurement(id).ok());
                if let Some(m) = removed {
                    self.log(
                        out,
                        LogBody::Measurement(starkpel_core::session_log::MeasurementRecord {
                            tick,
                            action: starkpel_core::common::ChangeAction::Deleted,
                            measurement: m,
                        }),
                    );
                }
            }
            UndoEntry::Annotation(id) => {
                let removed = self
                    .loaded
                    .as_mut()
                    .and_then(|l| l.scene.remove_annotation(id).ok());
                if let Some(a) = removed {
                    self.log(
                        out,
                        LogBody::Annotation(starkpel_core::session_log::AnnotationRecord {
                            tick,
                            action: starkpel_core::common::ChangeAction::Deleted,
                            annotation: a,
                        }),
                    );
                }
            }
            UndoEntry::Clip(prev) => {
                if let Some(l) = self.loaded.as_mut() {
                    match prev {
                        Some(c) => {
                            if l.scene
                                .set_clip_plane_case(c.plane.point(), c.plane.normal())
                                .is_ok()
                            {
                                l.scene.set_clip_enabled(c.enabled);
                            }
                        }
                        None => l.scene.clear_clip_plane(),
                    }
                }
            }
        }
    }

    /// Region back to its initial state, maneuvers and pending risks discarded, disarmed, fault
    /// conditions cleared.
    fn reset_rehearsal(&mut self, tick: u64, out: &mut TickOutputs) {
        let step = self.gesture.disarm(ArmingCause::Reset);
        self.absorb(tick, step, false, out);
        let step = self.gesture.cancel_all();
        self.absorb(tick, step, false, out);
        if let Some(t) = self.loaded.as_mut().and_then(|l| l.tissue.as_mut()) {
            t.model.release_all_grabs();
            t.grabs.clear();
            t.incision_start.clear();
            let initial = t.initial.clone();
            if t.model.restore(&initial).is_err() {
                self.internal_error = true;
            }
        }
        self.undo.retain(|e| !matches!(e, UndoEntry::Maneuver(_)));
        self.pending_risks.clear();
        self.residual_mm = None;
        self.landmark_min_mm.clear();
        self.sim_unstable = false;
        self.internal_error = false;
        self.integrity_incident = false;
        self.after_topology_change(tick, out);
    }

    /// Opens the session: scene reset like `reset all`, tissue to its initial state, fresh
    /// gesture engine, configured quality, new log with `session_start` and `input_peripheral`.
    fn open_session(
        &mut self,
        tick: u64,
        operator: starkpel_core::ids::UserId,
        requested: Option<SessionId>,
        out: &mut TickOutputs,
    ) -> Result<SessionId, R> {
        let permit = self.permit.clone().ok_or(R::NotAuthorized)?;
        let case: Arc<CaseData> = self.loaded.as_ref().ok_or(R::NoCaseLoaded)?.case.clone();
        // Scene and tissue.
        self.clear_session_scratch();
        self.gesture = Self::new_gesture(&self.config, self.mode, Some(&case))
            .map_err(|_| R::InternalError)?;
        let quality = self.configured_quality;
        if let Some(loaded) = self.loaded.as_mut() {
            loaded.scene.reset_all();
            loaded.alternatives.clear();
            if let Some(t) = loaded.tissue.as_mut() {
                t.model.release_all_grabs();
                t.grabs.clear();
                t.incision_start.clear();
                let initial = t.initial.clone();
                t.model.restore(&initial).map_err(|_| R::InternalError)?;
                t.model
                    .set_quality(super::supervisor::to_sim_quality(quality));
                t.sent_topology = None;
            }
        }
        self.quality = quality;
        self.governor.reset();
        self.sim_unstable = false;
        self.internal_error = false;
        let id = match requested {
            Some(id) => id,
            None => self.derived_session_id(tick),
        };
        let started_at = self
            .wall_time
            .clone()
            .or_else(|| Timestamp::from_unix_micros(0).ok())
            .ok_or(R::InternalError)?;
        let loaded = self.loaded.as_ref().ok_or(R::NoCaseLoaded)?;
        let start = SessionStart {
            log_format: ConstU32,
            session_id: id,
            started_at,
            runtime: self.identity.runtime.clone(),
            device: self.identity.device.clone(),
            tick_rate_hz: self.config.rates.tick_rate_hz,
            start_tick: tick,
            sim: SimSettings {
                quality,
                substeps: super::substeps(quality),
            },
            mode: loaded.scene.mode(),
            tool: loaded.scene.tool(),
            case: case.case_ref(),
            case_signature_verified: case.signature_verified(),
            case_identity_confirmed: ConstBool,
            hands_source: self.identity.hands_source.clone(),
            peripheral_source: self.identity.peripheral_source,
            operator,
            authorized_users: permit.authorized_users.clone(),
            ticket_id: permit.ticket_id,
            scope_note: permit.scope_note.clone(),
        };
        let mut chain = ChainWriter::new();
        let first = chain
            .append(self.cur_t_ns, LogBody::SessionStart(Box::new(start)))
            .map_err(|_| R::InternalError)?;
        out.records.push(first);
        self.session = Some(Session {
            id,
            chain,
            permit,
            plan_baseline: false,
            plan_final: false,
            next_risk_id: 1,
            take: None,
            next_take_id: 1,
        });
        self.log(
            out,
            LogBody::InputPeripheral(starkpel_core::session_log::InputPeripheral {
                tick,
                inputs: self.peripheral,
            }),
        );
        let fingerprint = self.config.fingerprint();
        self.metric(
            out,
            tick,
            "runtime.config",
            1.0,
            starkpel_core::session_log::MetricUnit::Count,
            &[("sha256", serde_json::Value::String(fingerprint))],
        );
        out.session_started = Some(id);
        out.events.push(WsEvent::Session {
            action: SessionAction::Started,
            tick,
            session_id: id,
            reason: None,
        });
        Ok(id)
    }

    /// Writes `session_end` and returns the result data of `end_session`.
    pub(super) fn close_session(
        &mut self,
        tick: u64,
        reason: SessionEndReason,
        out: &mut TickOutputs,
    ) -> Option<CommandResultData> {
        let step = self.gesture.disarm(ArmingCause::SessionEnd);
        // The disarm is part of ending the session: event only, the record would have to
        // follow `session_end`.
        for a in step.actions {
            if let starkpel_gesture::Action::Arming(mut arming) = a {
                arming.tick = tick;
                out.events.push(WsEvent::ToolArming(arming));
            }
        }
        if let Some(l) = self.loaded.as_mut() {
            l.scene.disarm();
        }
        self.release_grabs();
        let final_hash = self.state_hash();
        let ended_at = self
            .wall_time
            .clone()
            .or_else(|| Timestamp::from_unix_micros(0).ok())?;
        let mut session = self.session.take()?;
        let written =
            session
                .chain
                .append_session_end(self.cur_t_ns, tick, reason, ended_at, final_hash);
        let data = match written {
            Ok(w) => {
                let data = CommandResultData {
                    session_id: Some(session.id),
                    record_count: Some(w.seq + 1),
                    last_record_sha256: Some(w.sha256),
                    ..CommandResultData::default()
                };
                out.records.push(w);
                Some(data)
            }
            Err(_) => {
                self.integrity_incident = true;
                None
            }
        };
        out.session_ended = Some(session.id);
        out.events.push(WsEvent::Session {
            action: SessionAction::Ended,
            tick,
            session_id: session.id,
            reason: Some(reason),
        });
        self.identity_confirmed = false;
        self.operator = None;
        self.clear_session_scratch();
        self.sim_unstable = false;
        self.internal_error = false;
        self.integrity_incident = false;
        self.quality = self.configured_quality;
        // The model follows the quality in force (a degraded session must not leave the
        // tissue at the lower quality while `quality()` reports the configured one).
        let quality = self.quality;
        if let Some(t) = self.loaded.as_mut().and_then(|l| l.tissue.as_mut()) {
            t.model
                .set_quality(super::supervisor::to_sim_quality(quality));
        }
        data
    }

    /// Ends the active session with a reason other than `completed` (for example `shutdown`
    /// before the process exits). Its records come out like a tick's.
    pub fn end_session(&mut self, t_ns: u64, reason: SessionEndReason) -> TickOutputs {
        self.cur_t_ns = t_ns.clamp(self.last_t_ns, starkpel_core::MAX_SAFE_INTEGER);
        self.last_t_ns = self.cur_t_ns;
        let mut out = TickOutputs {
            tick: self.tick,
            ..TickOutputs::default()
        };
        let tick = self.tick;
        if self.session.is_some() {
            let step = self.gesture.cancel_all();
            self.absorb(tick, step, false, &mut out);
        }
        let _ = self.close_session(tick, reason, &mut out);
        out
    }
}

const fn supervisor_allows(state: SupervisorState) -> bool {
    matches!(state, SupervisorState::Active | SupervisorState::Degraded)
}
