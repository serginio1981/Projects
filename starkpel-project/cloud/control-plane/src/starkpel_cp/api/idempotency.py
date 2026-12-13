"""Idempotent creations (``Idempotency-Key`` header, EC-6).

A creation that carries a key stores its response in the same transaction as the creation. Repeating
the request with the same key and the same method, path and body returns the stored response
(header ``Idempotent-Replayed: true``) without creating anything; the same key with a different
request is refused (422 ``idempotency_key_reused``). Keys are scoped to the caller (tenant or
platform, and subject). Only successful responses are stored: a failed attempt can be retried.
Records are not purged in v0.1.
"""

from __future__ import annotations

import hashlib
import json
import re
from datetime import datetime
from typing import Any

from fastapi import Request
from fastapi.responses import JSONResponse
from sqlalchemy import JSON, Integer, String, Text, UniqueConstraint, select
from sqlalchemy.orm import Mapped, Session, mapped_column

from ..db import Base, PkType, UTCDateTime
from ..errors import bad_request, unprocessable

HEADER = "Idempotency-Key"
_KEY_PATTERN = re.compile(r"^[A-Za-z0-9._:-]{1,255}\Z")
_REPLAYED_HEADERS = ("etag", "location")


class IdempotencyRecord(Base):
    """Not a tenant-owned table: rows are keyed by the caller's scope (``t:<tenant>`` or ``platform``)
    and subject, both taken from the verified token, and every lookup filters on both."""

    __tablename__ = "idempotency_records"
    __table_args__ = (UniqueConstraint("scope", "subject", "idem_key"),)

    id: Mapped[int] = mapped_column(PkType, primary_key=True, autoincrement=True)
    scope: Mapped[str] = mapped_column(String(80), nullable=False)
    subject: Mapped[str] = mapped_column(String(128), nullable=False)
    idem_key: Mapped[str] = mapped_column(String(255), nullable=False)
    fingerprint: Mapped[str] = mapped_column(String(64), nullable=False)
    status_code: Mapped[int] = mapped_column(Integer, nullable=False)
    body: Mapped[str] = mapped_column(Text, nullable=False)
    headers: Mapped[dict[str, Any]] = mapped_column(JSON, nullable=False)
    created_at: Mapped[datetime] = mapped_column(UTCDateTime(), nullable=False)


class Idempotency:
    """Idempotency of one creation request."""

    def __init__(self, request: Request, session: Session, scope: str, subject: str) -> None:
        key = request.headers.get(HEADER)
        if key is not None and not _KEY_PATTERN.match(key):
            raise bad_request("invalid_idempotency_key", "Idempotency-Key: 1 to 255 of [A-Za-z0-9._:-]")
        self.key = key
        self.session = session
        self.scope = scope
        self.subject = subject
        body_sha = getattr(request.state, "body_sha256", hashlib.sha256(b"").hexdigest())
        material = f"{request.method}\n{request.url.path}\n{body_sha}".encode()
        self.fingerprint = hashlib.sha256(material).hexdigest()

    def replay(self) -> JSONResponse | None:
        """The stored response of an earlier identical request, or None."""
        if self.key is None:
            return None
        record = self.session.scalars(
            select(IdempotencyRecord).where(
                IdempotencyRecord.scope == self.scope,
                IdempotencyRecord.subject == self.subject,
                IdempotencyRecord.idem_key == self.key,
            )
        ).one_or_none()
        if record is None:
            return None
        if record.fingerprint != self.fingerprint:
            raise unprocessable("idempotency_key_reused", "this Idempotency-Key was used for a different request")
        headers = dict(record.headers)
        headers["Idempotent-Replayed"] = "true"
        return JSONResponse(json.loads(record.body), status_code=record.status_code, headers=headers)

    def remember(self, response: JSONResponse, now: datetime) -> None:
        """Store ``response`` in the current transaction (call before committing)."""
        if self.key is None:
            return
        headers = {name: response.headers[name] for name in _REPLAYED_HEADERS if name in response.headers}
        self.session.add(IdempotencyRecord(
            scope=self.scope, subject=self.subject, idem_key=self.key, fingerprint=self.fingerprint,
            status_code=response.status_code, body=bytes(response.body).decode("utf-8"), headers=headers,
            created_at=now,
        ))
