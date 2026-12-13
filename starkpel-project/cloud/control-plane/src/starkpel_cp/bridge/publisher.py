"""Draining the outbox towards the broker (``docs/09-nube.md`` section 5.2).

Rows are read in creation order and published with QoS 1 (``state/desired`` retained,
``cmd/req`` not retained); a row is marked ``published`` only after the broker's acknowledgement.
Of ``desired`` only the newest version of each device matters: older unpublished rows become
``superseded``. An expired command becomes ``expired`` and is not published. When the broker does
not acknowledge, the drain stops and the rows wait for the next attempt (nothing is lost while
the broker is down).

The envelope of a cloud -> device message carries the bridge's own ``boot_id`` and ``seq``
(``mqtt-topics.md`` section 3).
"""

from __future__ import annotations

import itertools
import json
import logging
import threading
import uuid
from collections.abc import Callable

from ..clock import rfc3339
from ..container import Container
from ..outbox import service as outbox
from ..outbox.models import OutboxMessage

log = logging.getLogger(__name__)

#: publish(topic, payload, retain) -> True when the broker acknowledged the message.
PublishFn = Callable[[str, bytes, bool], bool]


class OutboxPublisher:
    def __init__(self, container: Container, publish: PublishFn, *, boot_id: str | None = None,
                 batch: int = 100) -> None:
        self.container = container
        self.publish = publish
        self.boot_id = boot_id or str(uuid.uuid4())
        self.batch = batch
        self._seq = itertools.count()
        self._lock = threading.Lock()

    def envelope(self, row: OutboxMessage) -> bytes:
        with self._lock:
            seq = next(self._seq)
        message = {"schema": row.schema, "tenant_id": row.tenant_id, "device_id": row.device_id,
                   "boot_id": self.boot_id, "seq": seq, "ts": rfc3339(self.container.clock.now()),
                   "data": json.loads(row.data)}
        return json.dumps(message, separators=(",", ":"), ensure_ascii=False).encode("utf-8")

    def drain(self) -> tuple[int, bool]:
        """Publish pending rows. Returns ``(published, complete)``; ``complete`` is False when the
        broker failed to acknowledge (the remaining rows stay pending)."""
        published = 0
        with self.container.session_factory() as session:
            for row in outbox.pending(session, self.batch):
                now = self.container.clock.now()
                if row.kind == "desired" and outbox.newer_desired_exists(session, row):
                    row.status = "superseded"
                    session.commit()
                    continue
                if row.kind == "command" and row.expires_at is not None and row.expires_at <= now:
                    row.status = "expired"
                    session.commit()
                    continue
                row.attempts += 1
                ok = False
                try:
                    ok = self.publish(row.topic, self.envelope(row), row.retain)
                except Exception:  # a failure of the client is a failed attempt, never a crash
                    log.exception("publishing outbox row %s failed", row.id)
                if not ok:
                    session.commit()  # keep the attempt count; the row stays pending
                    return published, False
                row.status = "published"
                row.published_at = now
                session.commit()
                published += 1
        return published, True
