//! Rehearsal ticket (`rehearsal-ticket.schema.json`, `specs/signed-documents.md`, section 6).

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{open_signed, KeyRing, KeyUsage, Sha256Hex, SignedDocCode, SignedDocError};
use super::{SignedDocument, SignedEnvelope, Verified};
use crate::common::{check_case_version, CaseRef, SessionUser};
use crate::error::{check, ContractError, Validate};
use crate::ids::{CaseId, DeviceId, TenantId, TicketId, UserId};
use crate::serde_util::ConstU32;
use crate::time::Timestamp;

/// Authorizes rehearsing **one exact version of a case on one table** during a time window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RehearsalTicket {
    /// Format version (always 1).
    pub ticket_format: ConstU32<1>,
    /// Ticket identifier.
    pub ticket_id: TicketId,
    /// Issuing tenant.
    pub tenant_id: TenantId,
    /// The only table on which the ticket is valid.
    pub device_id: DeviceId,
    /// Authorized case.
    pub case_id: CaseId,
    /// Authorized case version.
    pub case_version: u32,
    /// SHA-256 of the exact bytes of the authorized `manifest.json`.
    pub manifest_sha256: Sha256Hex,
    /// People authorized; the operator is chosen among them (1 to 16).
    pub authorized_users: Vec<SessionUser>,
    /// Scope and restrictions stated in the clinical approval; shown when the session starts.
    pub scope_note: String,
    /// Start of validity (inclusive).
    pub not_before: Timestamp,
    /// End of validity (exclusive).
    pub not_after: Timestamp,
    /// When the ticket was issued.
    pub issued_at: Timestamp,
}

impl SignedDocument for RehearsalTicket {
    const USAGE: KeyUsage = KeyUsage::Ticket;
    const FORMAT_MEMBER: &'static str = "ticket_format";
}

impl Validate for RehearsalTicket {
    fn validate(&self) -> Result<(), ContractError> {
        check_case_version("case_version", self.case_version)?;
        check::min_items("authorized_users", self.authorized_users.len(), 1)?;
        check::max_items("authorized_users", self.authorized_users.len(), 16)?;
        check::str_len("scope_note", &self.scope_note, 0, 1000)
    }
}

str_enum! {
    /// Error codes of a rejected ticket (`shadow-reported.tickets[].error`).
    pub enum TicketError {
        SignatureInvalid => "signature_invalid",
        UnknownKey => "unknown_key",
        PayloadInvalid => "payload_invalid",
        UnsupportedFormat => "unsupported_format",
        WrongTenant => "wrong_tenant",
        WrongDevice => "wrong_device",
    }
}

impl From<SignedDocCode> for TicketError {
    fn from(code: SignedDocCode) -> Self {
        match code {
            SignedDocCode::UnknownKey => TicketError::UnknownKey,
            SignedDocCode::SignatureInvalid => TicketError::SignatureInvalid,
            SignedDocCode::PayloadInvalid => TicketError::PayloadInvalid,
            SignedDocCode::UnsupportedFormat => TicketError::UnsupportedFormat,
        }
    }
}

/// Why a ticket envelope was not accepted by a table.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TicketRejection {
    /// The envelope is malformed (step 0): the whole `desired` message is invalid and there is
    /// no per-ticket result.
    #[error("malformed envelope: {0}")]
    MalformedEnvelope(ContractError),
    /// The ticket is rejected with a per-ticket code, reported in `reported.tickets[]`.
    #[error("ticket rejected: {code} ({detail})")]
    Rejected {
        /// Contract code.
        code: TicketError,
        /// Detail for the log.
        detail: String,
    },
}

impl TicketRejection {
    fn rejected(code: TicketError, detail: impl Into<String>) -> Self {
        TicketRejection::Rejected {
            code,
            detail: detail.into(),
        }
    }

    /// The per-ticket code, if there is one.
    #[must_use]
    pub fn code(&self) -> Option<TicketError> {
        match self {
            TicketRejection::MalformedEnvelope(_) => None,
            TicketRejection::Rejected { code, .. } => Some(*code),
        }
    }
}

/// Why an accepted ticket does not grant a session permit for a case at a given instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum TicketDenial {
    /// The ticket is for another case, case version or manifest.
    #[error("ticket is for a different case, version or manifest")]
    WrongCase,
    /// `now` is before `not_before`.
    #[error("ticket is not valid yet")]
    NotYetValid,
    /// `now` is at or after `not_after`.
    #[error("ticket has expired")]
    Expired,
}

impl RehearsalTicket {
    /// The exact case version this ticket authorizes.
    #[must_use]
    pub fn case_ref(&self) -> CaseRef {
        CaseRef {
            case_id: self.case_id,
            case_version: self.case_version,
            manifest_sha256: self.manifest_sha256,
        }
    }

