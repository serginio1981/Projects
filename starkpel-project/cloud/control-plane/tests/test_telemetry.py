"""Telemetry series and alerts with simulated time (injected clock), through the bridge's message
path (``Ingestor``) without a broker; the broker path is covered in ``test_bridge.py``."""

from __future__ import annotations

import uuid
from datetime import UTC, datetime, timedelta
from typing import Any

import pytest

from conftest import ADM, ENG, SUR, World
from helpers import DeviceMessages, example
from starkpel_cp.bridge.ingest import Ingestor
from starkpel_cp.bridge.runner import run_maintenance
from starkpel_cp.clock import ManualClock

CONNECTED_AT = "2026-01-15T08:00:02Z"


@pytest.fixture
def clock(world: World) -> ManualClock:
    clock = ManualClock(datetime(2026, 1, 15, 8, 0, 3, tzinfo=UTC))
    world.container.clock = clock
    return clock


@pytest.fixture
def ingestor(world: World) -> Ingestor:
    return Ingestor(world.container)


def _alerts(world: World, tenant: str = "t1", **params: Any) -> list[dict[str, Any]]:
    r = world.client.get("/api/v1/alerts", params=params, headers=world.headers(ADM, tenant))
    assert r.status_code == 200, r.text
    return r.json()["items"]


def _open(world: World, tenant: str = "t1") -> list[str]:
    return sorted(a["kind"] for a in _alerts(world, tenant, state="open"))


def _audit_codes(world: World, action: str) -> list[str]:
    items = world.client.get("/api/v1/audit/events", params={"action": action},
                             headers=world.headers(ADM)).json()["items"]
    return [e["code"] for e in items]


def test_presence_alert_opens_after_the_threshold_and_closes_on_reconnection(
        world: World, clock: ManualClock, ingestor: Ingestor) -> None:
    dev = DeviceMessages("t1", "table-01")
    assert ingestor.handle(*dev.message("presence", dev.presence("online", "connected", CONNECTED_AT))) == "applied"
    assert ingestor.handle(*dev.message("presence", dev.presence("offline", "connection_lost", CONNECTED_AT))) \
        == "applied"
    clock.advance(timedelta(minutes=15))
    run_maintenance(world.container)
    assert _open(world) == []  # 15 min exactly: not yet (strictly more than the threshold)
    clock.advance(timedelta(seconds=1))
    run_maintenance(world.container)
    assert _open(world) == ["presence"]
    alert = _alerts(world, state="open")[0]
    assert alert["device_id"] == "table-01" and alert["detail"]["after_s"] == 900
    run_maintenance(world.container)  # idempotent: one open alert per kind
    assert len(_alerts(world, device_id="table-01")) == 1
    # an "offline" of an earlier connection arriving late changes nothing
    old = DeviceMessages("t1", "table-01", boot_id=str(uuid.uuid4()))
    assert ingestor.handle(*old.message("presence", old.presence("offline", "connection_lost",
                                                                  "2026-01-15T07:00:00Z"))) == "stale"
    # reconnection closes it
    new = DeviceMessages("t1", "table-01", boot_id=str(uuid.uuid4()))
    assert ingestor.handle(*new.message("presence", new.presence("online", "connected", "2026-01-15T08:20:00Z"))) \
        == "applied"
    assert _open(world) == []
    closed = _alerts(world, state="closed")
    assert [a["kind"] for a in closed] == ["presence"] and closed[0]["closed_at"] is not None
    assert _audit_codes(world, "alert.open") == ["presence"] and _audit_codes(world, "alert.close") == ["presence"]
    # other tenants see nothing; roles outside the matrix are refused
    assert _alerts(world, "t2") == []
    assert world.client.get("/api/v1/alerts", headers=world.headers(SUR)).status_code == 403


def test_graceful_shutdown_opens_no_presence_alert(world: World, clock: ManualClock, ingestor: Ingestor) -> None:
    dev = DeviceMessages("t1", "table-01")
    ingestor.handle(*dev.message("presence", dev.presence("online", "connected", CONNECTED_AT)))
    assert ingestor.handle(*dev.message("presence", dev.presence("offline", "graceful_shutdown", CONNECTED_AT))) \
        == "applied"
    clock.advance(timedelta(hours=2))
    run_maintenance(world.container)
    assert _open(world) == []
    # a retained copy of the same presence is recognised and not re-applied
    assert ingestor.handle(*dev.message("presence", dev.presence("offline", "graceful_shutdown", CONNECTED_AT))) \
        == "stale"


