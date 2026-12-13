//! Part B of the runtime: the process around the deterministic engine.
//!
//! Threads and tasks (`docs/07`):
//! - `rt-loop` ([`rt`]): a dedicated OS thread runs the fixed-step loop (engine + recorder) on
//!   the monotonic clock; no network I/O, never waits for another thread.
//! - `hid-io` ([`peripheral`]): the serial protocol of the peripheral node over a transport
//!   (simulated node or TCP), into the mailbox S2.
//! - a tokio runtime: the HTTP/WebSocket server ([`server`]), the output fan-out ([`hub`]),
//!   the IoT agent and its bridge ([`agent_bridge`]), and a 1 Hz monitor.
//!
//! [`app`] wires everything from an [`config::EdgeConfig`]; [`headless`] runs a script on a
//! simulated clock; [`bench`] measures the loop; [`selftest`] checks the installation.

pub mod agent_bridge;
pub mod app;
pub mod bench;
pub mod bundle;
pub mod config;
pub mod headless;
pub mod hub;
pub mod peripheral;
pub mod queues;
pub mod recorder_thread;
pub mod rt;
pub mod selftest;
pub mod server;
pub mod sysinfo;

/// Name of the runtime in `hello`, `session_start` and the reported shadow.
pub const RUNTIME_NAME: &str = "starkpel-edge";

/// Version of this crate.
pub const RUNTIME_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Target triple the runtime reports (the build target, from the compiler's configuration).
#[must_use]
pub fn target_triple() -> &'static str {
    if cfg!(all(target_arch = "x86_64", target_os = "linux")) {
        "x86_64-unknown-linux-gnu"
    } else if cfg!(all(target_arch = "aarch64", target_os = "linux")) {
        "aarch64-unknown-linux-gnu"
    } else if cfg!(all(target_arch = "aarch64", target_os = "macos")) {
        "aarch64-apple-darwin"
    } else if cfg!(all(target_arch = "x86_64", target_os = "macos")) {
        "x86_64-apple-darwin"
    } else if cfg!(all(target_arch = "x86_64", target_os = "windows")) {
        "x86_64-pc-windows-msvc"
    } else {
        "unknown-unknown-unknown"
    }
}
