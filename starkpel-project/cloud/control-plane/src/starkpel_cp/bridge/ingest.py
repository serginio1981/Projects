"""What the bridge does with each message a device publishes (``docs/09-nube.md`` section 5.1;
``contracts/specs/mqtt-topics.md`` section 3). Independent of the MQTT client, so it is tested
directly and from the bridge.

For each message, in order: topic shape; strict JSON; ``mqtt-envelope`` (which validates ``data``);
the ``schema`` expected for the topic; ``tenant_id``/``device_id`` equal to the topic; for command
responses, ``data.cmd_id`` equal to the topic level; the device exists in that tenant and is
``active`` (and the tenant is active); not a duplicate ``(boot_id, seq)``. Whatever fails is
discarded and counted by reason; nothing stops the bridge. What passes goes to the domain service
of the module, in a transaction of its own, with the device as the actor.
"""

from __future__ import annotations

import logging
import re
import threading
from collections import Counter, OrderedDict
from dataclasses import dataclass
from typing import Any

from sqlalchemy import select

from ..audit import service as audit
from ..container import Container
from ..context import TenantContext
from ..contracts import StrictJsonError, strict_json_loads
from ..devices.models import Device
from ..security.principal import Principal
from ..security.roles import DEVICE
from ..tenancy.models import Tenant
from ..tenancy.scope import bind_tenant

log = logging.getLogger(__name__)

MAX_PAYLOAD_BYTES = 65536
#: The subscriptions the contract ACL grants the bridge (``mqtt-topics.md`` section 4), and only
#: those: a broker that enforces the ACL refuses a wider filter such as ``starkpel/v1/+/devices/+/#``.
SUBSCRIPTIONS = (
    "starkpel/v1/+/devices/+/presence",
    "starkpel/v1/+/devices/+/state/reported",
    "starkpel/v1/+/devices/+/telemetry/#",
    "starkpel/v1/+/devices/+/events",
    "starkpel/v1/+/devices/+/cmd/res/+",
)
_TOPIC = re.compile(r"^starkpel/v1/([A-Za-z0-9][A-Za-z0-9_-]{0,63})/devices/([A-Za-z0-9][A-Za-z0-9_-]{0,63})/"
                    r"(presence|state/reported|state/desired|telemetry/metrics|telemetry/latency|events|"
                    r"cmd/res/[^/]+|cmd/req/[^/]+)\Z")
