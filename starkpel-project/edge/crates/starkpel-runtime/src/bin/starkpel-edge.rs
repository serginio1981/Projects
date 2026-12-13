//! `starkpel-edge`: the edge runtime of StarkPel (research prototype; not a medical device).
//!
//! Commands:
//! - `run --config <toml>`: real-time loop, HTTP/WebSocket server, peripheral, optional
//!   IoT agent; Ctrl-C (or SIGTERM) ends the session and closes its log.
//! - `run --headless --script <json> --bundle <dir> [--pubkey <file>] --session-out <jsonl>`:
//!   the script on a simulated clock, as fast as possible; prints a JSON summary.
//! - `replay --session <jsonl> --bundle <dir> [--pubkey <file>]`: exit code 1 on divergence.
//! - `verify-bundle --bundle <dir> --pubkey <file>`.
//! - `bench --bundle <dir> [--pubkey <file>] [--seconds N]`.
//! - `selftest [--config <toml>]`.
//! - `keys csr --tenant <id> --device <id> --out-dir <dir>`: device key and CSR for the
//!   agent's enrollment.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use starkpel_runtime::edge::app::Edge;
use starkpel_runtime::edge::bench::{markdown_table, run_bench};
use starkpel_runtime::edge::config::EdgeConfig;
use starkpel_runtime::edge::headless::{
    load_bundle_for, replay_file, run_headless, verify_bundle, HeadlessOptions,
};
use starkpel_runtime::edge::selftest::run_selftest;
use starkpel_runtime::RuntimeConfig;
use tracing::{error, info};

