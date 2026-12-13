//! Device shadow reconciliation (`specs/mqtt-topics.md`, section 6.2).
//!
//! Pure logic plus its persistence: the last applied `desired` (its exact MQTT payload), the
//! applied version, the last error and the reported-version reservation live in `shadow/`, so
//! the table keeps working offline after a restart and never reuses a reported version.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use starkpel_core::common::{CaseRef, Quality};
use starkpel_core::crypto::KeyRing;
use starkpel_core::mqtt::{
    DesiredError, DesiredErrorCode, MqttBody, Received, Rejection, ShadowDesired, ShadowSim,
    ShadowTelemetry, Topics,
};

use crate::persist::{self, PersistError};
use crate::tickets::{RejectedTicket, TicketBook};
use crate::traits::ShadowApplier;

/// Reported versions are reserved on disk in blocks of this size, so publishing does not write
/// a file every time and a restart never reuses a version (it may skip some, which the
/// contract allows: "+1 at least").
const REPORTED_VERSION_BLOCK: u64 = 64;

/// Schema maximum of `desired_ignored_fields`.
const MAX_IGNORED_FIELDS: usize = 32;

/// Settings in effect before any desired state was applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShadowDefaults {
    /// Simulation settings.
    pub sim: ShadowSim,
    /// Telemetry settings.
    pub telemetry: ShadowTelemetry,
}

impl Default for ShadowDefaults {
    fn default() -> Self {
        Self {
            sim: ShadowSim {
                quality: Quality::Medium,
            },
            // Default period of the contract (`telemetry/metrics`: 10 s).
            telemetry: ShadowTelemetry { period_s: 10 },
        }
    }
}

/// A desired-state message as received.
#[derive(Debug, Clone, PartialEq)]
pub enum DesiredInput {
    /// A valid document and the exact MQTT payload it came in.
    Valid {
        /// Parsed data.
        desired: Box<ShadowDesired>,
        /// Exact payload bytes (kept on disk).
        payload: Vec<u8>,
    },
    /// A document that did not validate (`version` is 0 when unreadable).
    Invalid {
        /// Version, or 0.
        version: u64,
        /// Why.
        message: String,
    },
}

impl DesiredInput {
    /// Classifies the result of [`Topics::receive`] on the desired topic. `None` for results
    /// that are not about the desired state (retained deletion, discards).
    #[must_use]
    pub fn from_received(result: Result<Received, Rejection>, payload: &[u8]) -> Option<Self> {
        match result {
            Ok(Received::Message(message)) => match message.body {
                MqttBody::ShadowDesired(desired) => Some(DesiredInput::Valid {
                    desired,
                    payload: payload.to_vec(),
                }),
                _ => None,
            },
            Err(Rejection::DesiredInvalid { version, message }) => {
                Some(DesiredInput::Invalid { version, message })
            }
            Ok(Received::RetainedDeletion) | Err(_) => None,
        }
    }
}

/// What happened to a desired-state message.
#[derive(Debug, Clone, PartialEq)]
pub enum DesiredOutcome {
    /// Version not greater than the applied one: duplicate or old retained message.
    Ignored {
        /// Version of the message.
        version: u64,
    },
    /// Invalid: nothing applied, the previous state stays in effect.
    Invalid(DesiredError),
    /// The runtime refused the settings: nothing applied, the version does not change.
    ApplyFailed(DesiredError),
    /// Applied as a whole.
    Applied {
        /// New applied version.
        version: u64,
        /// Tickets that were rejected (for the `ticket_rejected` alarm).
        rejected_tickets: Vec<RejectedTicket>,
    },
}