def test_peripheral_alert_from_reported_and_from_alarm_events(
        world: World, clock: ManualClock, ingestor: Ingestor) -> None:
    dev = DeviceMessages("t1", "table-01")
    assert ingestor.handle(*dev.message("state/reported", dev.reported(1, peripheral_connected=False))) == "applied"
    clock.advance(timedelta(seconds=60))
    run_maintenance(world.container)
    assert _open(world) == []
    clock.advance(timedelta(seconds=1))
    run_maintenance(world.container)
    assert _open(world) == ["peripheral"]
    # an older reported version is a duplicate and does not close it
    assert ingestor.handle(*dev.message("state/reported", dev.reported(1))) == "duplicate"
    assert _open(world) == ["peripheral"]
    assert ingestor.handle(*dev.message("state/reported", dev.reported(2))) == "applied"
    assert _open(world) == []
    # the device's own alarm (peripheral_lost) keeps it down even with connected=true
    assert ingestor.handle(*dev.message("events", example("device-event", "alarm-raised"))) == "applied"
    clock.advance(timedelta(seconds=30))
    run_maintenance(world.container)
    assert _open(world) == []
    clock.advance(timedelta(seconds=31))
    run_maintenance(world.container)
    assert _open(world) == ["peripheral"]
    assert ingestor.handle(*dev.message("events", example("device-event", "alarm-cleared"))) == "applied"
    assert _open(world) == []
    events = world.client.get("/api/v1/devices/table-01/events", headers=world.headers(ADM)).json()["items"]
    assert [(e["event"], e["data"]["state"]) for e in events] == [("alarm", "raised"), ("alarm", "cleared")]
    # the shadow shows what the device reported
    shadow = world.client.get("/api/v1/devices/table-01/shadow", headers=world.headers(ADM)).json()
    assert shadow["reported"]["version"] == 2


def test_a_revoked_device_gets_no_new_alerts(world: World, clock: ManualClock, ingestor: Ingestor) -> None:
    """Review 2: revocation closes the device's alerts and the timer pass must not reopen them."""
    dev = DeviceMessages("t1", "table-01")
    ingestor.handle(*dev.message("presence", dev.presence("online", "connected", CONNECTED_AT)))
    ingestor.handle(*dev.message("presence", dev.presence("offline", "connection_lost", CONNECTED_AT)))
    ingestor.handle(*dev.message("state/reported", dev.reported(1, peripheral_connected=False)))
    clock.advance(timedelta(minutes=20))
    run_maintenance(world.container)
    assert _open(world) == ["peripheral", "presence"]
    device = world.client.get("/api/v1/devices/table-01", headers=world.headers(ADM))
    assert world.client.post("/api/v1/devices/table-01/revoke", json={"reason": "decommissioned"},
                             headers={**world.headers(ADM), "If-Match": device.headers["ETag"]}).status_code == 200
    assert _open(world) == []
    clock.advance(timedelta(hours=1))
    run_maintenance(world.container)
    assert _open(world) == [] and len(_alerts(world, device_id="table-01")) == 2
    # the other devices of the tenant are still evaluated
    other = DeviceMessages("t1", "table-02")
    world.enroll("t1", "table-02")
    ingestor.handle(*other.message("state/reported", other.reported(1, peripheral_connected=False)))
    clock.advance(timedelta(minutes=5))
    run_maintenance(world.container)
    assert [(a["device_id"], a["kind"]) for a in _alerts(world, state="open")] == [("table-02", "peripheral")]


def test_latency_alert_needs_sustained_windows_in_session(
        world: World, clock: ManualClock, ingestor: Ingestor) -> None:
    dev = DeviceMessages("t1", "table-01")
    over, ok = 12_000, 5_500  # threshold: latency_target_p95_us = 10000 (provisional design target)

    def window(p95: int, *, session: bool = True) -> str:
        clock.advance(timedelta(seconds=10))
        return ingestor.handle(*dev.message("telemetry/latency", dev.latency(p95, session=session)))

    assert [window(over), window(over)] == ["applied", "applied"]
    assert _open(world) == []
    assert window(ok) == "applied"  # breaks the streak
    assert [window(over), window(over)] == ["applied", "applied"]
    assert _open(world) == []
    assert window(over, session=False) == "applied"  # outside a session: not a session latency fault
    assert _open(world) == []
    assert [window(over), window(over), window(over)] == ["applied"] * 3
    assert _open(world) == ["latency"]
    alert = _alerts(world, state="open")[0]
    assert alert["detail"]["threshold_p95_us"] == 10_000 and alert["detail"]["last_p95_us"] == over
    assert [window(ok), window(ok)] == ["applied", "applied"]
    assert _open(world) == ["latency"]
    assert window(ok) == "applied"
    assert _open(world) == []
    page = world.client.get("/api/v1/devices/table-01/telemetry/latency", params={"limit": 100},
                            headers=world.headers(ENG)).json()
    assert page["threshold_p95_us"] == 10_000 and len(page["items"]) == 12
    assert [w["exceeds_target"] for w in page["items"]][:3] == [True, True, False]
    # redelivery of the same (boot_id, seq): duplicate in memory and in the table
    dev.seq -= 1
    topic, payload = dev.message("telemetry/latency", dev.latency(ok))
    assert ingestor.handle(topic, payload) == "duplicate"
    assert Ingestor(world.container).handle(topic, payload) == "duplicate"


