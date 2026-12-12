//! Rehearsal tickets: local store and offline session authorization
//! (`specs/signed-documents.md`, section 6; `specs/mqtt-topics.md`, section 6.2).
//!
//! The store is the set of tickets accepted from the last applied `desired`; it is rebuilt from
//! the persisted desired document after a restart (verification is offline and cheap), so the
//! table authorizes sessions without a connection.

use starkpel_core::common::CaseRef;
use starkpel_core::crypto::{
    accept_ticket, select_session_ticket, KeyRing, RehearsalTicket, Sha256Hex, SignedEnvelope,
    TicketError, TicketRejection,
};
use starkpel_core::ids::{CaseId, DeviceId, TenantId, TicketId, UserId};
use starkpel_core::mqtt::{TicketStatus, TicketVerdict, WithdrawnCase};
use starkpel_core::time::Timestamp;
use thiserror::Error;

use crate::clock::ClockStatus;

/// One envelope of `desired.tickets` is malformed: the whole desired document is invalid
/// (step 0 of section 5; no per-ticket result exists).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("ticket {index} has a malformed envelope: {message}")]
pub struct MalformedTicket {
    /// Position in `desired.tickets`.
    pub index: usize,
    /// Detail.
    pub message: String,
}

/// A rejected ticket, for the `ticket_rejected` alarm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedTicket {
    /// Hash of the payload bytes (identifies the entry even when unreadable).
    pub payload_sha256: Sha256Hex,
    /// Contract code.
    pub code: TicketError,
    /// Detail for the log.
    pub detail: String,
}

#[derive(Debug, Clone)]
struct Entry {
    payload_sha256: Sha256Hex,
    /// `None` when rejected.
    ticket: Option<RehearsalTicket>,
    ticket_id: Option<TicketId>,
    error: Option<TicketError>,
}

/// Permission to start a session, granted by one ticket.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionPermit {
    /// Ticket that grants it.
    pub ticket_id: TicketId,
    /// Exact case version.
    pub case: CaseRef,
    /// Scope note to show when the session starts.
    pub scope_note: String,
    /// Users the operator may be chosen among.
    pub authorized_users: Vec<starkpel_core::common::SessionUser>,
    /// End of the ticket window (exclusive).
    pub not_after: Timestamp,
}

/// Why no session may start (typed reason of [`TicketBook::authorize_session`]).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SessionDenial {
    /// The wall clock is not reliable (section 6.3): no ticket authorizes.
    #[error("the table clock is not reliable ({0:?})")]
    ClockUnreliable(ClockStatus),
    /// The case version was withdrawn after its clinical approval.
    #[error("the case version is withdrawn")]
    CaseWithdrawn,
    /// No accepted ticket names exactly this case, version and manifest.
    #[error("no accepted ticket for this exact case version and manifest")]
    NoTicketForCase,
    /// Every ticket for the case is revoked.
    #[error("every ticket for this case is revoked")]
    Revoked,
    /// Tickets for the case exist but none is valid yet.
    #[error("no ticket for this case is valid yet (earliest starts at {earliest})")]
    NotYetValid {
        /// Earliest `not_before` among the candidate tickets.
        earliest: Timestamp,
    },
    /// Tickets for the case exist but all have expired.
    #[error("every ticket for this case has expired")]
    Expired,
    /// The selected ticket does not list this user.
    #[error("user is not authorized by ticket {ticket_id}")]
    UserNotAuthorized {
        /// Ticket selected by the contract rule.
        ticket_id: TicketId,
    },
}

/// Outcome of replacing the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketReplace {
    /// Rejected tickets, in desired order.
    pub rejected: Vec<RejectedTicket>,
}

/// The table's ticket store.
#[derive(Debug, Clone)]
pub struct TicketBook {
    tenant: TenantId,
    device: DeviceId,
    entries: Vec<Entry>,
    revoked: Vec<TicketId>,
    withdrawn: Vec<WithdrawnCase>,
}

impl TicketBook {
    /// An empty store for this table.
    #[must_use]
    pub fn new(tenant: TenantId, device: DeviceId) -> Self {
        Self {
            tenant,
            device,
            entries: Vec::new(),
            revoked: Vec::new(),
            withdrawn: Vec::new(),
        }
    }

