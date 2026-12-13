"""The case state machine (``docs/06-modelo-de-dominio.md``, section 4.1), as data.

Roles are enforced by the permission matrix per endpoint; this table enforces the states. The
quality-control and approval *rejections* keep the state (a record is kept) and are not listed.
"""

from __future__ import annotations

from dataclasses import dataclass

from ..errors import invalid_transition

DRAFT = "draft"
DEIDENTIFIED = "deidentified"
MODELED = "modeled"
QC_PASSED = "qc_passed"
CLINICALLY_APPROVED = "clinically_approved"
PUBLISHED = "published"
WITHDRAWN = "withdrawn"
ARCHIVED = "archived"

STATES = (DRAFT, DEIDENTIFIED, MODELED, QC_PASSED, CLINICALLY_APPROVED, PUBLISHED, WITHDRAWN, ARCHIVED)


@dataclass(frozen=True)
class Transition:
    action: str
    sources: frozenset[str]
    target: str | None  # None: the state does not change


def _t(action: str, sources: set[str], target: str | None) -> Transition:
    return Transition(action, frozenset(sources), target)


TRANSITIONS: dict[str, Transition] = {t.action: t for t in (
    _t("register_source", {DRAFT}, DEIDENTIFIED),
    _t("upload_bundle", {DEIDENTIFIED, MODELED, QC_PASSED, CLINICALLY_APPROVED, WITHDRAWN}, MODELED),
    _t("qc_pass", {MODELED}, QC_PASSED),
    _t("qc_reject", {MODELED}, None),
    _t("approve", {QC_PASSED}, CLINICALLY_APPROVED),
    _t("reject_approval", {QC_PASSED}, None),
    _t("publish", {CLINICALLY_APPROVED}, PUBLISHED),
    _t("withdraw", {CLINICALLY_APPROVED, PUBLISHED}, WITHDRAWN),
    _t("archive", {WITHDRAWN, PUBLISHED}, ARCHIVED),
    # Metadata edits and deletion (UC-35) are not state changes but are bounded by state too.
    _t("update", set(STATES) - {ARCHIVED}, None),
    _t("delete", set(STATES) - {PUBLISHED}, None),
)}


def check(action: str, current_state: str) -> Transition:
    """The transition ``action`` from ``current_state``; raises a 409 naming the current state."""
    transition = TRANSITIONS[action]
    if current_state not in transition.sources:
        raise invalid_transition(action, current_state)
    return transition


def allowed_actions(current_state: str) -> list[str]:
    return sorted(a for a, t in TRANSITIONS.items() if current_state in t.sources)