def test_metrics_series_and_time_filters(world: World, clock: ManualClock, ingestor: Ingestor) -> None:
    dev = DeviceMessages("t1", "table-01")
    for i in range(3):
        data = example("telemetry-metrics", "session-active")
        assert ingestor.handle(*dev.message("telemetry/metrics", data, ts=f"2026-01-15T14:3{i}:00Z")) == "applied"
    url = "/api/v1/devices/table-01/telemetry/metrics"
    items = world.client.get(url, headers=world.headers(ADM)).json()["items"]
    assert [i["seq"] for i in items] == [0, 1, 2]
    window = world.client.get(url, params={"since": "2026-01-15T14:31:00Z", "until": "2026-01-15T14:32:00Z"},
                              headers=world.headers(ADM)).json()["items"]
    assert [i["seq"] for i in window] == [1]
    assert world.client.get(url, params={"since": "2026-01-15T14:31:00"}, headers=world.headers(ADM)).status_code \
        == 400  # a time without zone is ambiguous
    assert world.client.get(url, headers=world.headers(ADM, "t2")).json()["items"] == []
    assert world.client.get("/api/v1/devices/table-77/telemetry/metrics",
                            headers=world.headers(ADM)).status_code == 404


def test_ingestor_discards_and_counts_what_it_cannot_trust(world: World, ingestor: Ingestor) -> None:
    online = DeviceMessages.presence("online", "connected", CONNECTED_AT)
    dev = DeviceMessages("t1", "table-01")
    # identity in the envelope differs from the topic (a device publishing as another)
    topic, _ = dev.message("presence", online)
    forged = DeviceMessages("t1", "table-02").message("presence", online)[1]
    assert ingestor.handle(topic, forged) == "discarded:identity"
    other_tenant = DeviceMessages("t2", "table-01").message("presence", online)[1]
    assert ingestor.handle(topic, other_tenant) == "discarded:identity"
    # schema of the wrong kind on a topic, schema violations, not JSON, oversized, unknown topic
    assert ingestor.handle(dev.topic("presence"), dev.message("events", example("device-event", "alarm-raised"))[1]) \
        == "discarded:schema_mismatch"
    bad = dev.message("presence", {**online, "status": "sleeping"})
    assert ingestor.handle(*bad) == "discarded:schema"
    # a date that does not exist passes the schema pattern; it is discarded, not an "error" with a
    # stack trace (common.schema.json rfc3339_utc)
    feb30 = dev.message("presence", DeviceMessages.presence("online", "connected", "2026-02-30T08:00:02Z"))
    assert ingestor.handle(*feb30) == "discarded:schema" and ingestor.counters["error"] == 0
    assert ingestor.handle(dev.topic("presence"), b"{not json") == "discarded:not_json"
    assert ingestor.handle(dev.topic("presence"), b'{"a":1,"a":2}') == "discarded:not_json"
    assert ingestor.handle(dev.topic("presence"), b" " * 70_000) == "discarded:too_large"
    assert ingestor.handle("starkpel/v1/t1/devices/table-01/unknown", b"{}") == "discarded:topic"
    # unregistered, revoked and other-tenant devices
    ghost = DeviceMessages("t1", "table-99")
    assert ingestor.handle(*ghost.message("presence", online)) == "discarded:unknown_device"
    ghost_tenant = DeviceMessages("t9", "table-01")
    assert ingestor.handle(*ghost_tenant.message("presence", online)) == "discarded:unknown_device"
    world.enroll("t1", "table-05")
    device = world.client.get("/api/v1/devices/table-05", headers=world.headers(ADM))
    assert world.client.post("/api/v1/devices/table-05/revoke", json={"reason": "decommissioned"},
                             headers={**world.headers(ADM), "If-Match": device.headers["ETag"]}).status_code == 200
    revoked = DeviceMessages("t1", "table-05")
    assert ingestor.handle(*revoked.message("presence", online)) == "discarded:unknown_device"
    # our own publications (outside the bridge subscriptions, counted if a broker delivers them anyway)
    # and cleared retained topics
    assert ingestor.handle(dev.topic("state/desired"), b"{}") == "echo"
    assert ingestor.handle(dev.topic("presence"), b"") == "ignored"
    assert ingestor.handle(dev.topic("telemetry/metrics"), b"") == "discarded:empty"
    # a command response for a command that does not exist
    response = example("command-response", "succeeded-ping")
    assert ingestor.handle(*dev.message("cmd/res", response, cmd_id=response["cmd_id"])) \
        == "discarded:unknown_command"
    assert ingestor.handle(*dev.message("cmd/res", response, cmd_id=str(uuid.uuid4()))) == "discarded:cmd_id"
    # nothing was applied
    assert ingestor.counters["applied"] == 0
    assert ingestor.counters["discarded:identity"] == 2 and ingestor.counters["discarded:unknown_device"] == 3
    with world.container.session_factory() as db:
        from sqlalchemy import func, select

        from starkpel_cp.telemetry.models import DeviceHealth

        assert db.scalar(select(func.count()).select_from(DeviceHealth)) == 0