    /// Verifies every envelope offline and computes the would-be store without changing
    /// `self` (the desired document is applied as a whole, so nothing changes until the rest
    /// of it is accepted too). Commit with [`TicketBook::commit`].
    pub fn prepare(
        &self,
        envelopes: &[SignedEnvelope],
        revoked: &[TicketId],
        withdrawn: &[WithdrawnCase],
        ring: &KeyRing,
    ) -> Result<(TicketBook, TicketReplace), MalformedTicket> {
        let mut entries = Vec::with_capacity(envelopes.len());
        let mut rejected = Vec::new();
        for (index, envelope) in envelopes.iter().enumerate() {
            // The hash identifies the entry in `reported.tickets[]` even when the ticket is
            // rejected; an undecodable payload is a malformed envelope.
            let raw = envelope
                .payload_bytes_unverified()
                .map_err(|e| MalformedTicket {
                    index,
                    message: e.to_string(),
                })?;
            let payload_sha256 = Sha256Hex::of(&raw);
            match accept_ticket(envelope, ring, &self.tenant, &self.device) {
                Ok(verified) => {
                    let ticket_id = Some(verified.document.ticket_id);
                    entries.push(Entry {
                        payload_sha256,
                        ticket: Some(verified.document),
                        ticket_id,
                        error: None,
                    });
                }
                Err(TicketRejection::MalformedEnvelope(e)) => {
                    return Err(MalformedTicket {
                        index,
                        message: e.to_string(),
                    })
                }
                Err(TicketRejection::Rejected { code, detail }) => {
                    entries.push(Entry {
                        payload_sha256,
                        ticket: None,
                        ticket_id: readable_ticket_id(&raw),
                        error: Some(code),
                    });
                    rejected.push(RejectedTicket {
                        payload_sha256,
                        code,
                        detail,
                    });
                }
            }
        }
        let book = TicketBook {
            tenant: self.tenant.clone(),
            device: self.device.clone(),
            entries,
            revoked: revoked.to_vec(),
            withdrawn: withdrawn.to_vec(),
        };
        Ok((book, TicketReplace { rejected }))
    }

    /// Replaces the store with a prepared one.
    pub fn commit(&mut self, prepared: TicketBook) {
        *self = prepared;
    }

    /// `reported.tickets[]`: one entry per desired ticket, same order.
    #[must_use]
    pub fn statuses(&self) -> Vec<TicketStatus> {
        self.entries
            .iter()
            .map(|e| TicketStatus {
                payload_sha256: e.payload_sha256,
                ticket_id: e.ticket_id,
                status: if e.ticket.is_some() {
                    TicketVerdict::Accepted
                } else {
                    TicketVerdict::Rejected
                },
                error: e.error,
                revoked: e.ticket_id.is_some_and(|id| self.revoked.contains(&id)),
            })
            .collect()
    }

    /// Accepted tickets.
    pub fn accepted(&self) -> impl Iterator<Item = &RehearsalTicket> {
        self.entries.iter().filter_map(|e| e.ticket.as_ref())
    }

    /// Withdrawn case versions.
    #[must_use]
    pub fn withdrawn(&self) -> &[WithdrawnCase] {
        &self.withdrawn
    }

    /// True when this case version is withdrawn.
    #[must_use]
    pub fn is_withdrawn(&self, case_id: &CaseId, case_version: u32) -> bool {
        self.withdrawn
            .iter()
            .any(|w| &w.case_id == case_id && w.case_version == case_version)
    }

    /// Session permit for `case` at `now` regardless of the user (section 6.2), or the reason
    /// there is none.
    pub fn permit(
        &self,
        case: &CaseRef,
        now: &Timestamp,
        clock: ClockStatus,
    ) -> Result<SessionPermit, SessionDenial> {
        if !clock.is_reliable() {
            return Err(SessionDenial::ClockUnreliable(clock));
        }
        let withdrawn: Vec<(CaseId, u32)> = self
            .withdrawn
            .iter()
            .map(|w| (w.case_id, w.case_version))
            .collect();
        if let Some(ticket) =
            select_session_ticket(self.accepted(), case, now, &self.revoked, &withdrawn, true)
        {
            return Ok(SessionPermit {
                ticket_id: ticket.ticket_id,
                case: *case,
                scope_note: ticket.scope_note.clone(),
                authorized_users: ticket.authorized_users.clone(),
                not_after: ticket.not_after.clone(),
            });
        }
        Err(self.diagnose(case, now))
    }

    /// `authorize_session(case, user, now)`: the permit when the ticket selected by the
    /// contract rule lists `user`, otherwise the typed reason.
    pub fn authorize_session(
        &self,
        case: &CaseRef,
        user: &UserId,
        now: &Timestamp,
        clock: ClockStatus,
    ) -> Result<SessionPermit, SessionDenial> {
        let permit = self.permit(case, now, clock)?;
        if permit.authorized_users.iter().any(|u| &u.user_id == user) {
            Ok(permit)
        } else {
            Err(SessionDenial::UserNotAuthorized {
                ticket_id: permit.ticket_id,
            })
        }
    }

