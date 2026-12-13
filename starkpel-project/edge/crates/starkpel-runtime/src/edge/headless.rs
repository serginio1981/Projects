//! Headless run: an `input-script` drives the engine on a simulated clock, as fast as the
//! machine allows, recording the session to a given file. Also the offline checks of the
//! command-line tool (`replay`, `verify-bundle`).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use serde::Serialize;
use starkpel_core::command::RuntimeCommand;
use starkpel_core::common::{
    CommandOrigin, CommandStatus, SessionEndReason, SessionRole, SessionUser,
};
use starkpel_core::ids::{CanonicalUuid, SessionId, UserId};
use starkpel_core::input_script::InputScript;
use starkpel_core::peripheral::PeripheralSource;
use starkpel_core::session_log::{verify_log_bytes, Verdict};
use starkpel_core::time::{Clock, ManualClock, MonoNs};
use starkpel_core::ws::WsEvent;
use starkpel_scene::CaseData;

use crate::adapters::{FrameOutput, ScriptInput, TickSource};
use crate::config::{BundleSignaturePolicy, RuntimeConfig};
use crate::engine::{Engine, EngineIdentity, SessionPermit};
use crate::inputs::{CommandInput, TickInputs, TickOutputs};
use crate::recorder::{FileSink, LogSink, SessionRecorder, SinkFactory};
use crate::replay::{replay, ReplayReport};
use crate::runner::Runner;

use super::bundle::{load_case, BundleLoadError};

