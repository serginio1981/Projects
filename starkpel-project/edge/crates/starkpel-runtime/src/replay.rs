//! `replay(log, case)`: rebuilds an engine from a session log, re-injects the input records in
//! their ticks and checks every `state_hash` (`contracts/specs/session-log.md`, section 6).

use std::collections::BTreeMap;
use std::sync::Arc;

use starkpel_core::command::RuntimeCommand;
use starkpel_core::common::{CommandOrigin, CommandRejectReason, CommandStatus};
use starkpel_core::crypto::Sha256Hex;
use starkpel_core::session_log::{
    parse_record, split_lines, verify_log_bytes, LogBody, LogRecord, SessionStart, Verdict,
};
use starkpel_core::time::Timestamp;
use starkpel_core::ws::WsEvent;
use starkpel_scene::CaseData;
use thiserror::Error;

use crate::config::RuntimeConfig;
use crate::engine::{Engine, EngineIdentity, EngineMode, SessionPermit};
use crate::inputs::{CommandInput, IngressFrame, SimConfigChange, TickInputs};
use crate::tissue::{TissueFactory, XpbdFactory};

/// Why a log cannot be replayed.
#[derive(Debug, Error)]
pub enum ReplayError {
    /// Chain verdict `broken` or `invalid`, schema errors, or structure rules broken.
    #[error("log not replayable: {0}")]
    NotReplayable(String),
    /// The case is not the one the log references.
    #[error("the case does not match the log (manifest hash)")]
    CaseMismatch,
    /// The engine cannot be configured as the log says.
    #[error("engine: {0}")]
    Engine(String),
}

/// One `state_hash` that differs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashDivergence {
    /// Tick of the record.
    pub tick: u64,
    /// Recorded hash.
    pub expected: Sha256Hex,
    /// Recomputed hash (`None` if the replayed engine has no tissue).
    pub found: Option<Sha256Hex>,
}

/// A re-injected command whose result differs from the recorded one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandDivergence {
    /// Tick.
    pub tick: u64,
    /// Recorded status and reason.
    pub expected: (CommandStatus, Option<CommandRejectReason>),
    /// Replayed status and reason.
    pub found: (CommandStatus, Option<CommandRejectReason>),
}

/// Result of a replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayReport {
    /// Chain verdict of the log (`complete` or `incomplete`).
    pub verdict: Verdict,
    /// Records in the log.
    pub records: u64,
    /// First and last tick replayed (the replay starts at `start_tick`).
    pub ticks: (u64, u64),
    /// `state_hash` records compared.
    pub hashes_compared: u64,
    /// `state_hash` records that differ, in tick order.
    pub divergences: Vec<HashDivergence>,
    /// Tick of the first divergence (hash or command result).
    pub first_divergent_tick: Option<u64>,
    /// Commands re-injected.
    pub commands_compared: u64,
    /// Commands whose status or reason differ.
    pub command_divergences: Vec<CommandDivergence>,
    /// `session_end.final_state_sha256` matched (`None` without `session_end` or tissue).
    pub final_hash_matches: Option<bool>,
}

impl ReplayReport {
    /// No divergence of any kind.
    #[must_use]
    pub fn matches(&self) -> bool {
        self.divergences.is_empty()
            && self.command_divergences.is_empty()
            && self.final_hash_matches != Some(false)
    }
}

#[derive(Default)]
struct TickRecords {
    inputs: TickInputs,
    commands: Vec<(CommandStatus, Option<CommandRejectReason>)>,
}

/// Replays a log with the XPBD tissue model.
///
/// # Errors
/// See [`ReplayError`].
pub fn replay(
    log: &[u8],
    case: Arc<CaseData>,
    config: &RuntimeConfig,
) -> Result<ReplayReport, ReplayError> {
    replay_with_factory(log, case, config, Box::new(XpbdFactory))
}