#[derive(Parser, Debug)]
#[command(
    name = "starkpel-edge",
    version,
    about = "StarkPel edge runtime (research prototype, not a medical device)"
)]
struct Cli {
    /// Log level on standard error: error, warn, info, debug or trace.
    #[arg(long, global = true, default_value = "info")]
    log_level: tracing::Level,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Runs the runtime (or, with --headless, a script on a simulated clock).
    Run(RunArgs),
    /// Replays a session log and compares every state hash.
    Replay {
        /// Session log (`.jsonl`).
        #[arg(long)]
        session: PathBuf,
        /// Case bundle directory.
        #[arg(long)]
        bundle: PathBuf,
        /// Public key of the bundle signer.
        #[arg(long)]
        pubkey: Option<PathBuf>,
        /// Configuration whose `[runtime]` section was used for the recording.
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Verifies a bundle's signature and blobs.
    VerifyBundle {
        /// Case bundle directory.
        #[arg(long)]
        bundle: PathBuf,
        /// Public key of the bundle signer.
        #[arg(long)]
        pubkey: PathBuf,
    },
    /// Measures the loop on this machine with a synthetic load.
    Bench {
        /// Case bundle directory.
        #[arg(long)]
        bundle: PathBuf,
        /// Public key of the bundle signer.
        #[arg(long)]
        pubkey: Option<PathBuf>,
        /// Seconds to measure (1 to 60).
        #[arg(long, default_value_t = 10)]
        seconds: u32,
        /// Configuration whose `[runtime]` section is used.
        #[arg(long)]
        config: Option<PathBuf>,
        /// Print a Markdown table instead of JSON.
        #[arg(long)]
        markdown: bool,
    },
    /// Checks that this installation can run.
    Selftest {
        /// Configuration to check (defaults otherwise).
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Device keys for the IoT agent.
    #[command(subcommand)]
    Keys(KeysCommand),
}

#[derive(Subcommand, Debug)]
enum KeysCommand {
    /// Generates the device key pair (ECDSA P-256) and its certificate request.
    Csr {
        /// Tenant identifier.
        #[arg(long)]
        tenant: String,
        /// Device identifier.
        #[arg(long)]
        device: String,
        /// Directory for `device.key.pem` (mode 0600) and `device.csr.pem`.
        #[arg(long)]
        out_dir: PathBuf,
    },
}

#[derive(Args, Debug)]
struct RunArgs {
    /// Configuration file (TOML).
    #[arg(long, required_unless_present = "headless")]
    config: Option<PathBuf>,
    /// Run a script on a simulated clock instead of serving clients.
    #[arg(long, requires_all = ["script", "bundle", "session_out"])]
    headless: bool,
    /// `input-script` file (with --headless).
    #[arg(long)]
    script: Option<PathBuf>,
    /// Case bundle directory (required with --headless; with --config it replaces
    /// `case.bundle_dir`).
    #[arg(long)]
    bundle: Option<PathBuf>,
    /// Public key of the bundle signer (with --config it replaces `case.pubkey`).
    #[arg(long)]
    pubkey: Option<PathBuf>,
    /// Where to write the session log (with --headless; must not exist).
    #[arg(long)]
    session_out: Option<PathBuf>,
    /// Upper bound of ticks for --headless.
    #[arg(long, default_value_t = 10_000_000)]
    max_ticks: u64,
}

fn runtime_config(path: Option<&Path>) -> Result<RuntimeConfig> {
    match path {
        Some(p) => Ok(EdgeConfig::load(p)
            .with_context(|| format!("configuration {}", p.display()))?
            .runtime),
        None => Ok(RuntimeConfig::default()),
    }
}

fn print_json<T: serde::Serialize>(value: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(cli.log_level)
        .with_target(false)
        .init();
    match dispatch(cli.command) {
        Ok(code) => code,
        Err(e) => {
            error!("{e:#}");
            ExitCode::from(2)
        }
    }
}

fn dispatch(command: Command) -> Result<ExitCode> {
    match command {
        Command::Run(args) if args.headless => headless(&args),
        Command::Run(args) => {
            let path = args.config.as_deref().context("--config is required")?;
            serve(path, args.bundle.as_deref(), args.pubkey.as_deref())
        }
        Command::Replay {
            session,
            bundle,
            pubkey,
            config,
        } => {
            let config = runtime_config(config.as_deref())?;
            let summary = replay_file(&config, &session, &bundle, pubkey.as_deref())?;
            print_json(&summary)?;
            Ok(if summary.matches {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Command::VerifyBundle { bundle, pubkey } => {
            let summary = verify_bundle(&bundle, &pubkey)?;
            print_json(&summary)?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Bench {
            bundle,
            pubkey,
            seconds,
            config,
            markdown,
        } => {
            let config = runtime_config(config.as_deref())?;
            let case = Arc::new(load_bundle_for(&config, &bundle, pubkey.as_deref())?);
            let report = run_bench(config, case, seconds)?;
            if markdown {
                print!("{}", markdown_table(&report));
            } else {
                print_json(&report)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Selftest { config } => {
            let config = match config {
                Some(p) => EdgeConfig::load(&p)
                    .with_context(|| format!("configuration {}", p.display()))?,
                None => EdgeConfig::default(),
            };
            let checks = run_selftest(&config);
            print_json(&checks)?;
            Ok(if checks.iter().all(|c| c.passed) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Command::Keys(KeysCommand::Csr {
            tenant,
            device,
            out_dir,
        }) => keys_csr(&tenant, &device, &out_dir),
    }
}

fn headless(args: &RunArgs) -> Result<ExitCode> {
    let (Some(script), Some(bundle), Some(session_out)) =
        (&args.script, &args.bundle, &args.session_out)
    else {
        bail!("--headless needs --script, --bundle and --session-out");
    };
    let opts = HeadlessOptions {
        config: runtime_config(args.config.as_deref())?,
        script: script.clone(),
        bundle: bundle.clone(),
        pubkey: args.pubkey.clone(),
        session_out: session_out.clone(),
        max_ticks: args.max_ticks,
    };
    let summary = run_headless(&opts)?;
    print_json(&summary)?;
    Ok(ExitCode::SUCCESS)
}

fn serve(path: &Path, bundle: Option<&Path>, pubkey: Option<&Path>) -> Result<ExitCode> {
    let mut config =
        EdgeConfig::load(path).with_context(|| format!("configuration {}", path.display()))?;
    if bundle.is_some() || pubkey.is_some() {
        if let Some(dir) = bundle {
            config.case.bundle_dir = Some(dir.to_path_buf());
        }
        if let Some(key) = pubkey {
            config.case.pubkey = Some(key.to_path_buf());
        }
        config
            .validate()
            .context("configuration with --bundle/--pubkey")?;
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("edge-io")
        .build()
        .context("tokio runtime")?;
    runtime.block_on(async move {
        let edge = Edge::start(config).await?;
        info!(address = %edge.local_addr, "ready");
        wait_for_signal().await;
        let report = edge.shutdown().await;
        if !report.loop_joined {
            bail!("the real-time loop did not end cleanly")
        }
        if !report.log_written {
            bail!("the session log writer did not end cleanly")
        }
        Ok(ExitCode::SUCCESS)
    })
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    info!("signal received");
}

fn keys_csr(tenant: &str, device: &str, out_dir: &Path) -> Result<ExitCode> {
    use starkpel_core::ids::{DeviceId, TenantId};
    let tenant = TenantId::new(tenant).context("--tenant")?;
    let device = DeviceId::new(device).context("--device")?;
    let bundle = starkpel_agent::enroll::generate_csr(&tenant, &device)?;
    std::fs::create_dir_all(out_dir)?;
    let key_path = out_dir.join("device.key.pem");
    write_new(&key_path, bundle.key_pem.as_bytes(), true)?;
    let csr_path = out_dir.join("device.csr.pem");
    write_new(&csr_path, bundle.csr_pem.as_bytes(), false)?;
    println!("{}", csr_path.display());
    Ok(ExitCode::SUCCESS)
}

/// Creates `path` (it must not exist); a private file gets mode 0600 on Unix.
fn write_new(path: &Path, bytes: &[u8], private: bool) -> Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut file = options
        .open(path)
        .with_context(|| format!("{} (it must not exist)", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}