/// Why a headless run, a replay or a bundle check failed.
#[derive(Debug, thiserror::Error)]
pub enum HeadlessError {
    /// A file could not be read or written.
    #[error("{path}: {source}")]
    Io {
        /// File.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
    /// The case bundle.
    #[error(transparent)]
    Bundle(#[from] BundleLoadError),
    /// The signature policy requires a public key.
    #[error("bundle_signature = \"required\": pass --pubkey")]
    PubkeyRequired,
    /// The script is not a valid `input-script`.
    #[error("input script: {0}")]
    Script(String),
    /// The engine refused the configuration or the case.
    #[error("engine: {0}")]
    Engine(String),
    /// The session output file exists already.
    #[error("{0} exists already; choose a new --session-out")]
    OutputExists(PathBuf),
    /// The script did not finish within the tick limit.
    #[error("the script did not finish within {0} ticks")]
    TooLong(u64),
    /// The replay could not run.
    #[error("replay: {0}")]
    Replay(String),
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> HeadlessError + '_ {
    move |source| HeadlessError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// Loads a bundle following the signature policy of `config`.
///
/// # Errors
/// See [`HeadlessError`].
pub fn load_bundle_for(
    config: &RuntimeConfig,
    bundle: &Path,
    pubkey: Option<&Path>,
) -> Result<CaseData, HeadlessError> {
    if pubkey.is_none() && config.bundle_signature.0 == BundleSignaturePolicy::Required {
        return Err(HeadlessError::PubkeyRequired);
    }
    Ok(load_case(bundle, pubkey)?)
}

/// Options of [`run_headless`].
#[derive(Debug, Clone)]
pub struct HeadlessOptions {
    /// Engine configuration.
    pub config: RuntimeConfig,
    /// `input-script` file.
    pub script: PathBuf,
    /// Case bundle directory.
    pub bundle: PathBuf,
    /// Public key of the bundle signer.
    pub pubkey: Option<PathBuf>,
    /// Where the session log goes (must not exist).
    pub session_out: PathBuf,
    /// Upper bound of ticks (protects against scripts that never finish).
    pub max_ticks: u64,
}

/// What a headless run printed.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HeadlessSummary {
    /// Always `"simulated"`: the clock advances one period per tick.
    pub clock: &'static str,
    /// Tick rate.
    pub tick_rate_hz: u32,
    /// Ticks run.
    pub ticks: u64,
    /// Sessions recorded (normally one).
    pub sessions: Vec<SessionId>,
    /// The session log written.
    pub session_out: PathBuf,
    /// Chain verdict of the written log.
    pub log_verdict: String,
    /// Records in the written log.
    pub log_records: u64,
    /// Removed volume at the end, mm³.
    pub removed_volume_mm3: f64,
    /// Measurements of the final scene.
    pub measurements: Vec<starkpel_core::common::Measurement>,
    /// `state_hash` of the tissue at the end (hex), when the case has a simulation region.
    pub final_state_hash: Option<String>,
    /// Supervisor state at the end.
    pub final_supervisor_state: String,
    /// Commands applied.
    pub commands_applied: u64,
    /// Commands rejected.
    pub commands_rejected: u64,
    /// Frames emitted.
    pub frames: u64,
    /// Wall time of the run, milliseconds (measured on this machine).
    pub wall_ms: u64,
}

/// Opens the given file for the first session; a second session in the same run is refused
/// (a headless run records one session).
struct FixedPathSinkFactory {
    path: PathBuf,
    used: bool,
}

impl SinkFactory for FixedPathSinkFactory {
    fn open(&mut self, _session_id: SessionId) -> std::io::Result<Box<dyn LogSink>> {
        if self.used {
            return Err(std::io::Error::other(
                "a headless run records a single session",
            ));
        }
        self.used = true;
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        Ok(Box::new(FileSink::create(&self.path)?))
    }
}

#[derive(Default)]
struct Tally {
    frames: u64,
    accepted: u64,
    rejected: u64,
    sessions: Vec<SessionId>,
}

struct TallyOutput(Rc<RefCell<Tally>>);

impl FrameOutput for TallyOutput {
    fn emit(&mut self, outputs: &TickOutputs) {
        let mut t = self.0.borrow_mut();
        if outputs.frame.is_some() {
            t.frames += 1;
        }
        if let Some(id) = outputs.session_started {
            t.sessions.push(id);
        }
        for e in &outputs.events {
            if let WsEvent::CommandResult(r) = e {
                if r.status == CommandStatus::Applied {
                    t.accepted += 1;
                } else {
                    t.rejected += 1;
                }
            }
        }
    }
}

/// Users of a headless run: `session.dev_authorized_users`, or one synthetic operator.
#[must_use]
pub fn headless_users(config: &RuntimeConfig) -> Vec<SessionUser> {
    if config.session.dev_authorized_users.is_empty() {
        vec![SessionUser {
            user_id: UserId::new("operator-1").unwrap_or_else(|_| unreachable!("valid id")),
            role: SessionRole::Surgeon,
        }]
    } else {
        config.session.dev_authorized_users.clone()
    }
}

/// Identity of a headless or bench engine.
#[must_use]
pub fn offline_identity() -> EngineIdentity {
    let info = super::app::engine_identity(
        &super::config::EdgeConfig::default(),
        &CanonicalUuid::random(),
    );
    EngineIdentity {
        hands_source: starkpel_core::ids::Slug::new("sim.script")
            .unwrap_or_else(|_| unreachable!("valid slug literal")),
        peripheral_source: PeripheralSource::SimScript,
        ..info
    }
}

/// Input of the tick that closes a headless session: one `end_session` command of origin
/// `local`, then nothing.
struct EndSessionInput {
    sent: bool,
}

impl TickSource for EndSessionInput {
    fn poll(&mut self, _tick: u64, now_ns: u64) -> TickInputs {
        let mut inputs = TickInputs {
            t_ns: now_ns,
            ..TickInputs::default()
        };
        if !self.sent {
            self.sent = true;
            inputs.commands.push(CommandInput::new(
                CommandOrigin::Local,
                RuntimeCommand::EndSession {},
            ));
        }
        inputs
    }

    fn finished(&self, _tick: u64) -> bool {
        self.sent
    }
}

/// Runs a script to its end on a simulated clock.
///
/// # Errors
/// See [`HeadlessError`].
pub fn run_headless(opts: &HeadlessOptions) -> Result<HeadlessSummary, HeadlessError> {
    let started = Instant::now();
    if opts.session_out.exists() {
        return Err(HeadlessError::OutputExists(opts.session_out.clone()));
    }
    let config = &opts.config;
    let case = Arc::new(load_bundle_for(
        config,
        &opts.bundle,
        opts.pubkey.as_deref(),
    )?);
    let text = std::fs::read(&opts.script).map_err(io_err(&opts.script))?;
    let script: InputScript =
        serde_json::from_slice(&text).map_err(|e| HeadlessError::Script(e.to_string()))?;
    let users = headless_users(config);
    let tick_rate = config.rates.tick_rate_hz.max(1);
    let period = 1_000_000_000 / u64::from(tick_rate);
    let t0 = 1_000_000_000;
    let clock = Arc::new(ManualClock::new(MonoNs(t0)));
    let input = ScriptInput::new(&script, tick_rate, t0, &case.case_ref(), &users)
        .map_err(|e| HeadlessError::Script(e.to_string()))?;
    let mut engine = Engine::new(config.clone(), offline_identity())
        .map_err(|e| HeadlessError::Engine(e.to_string()))?;
    engine
        .load_case(Arc::clone(&case))
        .map_err(|e| HeadlessError::Engine(e.to_string()))?;
    engine.set_permit(Some(SessionPermit {
        ticket_id: None,
        authorized_users: users,
        scope_note: Some("Headless run without a rehearsal ticket".to_owned()),
    }));
    let recorder = SessionRecorder::new(
        Box::new(FixedPathSinkFactory {
            path: opts.session_out.clone(),
            used: false,
        }),
        &config.recording,
    );
    let tally = Rc::new(RefCell::new(Tally::default()));
    let clock_dyn: Arc<dyn Clock> = Arc::clone(&clock) as Arc<dyn Clock>;
    let mut runner = Runner::new(
        engine,
        Box::new(input),
        Box::new(TallyOutput(Rc::clone(&tally))),
        Some(recorder),
        clock_dyn,
    );
    let mut ticks = 0u64;
    loop {
        if runner.run_until_finished(1) == 0 {
            break;
        }
        ticks += 1;
        clock.advance_nanos(period);
        if ticks >= opts.max_ticks {
            return Err(HeadlessError::TooLong(opts.max_ticks));
        }
    }
    let engine = runner.engine();
    let removed = engine.removed_volume_mm3();
    let hash = engine.state_hash().map(|h| h.to_string());
    let measurements = engine.scene_state(engine.tick_count()).measurements;
    let state = engine.supervisor_state();
    if engine.session_id().is_some() {
        // The script ended with the session open: close it with an `end_session` command in
        // one more tick, so that the log keeps rule 5 of session-log §3 (`end_session` as a
        // `command` record followed by `session_end`, reason `completed`) and `replay`
        // re-evaluates the same command. The command is evaluated before the step of that
        // tick, so the final hash is the state at the end of the script.
        runner.set_input(Box::new(EndSessionInput { sent: false }));
        runner.step();
        ticks += 1;
        if runner.engine().session_id().is_some() {
            // The engine refused the command (not expected: `end_session` is accepted in
            // every state with a session); close out of band so the log still ends.
            runner.end_session(SessionEndReason::Shutdown);
        }
    }
    runner.close().map_err(|e| HeadlessError::Io {
        path: opts.session_out.clone(),
        source: std::io::Error::other(e.to_string()),
    })?;
    let (verdict, records) = match std::fs::read(&opts.session_out) {
        Ok(bytes) => {
            let report = verify_log_bytes(&bytes);
            (report.verdict.as_str().to_owned(), report.records)
        }
        Err(_) => ("missing".to_owned(), 0),
    };
    let t = tally.borrow();
    Ok(HeadlessSummary {
        clock: "simulated",
        tick_rate_hz: tick_rate,
        ticks,
        sessions: t.sessions.clone(),
        session_out: opts.session_out.clone(),
        log_verdict: verdict,
        log_records: records,
        removed_volume_mm3: removed,
        measurements,
        final_state_hash: hash,
        final_supervisor_state: state.as_str().to_owned(),
        commands_applied: t.accepted,
        commands_rejected: t.rejected,
        frames: t.frames,
        wall_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

/// Result of [`replay_file`].
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ReplaySummary {
    /// Chain verdict.
    pub verdict: String,
    /// Records read.
    pub records: u64,
    /// `state_hash` values compared.
    pub hashes_compared: u64,
    /// Divergent hashes.
    pub hash_divergences: usize,
    /// First divergent tick.
    pub first_divergent_tick: Option<u64>,
    /// Commands compared.
    pub commands_compared: u64,
    /// Divergent command results.
    pub command_divergences: usize,
    /// Whether the final hash matched (`None` if the log has none).
    pub final_hash_matches: Option<bool>,
    /// Whether the configuration fingerprint equals the recorded one (informative; `None`
    /// when the log has none). See [`ReplayReport::config_matches`].
    pub config_matches: Option<bool>,
    /// The replay reproduced the log.
    pub matches: bool,
}

impl From<&ReplayReport> for ReplaySummary {
    fn from(r: &ReplayReport) -> Self {
        Self {
            verdict: r.verdict.as_str().to_owned(),
            records: r.records,
            hashes_compared: r.hashes_compared,
            hash_divergences: r.divergences.len(),
            first_divergent_tick: r.first_divergent_tick,
            commands_compared: r.commands_compared,
            command_divergences: r.command_divergences.len(),
            final_hash_matches: r.final_hash_matches,
            config_matches: r.config_matches,
            matches: r.matches(),
        }
    }
}

/// Replays a session log against a bundle.
///
/// # Errors
/// The files cannot be read, the bundle does not load, or the log is not replayable
/// (broken chain, wrong case); a log that replays but diverges is not an error (see
/// [`ReplaySummary::matches`]).
pub fn replay_file(
    config: &RuntimeConfig,
    session: &Path,
    bundle: &Path,
    pubkey: Option<&Path>,
) -> Result<ReplaySummary, HeadlessError> {
    let case = Arc::new(load_bundle_for(config, bundle, pubkey)?);
    let log = std::fs::read(session).map_err(io_err(session))?;
    let report = replay(&log, case, config).map_err(|e| HeadlessError::Replay(e.to_string()))?;
    Ok(ReplaySummary::from(&report))
}

/// Result of [`verify_bundle`].
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BundleSummary {
    /// Signature verified with the given key.
    pub signature_verified: bool,
    /// Blobs listed (and hash-checked) in the manifest.
    pub blobs: usize,
    /// The bundle has a simulation region.
    pub has_sim_region: bool,
    /// Manifest hash.
    pub manifest_sha256: String,
}

/// Verifies a bundle: signature with the given key, then every blob against the manifest
/// (both are done by the loader).
///
/// # Errors
/// The bundle does not verify.
pub fn verify_bundle(bundle: &Path, pubkey: &Path) -> Result<BundleSummary, HeadlessError> {
    let case = load_case(bundle, Some(pubkey))?;
    let summary = case.case_summary();
    Ok(BundleSummary {
        signature_verified: case.signature_verified(),
        blobs: case.manifest().blobs.len(),
        has_sim_region: summary.has_sim_region,
        manifest_sha256: case.manifest_sha256().to_string(),
    })
}

/// Chain verdict of a log file (used after a run to check its log).
///
/// # Errors
/// The file cannot be read.
pub fn log_verdict(path: &Path) -> Result<Verdict, HeadlessError> {
    let bytes = std::fs::read(path).map_err(io_err(path))?;
    Ok(verify_log_bytes(&bytes).verdict)
}
