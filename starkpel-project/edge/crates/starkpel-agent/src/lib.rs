//! STARKPEL device agent: turns the table into a managed device.
//!
//! Research prototype. Not a medical device. Not for clinical decisions.
//!
//! MQTT 3.1.1 presence, device shadow, telemetry and commands (`contracts/specs/mqtt-topics.md`),
//! case synchronisation over HTTP with full bundle verification, a persistent store-and-forward
//! queue, session log upload, an OTA state machine with a simulated installer, offline
//! verification of rehearsal tickets (`contracts/specs/signed-documents.md`) and enrollment.
//!
//! Pure logic ([`shadow`], [`commands`], [`queue`], [`ota`], [`tickets`], [`clock`],
//! [`backoff`]) is separated from I/O ([`agent`], [`casesync`], [`transfer`], [`enroll`]).
//! The runtime plugs in through the traits of [`traits`] and [`ota::Installer`]; start the
//! agent with [`agent::start`] and stop it with [`agent::AgentHandle::shutdown`].
pub mod agent;
pub mod backoff;
pub mod casesync;
pub mod clock;
pub mod commands;
pub mod config;
#[cfg(test)]
mod contract_vectors;
pub mod enroll;
pub mod ota;
pub mod persist;
pub mod queue;
pub mod shadow;
pub mod tickets;
pub mod traits;
pub mod transfer;