_UUID = re.compile(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\Z")
EXPECTED_SCHEMA = {
    "presence": "presence/1",
    "state/reported": "shadow-reported/1",
    "telemetry/metrics": "telemetry-metrics/1",
    "telemetry/latency": "telemetry-latency/1",
    "events": "device-event/1",
    "cmd/res": "command-response/1",
}
RETAINED = {"presence", "state/reported", "state/desired"}
#: Topics the bridge itself publishes. Its subscriptions do not cover them; a message on one of
#: them (for instance from a broker that delivers more than was subscribed) is counted and ignored.
OUTBOUND = {"state/desired", "cmd/req"}


@dataclass(frozen=True)
class Topic:
    tenant_id: str
    device_id: str
    kind: str  # key of EXPECTED_SCHEMA, or an OUTBOUND kind
    cmd_id: str | None = None


def parse_topic(topic: str) -> Topic | None:
    match = _TOPIC.match(topic)
    if match is None:
        return None
    tenant_id, device_id, rest = match.groups()
    if rest.startswith("cmd/"):
        kind, cmd_id = rest.rsplit("/", 1)
        return Topic(tenant_id, device_id, kind, cmd_id)
    return Topic(tenant_id, device_id, rest)


class DeviceContext(TenantContext):
    """Context of a message from a device: the device is the actor."""


class SystemContext(TenantContext):
    """Context of the bridge's own timer work (alerts, expiry): the actor is the system."""

    @property
    def actor(self) -> audit.Actor:
        return audit.Actor("system", "mqtt-bridge")


class Ingestor:
    """Validates and applies device messages. Thread safe; one instance per bridge."""

    def __init__(self, container: Container, dedup_capacity: int = 65536) -> None:
        self.container = container
        self.counters: Counter[str] = Counter()
        self._seen: OrderedDict[tuple[str, str, str, int], None] = OrderedDict()
        self._capacity = dedup_capacity
        self._lock = threading.Lock()

    # --- bookkeeping ------------------------------------------------------------------------
    def _count(self, outcome: str) -> str:
        with self._lock:
            self.counters[outcome] += 1
        return outcome

    def _discard(self, reason: str, topic: str) -> str:
        log.info("discarded MQTT message: reason=%s topic=%s", reason, topic[:200])
        return self._count("discarded:" + reason)

    def _is_duplicate(self, key: tuple[str, str, str, int]) -> bool:
        with self._lock:
            return key in self._seen

    def _remember(self, key: tuple[str, str, str, int]) -> None:
        with self._lock:
            self._seen[key] = None
            self._seen.move_to_end(key)
            while len(self._seen) > self._capacity:
                self._seen.popitem(last=False)

    # --- one message ------------------------------------------------------------------------
    def handle(self, topic: str, payload: bytes) -> str:
        """Process one message; returns the outcome (also counted): ``applied``, ``duplicate``,
        ``stale``, ``ignored``, ``echo`` or ``discarded:<reason>``."""
        parsed = parse_topic(topic)
        if parsed is None:
            return self._discard("topic", topic)
        if parsed.kind in OUTBOUND:
            return self._count("echo")  # our own desired / command requests
        if not payload:
            if parsed.kind in RETAINED:
                return self._count("ignored")  # clearing a retained message is not an error
            return self._discard("empty", topic)
        if len(payload) > MAX_PAYLOAD_BYTES:
            return self._discard("too_large", topic)
        try:
            message = strict_json_loads(payload)
        except StrictJsonError:
            return self._discard("not_json", topic)
        if not isinstance(message, dict):
            return self._discard("envelope", topic)
        if message.get("schema") != EXPECTED_SCHEMA[parsed.kind]:
            return self._discard("schema_mismatch", topic)
        if self.container.schemas.first_issue("mqtt-envelope", message) is not None:
            return self._discard("schema", topic)
        if message["tenant_id"] != parsed.tenant_id or message["device_id"] != parsed.device_id:
            return self._discard("identity", topic)
        data: dict[str, Any] = message["data"]
        if parsed.kind == "cmd/res" and (parsed.cmd_id is None or not _UUID.match(parsed.cmd_id)
                                         or data["cmd_id"] != parsed.cmd_id):
            return self._discard("cmd_id", topic)
        key = (parsed.tenant_id, parsed.device_id, message["boot_id"], message["seq"])
        if self._is_duplicate(key):
            return self._count("duplicate")
        try:
            outcome = self._apply(parsed, message)
        except Exception:
            log.exception("failed to apply an MQTT message on %s", topic[:200])
            return self._count("error")
        if not outcome.startswith("discarded:"):
            self._remember(key)
            return self._count(outcome)
        return self._discard(outcome.split(":", 1)[1], topic)

    def _apply(self, topic: Topic, message: dict[str, Any]) -> str:
        from ..commands import service as commands
        from ..telemetry import service as telemetry

        with self.container.session_factory() as session:
            tenant_active = session.scalars(select(Tenant.id).where(
                Tenant.tenant_id == topic.tenant_id, Tenant.status == "active")).first() is not None
            if not tenant_active:
                return "discarded:unknown_device"
            bind_tenant(session, topic.tenant_id)
            principal = Principal("device", topic.device_id, topic.tenant_id, frozenset({DEVICE}), "mqtt")
            ctx = DeviceContext(session, topic.tenant_id, principal, self.container)
            device = ctx.repo.one_or_none(Device, Device.device_id == topic.device_id)
            if device is None or device.status != "active":
                return "discarded:unknown_device"
            data = message["data"]
            if topic.kind == "presence":
                outcome = telemetry.ingest_presence(ctx, topic.device_id, message["boot_id"], data)
            elif topic.kind == "state/reported":
                outcome = telemetry.ingest_reported(ctx, topic.device_id, data)
            elif topic.kind == "telemetry/metrics":
                outcome = telemetry.ingest_metrics(ctx, topic.device_id, message["boot_id"], message["seq"],
                                                   message["ts"], data)
            elif topic.kind == "telemetry/latency":
                outcome = telemetry.ingest_latency(ctx, topic.device_id, message["boot_id"], message["seq"], data)
            elif topic.kind == "events":
                outcome = telemetry.ingest_event(ctx, topic.device_id, data)
            else:  # cmd/res
                outcome = commands.apply_response(ctx, topic.device_id, data)
                if outcome == "unknown":
                    return "discarded:unknown_command"
                if outcome == "out_of_order":
                    outcome = "stale"
            session.commit()
            return outcome
