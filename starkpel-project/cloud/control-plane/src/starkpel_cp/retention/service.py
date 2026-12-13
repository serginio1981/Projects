"""Deletion of a case with its bundles (UC-35).

1. Logical deletion, committed at once: the case disappears from every query, a
   :class:`DeletionRecord` (identifiers and hashes only) is written, and the audit log records who
   deleted which ``case_id`` (no case content).
2. Physical deletion: the stored objects of every bundle, then the database rows of the case.
   If the store fails, the record stays ``pending`` and :func:`retry_pending` finishes it later.
"""

from __future__ import annotations

import logging
from datetime import datetime

from sqlalchemy import delete, select
from sqlalchemy.orm import Session, sessionmaker

from ..audit import service as audit
from ..bundles.models import Bundle, BundleBlob
from ..cases import state as sm
from ..cases.models import Case, CaseTransition, ClinicalApproval, QcReview
from ..context import TenantContext
from ..storage.base import ObjectStore, StorageError
from ..tenancy.scope import bind_tenant
from .models import DeletionRecord

log = logging.getLogger(__name__)
SYSTEM_ACTOR = audit.Actor("system", "retention")


def delete_case(ctx: TenantContext, case: Case, reason: str) -> DeletionRecord:
    sm.check("delete", case.state)
    for hook in ctx.container.hooks.before_case_deleted:
        hook(ctx, case)
    bundles = ctx.repo.all(Bundle, Bundle.case_id == case.case_id, order_by=Bundle.id)
    now = ctx.now()
    record = DeletionRecord(resource_type="case", resource_id=case.case_id, requested_by=ctx.principal.subject,
                            requested_at=now, reason=reason, manifest_sha256s=[b.manifest_sha256 for b in bundles],
                            storage_prefixes=[b.storage_prefix for b in bundles], physical_status="pending",
                            attempts=0)
    ctx.repo.add(record)
    case.deleted_at = now
    ctx.session.flush()
    ctx.audit("case.delete", "case", case.case_id, code=reason)
    ctx.session.commit()
    purge(ctx.session, ctx.tenant_id, record, ctx.container.storage, ctx.now(), request_id=ctx.request_id)
    return record


def purge(session: Session, tenant_id: str, record: DeletionRecord, storage: ObjectStore, now: datetime,
          request_id: str | None = None) -> bool:
    """Remove the objects and rows of a logically deleted case; commits. True when done."""
    record.attempts += 1
    try:
        for prefix in record.storage_prefixes:
            storage.delete_prefix(prefix)
    except StorageError:
        log.warning("physical deletion pending: storage error (tenant=%s, resource=%s)", tenant_id,
                    record.resource_id)
        session.commit()
        return False
    case_id = record.resource_id
    hashes = list(record.manifest_sha256s)
    if hashes:
        session.execute(delete(BundleBlob).where(BundleBlob.tenant_id == tenant_id,
                                                 BundleBlob.manifest_sha256.in_(hashes)))
    for model in (Bundle, QcReview, ClinicalApproval, CaseTransition):
        session.execute(delete(model).where(model.tenant_id == tenant_id, model.case_id == case_id))
    case = session.scalars(select(Case).where(Case.tenant_id == tenant_id, Case.case_id == case_id)).one_or_none()
    if case is not None:
        session.delete(case)
    record.physical_status = "done"
    record.completed_at = now
    audit.append(session, tenant_id, actor=SYSTEM_ACTOR, action="case.purge", resource_type="case",
                 resource_id=case_id, outcome="success", at=now, request_id=request_id)
    session.commit()
    return True


def retry_pending(session_factory: sessionmaker[Session], tenant_id: str, storage: ObjectStore,
                  now: datetime) -> int:
    """Finish pending physical deletions of one tenant (for a periodic task). Returns how many finished."""
    finished = 0
    with session_factory() as session:
        bind_tenant(session, tenant_id)
        pending = session.scalars(select(DeletionRecord).where(DeletionRecord.tenant_id == tenant_id,
                                                               DeletionRecord.physical_status == "pending")).all()
        for record in pending:
            finished += purge(session, tenant_id, record, storage, now)
    return finished