    /// Most specific reason, when [`select_session_ticket`] found nothing and the clock is
    /// reliable.
    fn diagnose(&self, case: &CaseRef, now: &Timestamp) -> SessionDenial {
        if self.is_withdrawn(&case.case_id, case.case_version) {
            return SessionDenial::CaseWithdrawn;
        }
        let for_case: Vec<&RehearsalTicket> =
            self.accepted().filter(|t| &t.case_ref() == case).collect();
        if for_case.is_empty() {
            return SessionDenial::NoTicketForCase;
        }
        let live: Vec<&&RehearsalTicket> = for_case
            .iter()
            .filter(|t| !self.revoked.contains(&t.ticket_id))
            .collect();
        if live.is_empty() {
            return SessionDenial::Revoked;
        }
        let earliest_future = live
            .iter()
            .filter(|t| now < &t.not_before)
            .map(|t| t.not_before.clone())
            .min();
        match earliest_future {
            Some(earliest) => SessionDenial::NotYetValid { earliest },
            None => SessionDenial::Expired,
        }
    }
}

/// Best-effort `ticket_id` of a rejected payload (reported when readable).
fn readable_ticket_id(raw: &[u8]) -> Option<TicketId> {
    let value: serde_json::Value = serde_json::from_slice(raw).ok()?;
    TicketId::parse(value.get("ticket_id")?.as_str()?).ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use starkpel_core::crypto::KeyUsage;
    use starkpel_core::ids::KeyId;
    use starkpel_scene::test_support::TestSigner;

    pub(crate) const TENANT: &str = "acme";
    pub(crate) const DEVICE: &str = "table-01";
    const CASE_ID: &str = "0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f";
    const MANIFEST: &str = "1111111111111111111111111111111111111111111111111111111111111111";

    pub(crate) fn ticket_ring(signer: &TestSigner) -> KeyRing {
        let mut ring = KeyRing::new();
        ring.insert(
            signer.key_id().clone(),
            &signer.public_key(),
            &[KeyUsage::Ticket, KeyUsage::Ota, KeyUsage::Bundle],
        )
        .unwrap();
        ring
    }

    pub(crate) fn seal(signer: &TestSigner, doc: &serde_json::Value) -> SignedEnvelope {
        let bytes = serde_json::to_vec(doc).unwrap();
        SignedEnvelope::from_parts(&bytes, &signer.sign(&bytes), signer.key_id().clone())
    }

    fn ticket_doc(id: &str, not_before: &str, not_after: &str) -> serde_json::Value {
        json!({
            "ticket_format": 1,
            "ticket_id": id,
            "tenant_id": TENANT,
            "device_id": DEVICE,
            "case_id": CASE_ID,
            "case_version": 3,
            "manifest_sha256": MANIFEST,
            "authorized_users": [
                {"user_id": "surgeon-a", "role": "surgeon"},
                {"user_id": "engineer-b", "role": "case_engineer"}
            ],
            "scope_note": "Rehearsal only.",
            "not_before": not_before,
            "not_after": not_after,
            "issued_at": "2026-03-01T00:00:00Z"
        })
    }

    const T1: &str = "00000000-0000-4000-8000-000000000001";
    const T2: &str = "00000000-0000-4000-8000-000000000002";

    fn case() -> CaseRef {
        CaseRef {
            case_id: CaseId::parse(CASE_ID).unwrap(),
            case_version: 3,
            manifest_sha256: Sha256Hex::parse(MANIFEST).unwrap(),
        }
    }

    fn ts(text: &str) -> Timestamp {
        Timestamp::parse(text).unwrap()
    }

    fn user(text: &str) -> UserId {
        UserId::new(text).unwrap()
    }

    fn book() -> TicketBook {
        TicketBook::new(TenantId::new(TENANT).unwrap(), DeviceId::new(DEVICE).unwrap())
    }

    fn load(
        envelopes: &[SignedEnvelope],
        revoked: &[TicketId],
        withdrawn: &[WithdrawnCase],
        ring: &KeyRing,
    ) -> (TicketBook, TicketReplace) {
        let mut b = book();
        let (prepared, outcome) = b.prepare(envelopes, revoked, withdrawn, ring).unwrap();
        b.commit(prepared);
        (b, outcome)
    }

    const NOW: &str = "2026-03-02T10:00:00Z";

    #[test]
    fn valid_ticket_authorizes_listed_user_only() {
        let signer = TestSigner::generate("ticket-key-1");
        let ring = ticket_ring(&signer);
        let env = seal(
            &signer,
            &ticket_doc(T1, "2026-03-02T08:00:00Z", "2026-03-02T12:00:00Z"),
        );
        let (b, outcome) = load(&[env], &[], &[], &ring);
        assert!(outcome.rejected.is_empty());
        let permit = b
            .authorize_session(&case(), &user("surgeon-a"), &ts(NOW), ClockStatus::Reliable)
            .unwrap();
        assert_eq!(permit.ticket_id.to_string(), T1);
        assert_eq!(permit.scope_note, "Rehearsal only.");
        assert_eq!(
            b.authorize_session(&case(), &user("visitor-z"), &ts(NOW), ClockStatus::Reliable),
            Err(SessionDenial::UserNotAuthorized {
                ticket_id: TicketId::parse(T1).unwrap()
            })
        );
        let statuses = b.statuses();
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].status, TicketVerdict::Accepted);
        assert!(!statuses[0].revoked);
    }

    #[test]
    fn every_denial_cause() {
        let signer = TestSigner::generate("ticket-key-1");
        let ring = ticket_ring(&signer);
        let env = seal(
            &signer,
            &ticket_doc(T1, "2026-03-02T08:00:00Z", "2026-03-02T12:00:00Z"),
        );
        let (b, _) = load(std::slice::from_ref(&env), &[], &[], &ring);
        let surgeon = user("surgeon-a");

        // Clock never synchronised, and rolled back.
        for status in [ClockStatus::NeverSynchronised, ClockStatus::RolledBack] {
            assert_eq!(
                b.authorize_session(&case(), &surgeon, &ts(NOW), status),
                Err(SessionDenial::ClockUnreliable(status))
            );
        }
        // Not valid yet (boundary: not_before is inclusive).
        assert_eq!(
            b.authorize_session(
                &case(),
                &surgeon,
                &ts("2026-03-02T07:59:59Z"),
                ClockStatus::Reliable
            ),
            Err(SessionDenial::NotYetValid {
                earliest: ts("2026-03-02T08:00:00Z")
            })
        );
        assert!(b
            .authorize_session(
                &case(),
                &surgeon,
                &ts("2026-03-02T08:00:00Z"),
                ClockStatus::Reliable
            )
            .is_ok());
        // Expired (boundary: not_after is exclusive).
        assert_eq!(
            b.authorize_session(
                &case(),
                &surgeon,
                &ts("2026-03-02T12:00:00Z"),
                ClockStatus::Reliable
            ),
            Err(SessionDenial::Expired)
        );
        // Another version, and another manifest of the same version.
        let mut other = case();
        other.case_version = 4;
        assert_eq!(
            b.authorize_session(&other, &surgeon, &ts(NOW), ClockStatus::Reliable),
            Err(SessionDenial::NoTicketForCase)
        );
        let mut other = case();
        other.manifest_sha256 = Sha256Hex::of(b"other manifest");
        assert_eq!(
            b.authorize_session(&other, &surgeon, &ts(NOW), ClockStatus::Reliable),
            Err(SessionDenial::NoTicketForCase)
        );
        // Revoked.
        let (revoked, _) = load(
            std::slice::from_ref(&env),
            &[TicketId::parse(T1).unwrap()],
            &[],
            &ring,
        );
        assert_eq!(
            revoked.authorize_session(&case(), &surgeon, &ts(NOW), ClockStatus::Reliable),
            Err(SessionDenial::Revoked)
        );
        assert!(revoked.statuses()[0].revoked);
        // Withdrawn case version.
        let withdrawn = WithdrawnCase {
            case_id: case().case_id,
            case_version: 3,
            withdrawn_at: ts("2026-03-02T09:00:00Z"),
        };
        let (w, _) = load(std::slice::from_ref(&env), &[], &[withdrawn], &ring);
        assert_eq!(
            w.authorize_session(&case(), &surgeon, &ts(NOW), ClockStatus::Reliable),
            Err(SessionDenial::CaseWithdrawn)
        );
        // Empty store.
        assert_eq!(
            book().authorize_session(&case(), &surgeon, &ts(NOW), ClockStatus::Reliable),
            Err(SessionDenial::NoTicketForCase)
        );
    }

    #[test]
    fn rejected_tickets_are_reported_and_never_authorize() {
        let signer = TestSigner::generate("ticket-key-1");
        let stranger = TestSigner::generate("ticket-key-9");
        let ring = ticket_ring(&signer);
        let good = ticket_doc(T1, "2026-03-02T08:00:00Z", "2026-03-02T12:00:00Z");

        let mut tampered = seal(&signer, &good);
        let mut doc = good.clone();
        doc["case_version"] = json!(4);
        tampered.payload =
            starkpel_core::crypto::base64url_encode(&serde_json::to_vec(&doc).unwrap());

        let unknown = seal(&stranger, &good);
        let mut wrong_tenant = good.clone();
        wrong_tenant["tenant_id"] = json!("other-tenant");
        let mut wrong_device = good.clone();
        wrong_device["device_id"] = json!("table-99");
        let mut inverted = good.clone();
        inverted["not_after"] = json!("2026-03-02T08:00:00Z");
        let mut repeated = good.clone();
        repeated["authorized_users"] = json!([
            {"user_id": "surgeon-a", "role": "surgeon"},
            {"user_id": "surgeon-a", "role": "case_engineer"}
        ]);
        let mut future_format = good.clone();
        future_format["ticket_format"] = json!(2);

        let envelopes = vec![
            tampered,
            unknown,
            seal(&signer, &wrong_tenant),
            seal(&signer, &wrong_device),
            seal(&signer, &inverted),
            seal(&signer, &repeated),
            seal(&signer, &future_format),
        ];
        let (b, outcome) = load(&envelopes, &[], &[], &ring);
        let codes: Vec<TicketError> = outcome.rejected.iter().map(|r| r.code).collect();
        assert_eq!(
            codes,
            vec![
                TicketError::SignatureInvalid,
                TicketError::UnknownKey,
                TicketError::WrongTenant,
                TicketError::WrongDevice,
                TicketError::PayloadInvalid,
                TicketError::PayloadInvalid,
                TicketError::UnsupportedFormat,
            ]
        );
        let statuses = b.statuses();
        assert_eq!(statuses.len(), envelopes.len());
        assert!(statuses
            .iter()
            .all(|s| s.status == TicketVerdict::Rejected && s.error.is_some()));
        assert_eq!(b.accepted().count(), 0);
        assert_eq!(
            b.authorize_session(
                &case(),
                &user("surgeon-a"),
                &ts(NOW),
                ClockStatus::Reliable
            ),
            Err(SessionDenial::NoTicketForCase)
        );
    }

    #[test]
    fn latest_not_after_wins_and_ties_pick_smallest_id() {
        let signer = TestSigner::generate("ticket-key-1");
        let ring = ticket_ring(&signer);
        let mut late = ticket_doc(T2, "2026-03-02T08:00:00Z", "2026-03-02T18:00:00Z");
        late["authorized_users"] = json!([{"user_id": "engineer-b", "role": "case_engineer"}]);
        let early = ticket_doc(T1, "2026-03-02T08:00:00Z", "2026-03-02T12:00:00Z");
        let (b, _) = load(
            &[seal(&signer, &early), seal(&signer, &late)],
            &[],
            &[],
            &ring,
        );
        // The later ticket is selected, and it does not list surgeon-a.
        assert_eq!(
            b.authorize_session(
                &case(),
                &user("surgeon-a"),
                &ts(NOW),
                ClockStatus::Reliable
            ),
            Err(SessionDenial::UserNotAuthorized {
                ticket_id: TicketId::parse(T2).unwrap()
            })
        );
        let tie = ticket_doc(T1, "2026-03-02T08:00:00Z", "2026-03-02T18:00:00Z");
        let (b, _) = load(&[seal(&signer, &late), seal(&signer, &tie)], &[], &[], &ring);
        let permit = b.permit(&case(), &ts(NOW), ClockStatus::Reliable).unwrap();
        assert_eq!(permit.ticket_id.to_string(), T1);
    }

    #[test]
    fn prepare_does_not_touch_the_current_store() {
        let signer = TestSigner::generate("ticket-key-1");
        let ring = ticket_ring(&signer);
        let env = seal(
            &signer,
            &ticket_doc(T1, "2026-03-02T08:00:00Z", "2026-03-02T12:00:00Z"),
        );
        let (b, _) = load(&[env], &[], &[], &ring);
        let (_discarded, _) = b.prepare(&[], &[], &[], &ring).unwrap();
        assert_eq!(b.accepted().count(), 1);
        let bad = SignedEnvelope {
            payload: "!!".into(),
            sig: "AA".into(),
            key_id: KeyId::new("ticket-key-1").unwrap(),
        };
        assert!(b.prepare(&[bad], &[], &[], &ring).is_err());
    }
}