impl DesiredOutcome {
    /// True when `reported` changed and must be published.
    #[must_use]
    pub const fn changes_reported(&self) -> bool {
        !matches!(self, DesiredOutcome::Ignored { .. })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct ShadowFile {
    desired_version_applied: u64,
    desired_ignored_fields: Vec<String>,
    desired_error: Option<DesiredError>,
    reported_reserved: u64,
}

/// Shadow state of the table.
#[derive(Debug)]
pub struct Shadow {
    dir: Option<PathBuf>,
    file: ShadowFile,
    desired: Option<ShadowDesired>,
    defaults: ShadowDefaults,
    tickets: TicketBook,
    reported_last: u64,
}

impl Shadow {
    /// Opens the shadow stored in `dir` (or an in-memory one when `dir` is `None`), rebuilding
    /// the ticket store from the persisted desired document. Returns warnings about persisted
    /// data that could not be used (never fatal: the table starts from the defaults).
    pub fn open(
        dir: Option<&Path>,
        topics: &Topics,
        defaults: ShadowDefaults,
        ring: &KeyRing,
    ) -> Result<(Self, Vec<String>), PersistError> {
        let (tenant, device) = (topics.tenant().clone(), topics.device().clone());
        let mut shadow = Shadow {
            dir: dir.map(Path::to_path_buf),
            file: ShadowFile::default(),
            desired: None,
            defaults,
            tickets: TicketBook::new(tenant, device),
            reported_last: 0,
        };
        let mut warnings = Vec::new();
        let Some(dir) = dir else {
            return Ok((shadow, warnings));
        };
        persist::ensure_dir(dir)?;
        match persist::load_json::<ShadowFile>(&dir.join("state.json")) {
            Ok(Some(file)) => shadow.file = file,
            Ok(None) => {}
            Err(e) => warnings.push(format!("shadow state ignored: {e}")),
        }
        shadow.reported_last = shadow.file.reported_reserved;
        if let Some(payload) = persist::read_optional(&dir.join("desired.payload"))? {
            match DesiredInput::from_received(
                topics.receive(&topics.state_desired(), &payload),
                &payload,
            ) {
                Some(DesiredInput::Valid { desired, .. }) => {
                    match shadow.tickets.prepare(
                        &desired.tickets,
                        &desired.revoked_ticket_ids,
                        &desired.withdrawn_cases,
                        ring,
                    ) {
                        Ok((book, _)) => shadow.tickets.commit(book),
                        Err(e) => warnings.push(format!("persisted tickets ignored: {e}")),
                    }
                    // A crash between the two writes of `apply` leaves the payload newer
                    // than the state file: the payload wins.
                    if desired.version > shadow.file.desired_version_applied {
                        shadow.file.desired_version_applied = desired.version;
                        shadow.file.desired_ignored_fields = clip_fields(desired.ignored_fields());
                        shadow.file.desired_error = None;
                    }
                    shadow.desired = Some(*desired);
                }
                _ => warnings.push("persisted desired payload is not valid; ignored".to_owned()),
            }
        }
        Ok((shadow, warnings))
    }

    /// Handles one desired-state message (algorithm of section 6.2).
    pub fn handle(
        &mut self,
        input: DesiredInput,
        ring: &KeyRing,
        applier: &dyn ShadowApplier,
    ) -> Result<DesiredOutcome, PersistError> {
        let applied = self.file.desired_version_applied;
        let (desired, payload) = match input {
            DesiredInput::Invalid { version, .. } if version != 0 && version <= applied => {
                return Ok(DesiredOutcome::Ignored { version });
            }
            DesiredInput::Invalid { version, message } => {
                let error = DesiredError::new(version, DesiredErrorCode::InvalidMessage, &message);
                self.set_error(error.clone())?;
                return Ok(DesiredOutcome::Invalid(error));
            }
            DesiredInput::Valid { desired, .. } if desired.version <= applied => {
                return Ok(DesiredOutcome::Ignored {
                    version: desired.version,
                });
            }
            DesiredInput::Valid { desired, payload } => (desired, payload),
        };
        let version = desired.version;
        let (book, replace) = match self.tickets.prepare(
            &desired.tickets,
            &desired.revoked_ticket_ids,
            &desired.withdrawn_cases,
            ring,
        ) {
            Ok(prepared) => prepared,
            Err(e) => {
                let error =
                    DesiredError::new(version, DesiredErrorCode::InvalidMessage, &e.to_string());
                self.set_error(error.clone())?;
                return Ok(DesiredOutcome::Invalid(error));
            }
        };
        if let Err(e) = applier.apply(&desired.sim, &desired.telemetry) {
            let error = DesiredError::new(version, DesiredErrorCode::ApplyFailed, &e.0);
            self.set_error(error.clone())?;
            return Ok(DesiredOutcome::ApplyFailed(error));
        }
        // Commit: payload first (see `open`), then the state file.
        if let Some(dir) = &self.dir {
            persist::write_atomic(&dir.join("desired.payload"), &payload)?;
        }
        self.tickets.commit(book);
        self.file.desired_version_applied = version;
        self.file.desired_ignored_fields = clip_fields(desired.ignored_fields());
        self.file.desired_error = None;
        self.desired = Some(*desired);
        self.save()?;
        Ok(DesiredOutcome::Applied {
            version,
            rejected_tickets: replace.rejected,
        })
    }

    /// Pushes the settings in effect to the runtime (at start-up).
    pub fn reapply(&self, applier: &dyn ShadowApplier) -> Result<(), crate::traits::ApplyRejected> {
        applier.apply(&self.sim(), &self.telemetry())
    }

    /// The next `reported.version`: strictly greater than every version used before, also
    /// across restarts.
    pub fn next_reported_version(&mut self) -> Result<u64, PersistError> {
        let next = self.reported_last + 1;
        if next > self.file.reported_reserved {
            self.file.reported_reserved = next + REPORTED_VERSION_BLOCK - 1;
            self.save()?;
        }
        self.reported_last = next;
        Ok(next)
    }

    /// Last applied desired document.
    #[must_use]
    pub fn desired(&self) -> Option<&ShadowDesired> {
        self.desired.as_ref()
    }

    /// `desired_version_applied`.
    #[must_use]
    pub fn desired_version_applied(&self) -> u64 {
        self.file.desired_version_applied
    }

    /// `desired_ignored_fields`.
    #[must_use]
    pub fn ignored_fields(&self) -> &[String] {
        &self.file.desired_ignored_fields
    }

    /// `desired_error`.
    #[must_use]
    pub fn desired_error(&self) -> Option<&DesiredError> {
        self.file.desired_error.as_ref()
    }

    /// Simulation settings in effect.
    #[must_use]
    pub fn sim(&self) -> ShadowSim {
        self.desired.as_ref().map_or(self.defaults.sim, |d| d.sim)
    }

    /// Telemetry settings in effect.
    #[must_use]
    pub fn telemetry(&self) -> ShadowTelemetry {
        self.desired
            .as_ref()
            .map_or(self.defaults.telemetry, |d| d.telemetry)
    }

    /// Desired cases (empty before any desired state).
    #[must_use]
    pub fn desired_cases(&self) -> &[CaseRef] {
        self.desired.as_ref().map_or(&[], |d| d.cases.as_slice())
    }

    /// The ticket store.
    #[must_use]
    pub fn tickets(&self) -> &TicketBook {
        &self.tickets
    }

    fn set_error(&mut self, error: DesiredError) -> Result<(), PersistError> {
        self.file.desired_error = Some(error);
        self.save()
    }

    fn save(&self) -> Result<(), PersistError> {
        match &self.dir {
            Some(dir) => persist::save_json(&dir.join("state.json"), &self.file),
            None => Ok(()),
        }
    }
}

fn clip_fields(mut fields: Vec<String>) -> Vec<String> {
    fields.truncate(MAX_IGNORED_FIELDS);
    fields
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::persist::test_dir::TestDir;
    use crate::tickets::tests::{seal, ticket_ring, DEVICE, TENANT};
    use crate::traits::SimRuntime;
    use serde_json::json;
    use starkpel_core::ids::{DeviceId, Semver, TenantId};
    use starkpel_scene::test_support::TestSigner;

    pub(crate) fn topics() -> Topics {
        Topics::new(
            TenantId::new(TENANT).unwrap(),
            DeviceId::new(DEVICE).unwrap(),
        )
    }

    pub(crate) fn desired_payload(data: &serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "schema": "shadow-desired/1",
            "tenant_id": TENANT,
            "device_id": DEVICE,
            "boot_id": "3c1f0b9a-6d2e-4f7a-9b8c-5d4e3f2a1b0c",
            "seq": 1,
            "ts": "2026-03-02T09:00:00Z",
            "data": data
        }))
        .unwrap()
    }

    pub(crate) fn desired_data(version: u64, quality: &str, period: u16) -> serde_json::Value {
        json!({
            "version": version,
            "sim": {"quality": quality},
            "telemetry": {"period_s": period},
            "cases": [],
            "software": {"channel": "stable", "target_version": null},
            "tickets": [],
            "revoked_ticket_ids": [],
            "withdrawn_cases": []
        })
    }

    fn input(data: &serde_json::Value) -> DesiredInput {
        let t = topics();
        let payload = desired_payload(data);
        DesiredInput::from_received(t.receive(&t.state_desired(), &payload), &payload).unwrap()
    }

    fn runtime() -> SimRuntime {
        SimRuntime::new(Semver::parse("0.1.0").unwrap())
    }

    fn open(dir: Option<&Path>) -> Shadow {
        Shadow::open(dir, &topics(), ShadowDefaults::default(), &KeyRing::new())
            .unwrap()
            .0
    }

    #[test]
    fn old_repeated_and_jumped_versions() {
        let rt = runtime();
        let ring = KeyRing::new();
        let mut shadow = open(None);
        assert_eq!(shadow.desired_version_applied(), 0);
        assert_eq!(shadow.telemetry().period_s, 10);

        let out = shadow
            .handle(input(&desired_data(3, "high", 30)), &ring, &rt)
            .unwrap();
        assert!(matches!(out, DesiredOutcome::Applied { version: 3, .. }));
        assert_eq!(shadow.telemetry().period_s, 30);
        // Repeated (retained re-delivery) and older versions are ignored.
        for v in [3, 2, 1] {
            let out = shadow
                .handle(input(&desired_data(v, "low", 60)), &ring, &rt)
                .unwrap();
            assert_eq!(out, DesiredOutcome::Ignored { version: v });
            assert!(!out.changes_reported());
        }
        assert_eq!(shadow.sim().quality, Quality::High);
        // A jump (3 -> 9) is applied: versions need not be consecutive.
        let out = shadow
            .handle(input(&desired_data(9, "low", 5)), &ring, &rt)
            .unwrap();
        assert!(matches!(out, DesiredOutcome::Applied { version: 9, .. }));
        assert_eq!(shadow.desired_version_applied(), 9);
        assert_eq!(shadow.sim().quality, Quality::Low);
        assert_eq!(rt.applied().len(), 2);
    }

    #[test]
    fn invalid_and_refused_desired_keep_the_previous_state() {
        let rt = runtime();
        let ring = KeyRing::new();
        let mut shadow = open(None);
        shadow
            .handle(input(&desired_data(4, "high", 30)), &ring, &rt)
            .unwrap();

        // Invalid (period out of range): error with its version, nothing applied.
        let out = shadow
            .handle(input(&desired_data(5, "high", 0)), &ring, &rt)
            .unwrap();
        let DesiredOutcome::Invalid(error) = out else {
            panic!("expected invalid, got {out:?}");
        };
        assert_eq!(error.version, 5);
        assert_eq!(error.code, DesiredErrorCode::InvalidMessage);
        assert_eq!(shadow.desired_version_applied(), 4);
        assert_eq!(shadow.telemetry().period_s, 30);

        // Unreadable JSON: version 0.
        let t = topics();
        let garbage = b"{not json";
        let unreadable =
            DesiredInput::from_received(t.receive(&t.state_desired(), garbage), garbage).unwrap();
        let out = shadow.handle(unreadable, &ring, &rt).unwrap();
        assert!(matches!(out, DesiredOutcome::Invalid(ref e) if e.version == 0));

        // The runtime refuses: apply_failed, version unchanged, settings unchanged.
        rt.refuse_apply(Some("quality not supported by this GPU"));
        let out = shadow
            .handle(input(&desired_data(6, "low", 10)), &ring, &rt)
            .unwrap();
        assert!(matches!(
            out,
            DesiredOutcome::ApplyFailed(ref e) if e.code == DesiredErrorCode::ApplyFailed && e.version == 6
        ));
        assert_eq!(shadow.desired_version_applied(), 4);
        assert_eq!(shadow.sim().quality, Quality::High);
        assert!(shadow.desired_error().is_some());

        // Retried later and accepted: error cleared.
        rt.refuse_apply(None);
        let out = shadow
            .handle(input(&desired_data(6, "low", 10)), &ring, &rt)
            .unwrap();
        assert!(matches!(out, DesiredOutcome::Applied { version: 6, .. }));
        assert!(shadow.desired_error().is_none());
    }

    #[test]
    fn unknown_top_level_members_are_ignored_and_reported() {
        let rt = runtime();
        let mut data = desired_data(2, "medium", 10);
        data["zeta_option"] = json!(1);
        data["display_brightness"] = json!({"level": 0.8});
        let mut shadow = open(None);
        let out = shadow.handle(input(&data), &KeyRing::new(), &rt).unwrap();
        assert!(matches!(out, DesiredOutcome::Applied { version: 2, .. }));
        assert_eq!(
            shadow.ignored_fields(),
            &["display_brightness".to_owned(), "zeta_option".to_owned()]
        );
    }

    #[test]
    fn state_and_tickets_survive_restart_and_versions_never_repeat() {
        let dir = TestDir::new("shadow");
        let signer = TestSigner::generate("ticket-key-1");
        let ring = ticket_ring(&signer);
        let rt = runtime();
        let ticket = json!({
            "ticket_format": 1,
            "ticket_id": "00000000-0000-4000-8000-000000000001",
            "tenant_id": TENANT,
            "device_id": DEVICE,
            "case_id": "0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f",
            "case_version": 1,
            "manifest_sha256": "3230366ae65ae7d4acecba1a5296cc5aaeaca68d84d6499887097b5d7b0b25f5",
            "authorized_users": [{"user_id": "surgeon-a", "role": "surgeon"}],
            "scope_note": "",
            "not_before": "2026-03-02T08:00:00Z",
            "not_after": "2026-03-02T12:00:00Z",
            "issued_at": "2026-03-01T00:00:00Z"
        });
        let mut data = desired_data(7, "high", 20);
        data["tickets"] = json!([seal(&signer, &ticket)]);
        let mut used = Vec::new();
        {
            let (mut shadow, warnings) = Shadow::open(
                Some(dir.path()),
                &topics(),
                ShadowDefaults::default(),
                &ring,
            )
            .unwrap();
            assert!(warnings.is_empty());
            shadow.handle(input(&data), &ring, &rt).unwrap();
            for _ in 0..3 {
                used.push(shadow.next_reported_version().unwrap());
            }
        }
        let (mut shadow, warnings) = Shadow::open(
            Some(dir.path()),
            &topics(),
            ShadowDefaults::default(),
            &ring,
        )
        .unwrap();
        assert!(warnings.is_empty());
        assert_eq!(shadow.desired_version_applied(), 7);
        assert_eq!(shadow.telemetry().period_s, 20);
        assert_eq!(shadow.tickets().accepted().count(), 1);
        // The retained copy of version 7 arriving after reconnecting is ignored.
        assert!(matches!(
            shadow.handle(input(&data), &ring, &rt).unwrap(),
            DesiredOutcome::Ignored { version: 7 }
        ));
        let after = shadow.next_reported_version().unwrap();
        assert!(used.iter().all(|v| *v < after), "{used:?} vs {after}");
        assert_eq!(used, vec![1, 2, 3]);
    }
}