    /// Context checks of section 6.1, in contract order: tenant, device, then the rules the
    /// schema cannot express (`not_after` later than `not_before`, no repeated `user_id`).
    pub fn check_acceptance(
        &self,
        tenant: &TenantId,
        device: &DeviceId,
    ) -> Result<(), TicketRejection> {
        if &self.tenant_id != tenant {
            return Err(TicketRejection::rejected(
                TicketError::WrongTenant,
                "issued by another tenant",
            ));
        }
        if &self.device_id != device {
            return Err(TicketRejection::rejected(
                TicketError::WrongDevice,
                "issued for another device",
            ));
        }
        if self.not_after <= self.not_before {
            return Err(TicketRejection::rejected(
                TicketError::PayloadInvalid,
                "not_after is not later than not_before",
            ));
        }
        let users = &self.authorized_users;
        if users
            .iter()
            .enumerate()
            .any(|(i, u)| users[..i].iter().any(|v| v.user_id == u.user_id))
        {
            return Err(TicketRejection::rejected(
                TicketError::PayloadInvalid,
                "a user_id is repeated in authorized_users",
            ));
        }
        Ok(())
    }

    /// Validity window: `not_before <= now < not_after`, compared as instants.
    pub fn check_validity(&self, now: &Timestamp) -> Result<(), TicketDenial> {
        if now < &self.not_before {
            Err(TicketDenial::NotYetValid)
        } else if now >= &self.not_after {
            Err(TicketDenial::Expired)
        } else {
            Ok(())
        }
    }

    /// Whether this ticket grants a session permit for `case` at `now` (conditions 1 and 4 of
    /// section 6.2; revocation, withdrawal and clock reliability are checked by
    /// [`select_session_ticket`]).
    pub fn check_for_session(&self, case: &CaseRef, now: &Timestamp) -> Result<(), TicketDenial> {
        if &self.case_ref() != case {
            return Err(TicketDenial::WrongCase);
        }
        self.check_validity(now)
    }

    /// True when `user` is one of the authorized users.
    #[must_use]
    pub fn authorizes_user(&self, user: &UserId) -> bool {
        self.authorized_users.iter().any(|u| &u.user_id == user)
    }
}

/// Full acceptance of a ticket received in `desired.tickets` (section 6.1): verification steps
/// 0 to 5 with a key of usage `ticket`, then the context checks.
///
/// Validity in time, the case and the user are **not** checked here.
pub fn accept_ticket(
    envelope: &SignedEnvelope,
    ring: &KeyRing,
    tenant: &TenantId,
    device: &DeviceId,
) -> Result<Verified<RehearsalTicket>, TicketRejection> {
    let verified = open_signed::<RehearsalTicket>(envelope, ring).map_err(|e| match e.code() {
        Some(code) => TicketRejection::rejected(code.into(), e.to_string()),
        None => match e {
            SignedDocError::Envelope(super::EnvelopeError::Malformed(inner)) => {
                TicketRejection::MalformedEnvelope(inner)
            }
            // `code()` is `None` only for a malformed envelope; keep a safe fallback.
            other => TicketRejection::rejected(TicketError::PayloadInvalid, other.to_string()),
        },
    })?;
    verified.document.check_acceptance(tenant, device)?;
    Ok(verified)
}

/// Chooses the ticket that grants the session permit for `case` (section 6.2), or `None`.
///
/// `accepted` are tickets that already passed [`accept_ticket`]. A ticket qualifies when it is
/// for exactly `case`, is not revoked, the case version is not withdrawn, `now` is inside its
/// window and the table clock is reliable. Among several, the one with the latest `not_after`
/// wins; on a tie, the smallest `ticket_id` in lexicographic order of the canonical text.
#[must_use]
pub fn select_session_ticket<'a>(
    accepted: impl IntoIterator<Item = &'a RehearsalTicket>,
    case: &CaseRef,
    now: &Timestamp,
    revoked_ticket_ids: &[TicketId],
    withdrawn_cases: &[(CaseId, u32)],
    clock_reliable: bool,
) -> Option<&'a RehearsalTicket> {
    if !clock_reliable || withdrawn_cases.contains(&(case.case_id, case.case_version)) {
        return None;
    }
    accepted
        .into_iter()
        .filter(|t| !revoked_ticket_ids.contains(&t.ticket_id))
        .filter(|t| t.check_for_session(case, now).is_ok())
        // Latest `not_after` first; among equals the smallest id, hence the reversed comparison
        // of the identifiers.
        .max_by(|a, b| {
            a.not_after
                .cmp(&b.not_after)
                .then_with(|| b.ticket_id.to_string().cmp(&a.ticket_id.to_string()))
        })
}