/// Replays a log with a given tissue factory.
///
/// # Errors
/// See [`ReplayError`].
#[allow(clippy::too_many_lines)]
pub fn replay_with_factory(
    log: &[u8],
    case: Arc<CaseData>,
    config: &RuntimeConfig,
    factory: Box<dyn TissueFactory>,
) -> Result<ReplayReport, ReplayError> {
    let report = verify_log_bytes(log);
    if !report.is_replayable() {
        return Err(ReplayError::NotReplayable(format!(
            "verdict {:?}, {} schema errors",
            report.verdict,
            report.schema_errors.len()
        )));
    }
    let (lines, _tail) = split_lines(log);
    let verified = usize::try_from(report.records).unwrap_or(usize::MAX);
    let mut records: Vec<LogRecord> = Vec::with_capacity(verified);
    for line in lines.into_iter().take(verified) {
        records.push(parse_record(line).map_err(|e| ReplayError::NotReplayable(e.to_string()))?);
    }
    let Some(LogBody::SessionStart(start)) = records.first().map(|r| r.body.clone()) else {
        return Err(ReplayError::NotReplayable(
            "record 0 is not session_start".into(),
        ));
    };
    let start: SessionStart = *start;
    if case.manifest_sha256() != start.case.manifest_sha256 {
        return Err(ReplayError::CaseMismatch);
    }

    // Engine configured as the log says.
    let mut cfg = config.clone();
    cfg.rates.tick_rate_hz = start.tick_rate_hz;
    cfg.gesture.interaction.tick_rate_hz = start.tick_rate_hz;
    cfg.rates.frame_rate_hz = cfg.rates.frame_rate_hz.min(start.tick_rate_hz);
    cfg.sim.quality = start.sim.quality;
    let identity = EngineIdentity {
        boot_id: "replay".to_owned(),
        runtime: start.runtime.clone(),
        device: start.device.clone(),
        hands_source: start.hands_source.clone(),
        peripheral_source: start.peripheral_source,
    };
    let mut engine = Engine::with_factory(cfg, identity, factory, EngineMode::Replay)
        .map_err(|e| ReplayError::Engine(e.to_string()))?;
    engine
        .load_case(case.clone())
        .map_err(|e| ReplayError::Engine(e.to_string()))?;
    engine.set_permit(Some(SessionPermit {
        ticket_id: start.ticket_id,
        authorized_users: start.authorized_users.clone(),
        scope_note: start.scope_note.clone(),
    }));
    engine.set_tick_count(start.start_tick);

    // Input records by tick, and the derived records to compare.
    let mut by_tick: BTreeMap<u64, TickRecords> = BTreeMap::new();
    let mut hashes: BTreeMap<u64, Sha256Hex> = BTreeMap::new();
    let mut last_tick = start.start_tick;
    let mut final_hash: Option<Option<Sha256Hex>> = None;
    let mut ended_at: Option<(u64, Timestamp)> = None;
    for r in records.iter().skip(1) {
        let entry = |tick: u64, by: &mut BTreeMap<u64, TickRecords>| {
            let e = by.entry(tick).or_default();
            if e.inputs.t_ns == 0 {
                e.inputs.t_ns = r.t_ns;
            }
        };
        match &r.body {
            LogBody::InputPeripheral(p) => {
                entry(p.tick, &mut by_tick);
                by_tick.entry(p.tick).or_default().inputs.peripheral = Some(p.inputs);
                last_tick = last_tick.max(p.tick);
            }
            LogBody::InputHands(h) => {
                entry(h.tick, &mut by_tick);
                by_tick
                    .entry(h.tick)
                    .or_default()
                    .inputs
                    .hand_frames
                    .push(IngressFrame {
                        frame: h.frame.clone(),
                        t_ingress_ns: h.frame.t_capture_ns,
                    });
                last_tick = last_tick.max(h.tick);
            }
            LogBody::Command(c) => {
                entry(c.tick, &mut by_tick);
                let e = by_tick.entry(c.tick).or_default();
                e.inputs
                    .commands
                    .push(CommandInput::new(c.origin, c.command.clone()));
                e.commands.push((c.status, c.reason));
                last_tick = last_tick.max(c.tick);
            }
            LogBody::SimConfig(s) => {
                entry(s.tick, &mut by_tick);
                by_tick
                    .entry(s.tick)
                    .or_default()
                    .inputs
                    .sim_config
                    .push(SimConfigChange {
                        quality: s.quality,
                        cause: s.cause,
                    });
                last_tick = last_tick.max(s.tick);
            }
            LogBody::StateHash(h) => {
                hashes.insert(h.tick, h.sha256);
                last_tick = last_tick.max(h.tick.saturating_sub(1));
            }
            LogBody::SessionEnd(e) => {
                final_hash = Some(e.final_state_sha256);
                ended_at = Some((e.tick, e.ended_at.clone()));
                last_tick = last_tick.max(e.tick);
            }
            _ => {}
        }
    }

    // The commands that opened the session were evaluated before the log existed.
    let opening = by_tick.entry(start.start_tick).or_default();
    let mut first_commands = vec![
        CommandInput::new(
            CommandOrigin::Replay,
            RuntimeCommand::ConfirmCaseIdentity(start.case),
        ),
        CommandInput::new(
            CommandOrigin::Replay,
            RuntimeCommand::SetOperator {
                user_id: start.operator.clone(),
            },
        ),
        CommandInput::new(CommandOrigin::Replay, RuntimeCommand::StartSession {}),
    ];
    first_commands.append(&mut opening.inputs.commands);
    opening.inputs.commands = first_commands;
    opening.inputs.session_id = Some(start.session_id);
    opening.inputs.wall_time = Some(start.started_at.clone());
    let opening_extra = 3usize;
    if let Some((tick, at)) = ended_at {
        by_tick.entry(tick).or_default().inputs.wall_time = Some(at);
    }

    let mut out = ReplayReport {
        verdict: report.verdict,
        records: report.records,
        ticks: (start.start_tick, last_tick),
        hashes_compared: 0,
        divergences: Vec::new(),
        first_divergent_tick: None,
        commands_compared: 0,
        command_divergences: Vec::new(),
        final_hash_matches: None,
    };
    let mut t_ns = 0u64;
    let mut tick = start.start_tick;
    loop {
        let mut rec = by_tick.remove(&tick).unwrap_or_default();
        if rec.inputs.t_ns == 0 {
            rec.inputs.t_ns = t_ns;
        }
        t_ns = rec.inputs.t_ns;
        let skip = if tick == start.start_tick {
            opening_extra
        } else {
            0
        };
        let outputs = engine.tick(rec.inputs);
        let results: Vec<_> = outputs
            .events
            .iter()
            .filter_map(|e| match e {
                WsEvent::CommandResult(r) => Some((r.status, r.reason)),
                _ => None,
            })
            .skip(skip)
            .collect();
        for (i, expected) in rec.commands.iter().enumerate() {
            out.commands_compared += 1;
            let found = results
                .get(i)
                .copied()
                .unwrap_or((CommandStatus::Rejected, None));
            if *expected != found {
                out.command_divergences.push(CommandDivergence {
                    tick,
                    expected: *expected,
                    found,
                });
                out.first_divergent_tick.get_or_insert(tick);
            }
        }
        let completed = tick + 1;
        if let Some(expected) = hashes.get(&completed) {
            out.hashes_compared += 1;
            let found = engine.state_hash();
            if found != Some(*expected) {
                out.divergences.push(HashDivergence {
                    tick: completed,
                    expected: *expected,
                    found,
                });
                out.first_divergent_tick.get_or_insert(completed);
            }
        }
        if let (Some(expected), Some(_)) = (final_hash, outputs.session_ended) {
            // The replayed engine wrote its own session_end: compare its final hash.
            let found = outputs
                .records
                .last()
                .and_then(|w| parse_record(w.line.as_bytes()).ok())
                .and_then(|r| match r.body {
                    LogBody::SessionEnd(e) => Some(e.final_state_sha256),
                    _ => None,
                });
            out.final_hash_matches = Some(found == Some(expected));
            if found != Some(expected) {
                out.first_divergent_tick.get_or_insert(tick);
            }
        }
        if tick >= last_tick {
            break;
        }
        tick += 1;
    }
    Ok(out)
}
