"""The MQTT bridge against an embedded broker (amqtt, ephemeral port) and a device simulated with
paho-mqtt: presence and Last Will, reported, telemetry, command with response, retained desired,
forged identity, duplicates and the outbox across a broker outage."""

from __future__ import annotations

import asyncio
import json
import threading
import time
import uuid
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import paho.mqtt.client as mqtt
import pytest
from paho.mqtt.enums import CallbackAPIVersion

from conftest import ADM, World, make_settings
from helpers import DeviceMessages, TokenKeys, example
from starkpel_cp.bridge.runner import Bridge
from starkpel_cp.config import Settings

pytest.importorskip("amqtt")
from amqtt.broker import Broker

TIMEOUT_S = 15.0


def wait_until(predicate: Callable[[], Any], timeout: float = TIMEOUT_S, what: str = "condition") -> Any:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.02)
    raise AssertionError(f"timed out waiting for {what}")


class BrokerThread:
    """An amqtt broker on 127.0.0.1 in a thread of its own (its own event loop)."""

    def __init__(self, port: int = 0) -> None:
        self.port = port
        self._loop = asyncio.new_event_loop()
        self._ready = threading.Event()
        self._broker: Broker | None = None
        self._thread = threading.Thread(target=self._run, name="amqtt-broker", daemon=True)

    def _run(self) -> None:
        asyncio.set_event_loop(self._loop)

        async def start() -> None:
            self._broker = Broker({
                "listeners": {"default": {"type": "tcp", "bind": f"127.0.0.1:{self.port}"}},
                "plugins": {"amqtt.plugins.authentication.AnonymousAuthPlugin": {"allow_anonymous": True}},
            })
            await self._broker.start()
            self.port = self._broker._servers["default"].instance.sockets[0].getsockname()[1]
            self._ready.set()

        self._loop.run_until_complete(start())
        self._loop.run_forever()

    def start(self) -> BrokerThread:
        self._thread.start()
        assert self._ready.wait(10), "broker did not start"
        return self

    def stop(self) -> None:
        if self._broker is None or not self._thread.is_alive():
            return
        asyncio.run_coroutine_threadsafe(self._broker.shutdown(), self._loop).result(10)
        self._loop.call_soon_threadsafe(self._loop.stop)
        self._thread.join(10)


class SimDevice:
    """A device agent reduced to its MQTT behaviour (``contracts/specs/mqtt.md``)."""

    def __init__(self, port: int, tenant: str, device: str, *, connected_at: str = "2026-01-15T08:00:02Z") -> None:
        self.msgs = DeviceMessages(tenant, device, boot_id=str(uuid.uuid4()))
        self.connected_at = connected_at
        self.received: list[tuple[str, dict[str, Any], bool]] = []
        self._lock = threading.Lock()
        self._connected = threading.Event()
        self._subscribed = threading.Event()
        self.client = mqtt.Client(CallbackAPIVersion.VERSION2, client_id=f"{device}-{uuid.uuid4().hex[:8]}",
                                  clean_session=True)
        topic, will = self.msgs.message("presence", DeviceMessages.presence("offline", "connection_lost",
                                                                            connected_at))
        self.client.will_set(topic, will, qos=1, retain=True)
        self.client.on_connect = lambda *_: self._connected.set()
        self.client.on_subscribe = lambda *_: self._subscribed.set()
        self.client.on_message = self._on_message
        self.client.connect("127.0.0.1", port, keepalive=5)
        self.client.loop_start()
        assert self._connected.wait(10), "device did not connect"

    def _on_message(self, _client: mqtt.Client, _userdata: Any, message: mqtt.MQTTMessage) -> None:
        with self._lock:
            self.received.append((message.topic, json.loads(message.payload), bool(message.retain)))

    def subscribe(self) -> None:
        base = f"starkpel/v1/{self.msgs.tenant}/devices/{self.msgs.device}"
        self._subscribed.clear()
        self.client.subscribe([(f"{base}/state/desired", 1), (f"{base}/cmd/req/+", 1)])
        assert self._subscribed.wait(10), "device subscription not acknowledged"

    def send(self, topic: str, payload: bytes, *, retain: bool = False) -> None:
        info = self.client.publish(topic, payload, qos=1, retain=retain)
        info.wait_for_publish(10)
        assert info.is_published()

    def publish(self, kind: str, data: dict[str, Any], *, cmd_id: str | None = None, retain: bool = False) -> None:
        self.send(*self.msgs.message(kind, data, cmd_id=cmd_id), retain=retain)

    def online(self) -> None:
        self.publish("presence", DeviceMessages.presence("online", "connected", self.connected_at), retain=True)

    def messages(self, suffix: str) -> list[tuple[str, dict[str, Any], bool]]:
        """Messages on this device's own topics. amqtt 0.12.2 also delivers, on connection, retained
        messages matching *other* clients' subscriptions (``Broker.client_connected`` iterates every
        subscription of the broker), so a device here may receive other devices' retained topics; a
        production broker with per-device ACL does not, and the agent checks the envelope identity."""
        own = f"starkpel/v1/{self.msgs.tenant}/devices/{self.msgs.device}/{suffix}"
        with self._lock:
            return [m for m in self.received if m[0] == own or m[0].startswith(own + "/")]

    def drop(self) -> None:
        """Lose the connection without DISCONNECT: the broker publishes the Last Will."""
        self.client.loop_stop()
        sock = self.client.socket()
        assert sock is not None
        sock.close()

    def close(self) -> None:
        self.client.disconnect()
        self.client.loop_stop()


@pytest.fixture
def app_settings(tmp_path: Path, token_keys: TokenKeys) -> Settings:
    return make_settings(tmp_path, token_keys, bridge_tick_s=0.05, bridge_maintenance_s=0.2)


@pytest.fixture
def broker() -> Iterator[BrokerThread]:
    instance = BrokerThread().start()
    yield instance
    instance.stop()


def _start_bridge(world: World, port: int) -> Bridge:
    bridge = Bridge(world.container, host="127.0.0.1", port=port, client_id=f"bridge-{uuid.uuid4().hex[:8]}")
    bridge.start()
    wait_until(bridge.subscribed.is_set, what="bridge subscription")
    return bridge


@pytest.fixture
def bridge(world: World, broker: BrokerThread) -> Iterator[Bridge]:
    instance = _start_bridge(world, broker.port)
    yield instance
    instance.stop()


def _device(world: World, device_id: str = "table-01", tenant: str = "t1") -> dict[str, Any]:
    r = world.client.get(f"/api/v1/devices/{device_id}", headers=world.headers(ADM, tenant))
    assert r.status_code == 200, r.text
    return r.json()


def _presence(world: World) -> tuple[str, str] | None:
    presence = _device(world)["presence"]
    return None if presence is None else (presence["status"], presence["reason"])


def _pending_outbox(world: World) -> int:
    from sqlalchemy import func, select

    from starkpel_cp.outbox.models import OutboxMessage

    with world.container.session_factory() as db:
        return int(db.scalar(select(func.count()).select_from(OutboxMessage)
                             .where(OutboxMessage.status == "pending")) or 0)


def _counter(bridge: Bridge, outcome: str) -> int:
    return bridge.ingestor.counters[outcome]


def test_presence_reported_telemetry_and_last_will(world: World, broker: BrokerThread, bridge: Bridge) -> None:
    device = SimDevice(broker.port, "t1", "table-01")
    device.online()
    wait_until(lambda: _presence(world) == ("online", "connected"), what="online presence")
    device.publish("state/reported", DeviceMessages.reported(7), retain=True)
    wait_until(lambda: (world.client.get("/api/v1/devices/table-01/shadow", headers=world.headers(ADM))
                        .json()["reported"] or {}).get("version") == 7, what="reported")
    device.publish("telemetry/metrics", example("telemetry-metrics", "session-active"))
    device.publish("telemetry/latency", DeviceMessages.latency(5_500))
    device.publish("events", example("device-event", "session-started"))

    def series(path: str) -> int:
        return len(world.client.get(f"/api/v1/devices/table-01/{path}", headers=world.headers(ADM)).json()["items"])

    wait_until(lambda: series("telemetry/metrics") == 1 and series("telemetry/latency") == 1
               and series("events") == 1, what="telemetry rows")
    # Last Will: the broker publishes the device's offline presence when the link is lost
    device.drop()
    wait_until(lambda: _presence(world) == ("offline", "connection_lost"), what="Last Will presence")
    assert _counter(bridge, "applied") == 6
    assert _counter(bridge, "error") == 0


def test_forged_identity_and_duplicates_are_discarded(world: World, broker: BrokerThread, bridge: Bridge) -> None:
    device = SimDevice(broker.port, "t1", "table-01")
    metrics = example("telemetry-metrics", "session-active")
    # on its own topic, with another identity in the envelope
    topic = device.msgs.topic("telemetry/metrics")
    device.send(topic, DeviceMessages("t2", "table-01").message("telemetry/metrics", metrics)[1])
    device.send(topic, DeviceMessages("t1", "table-02").message("telemetry/metrics", metrics)[1])
    # on the topic of a device that is not registered (consistent envelope)
    device.send(*DeviceMessages("t1", "table-99").message("telemetry/metrics", metrics))
    wait_until(lambda: _counter(bridge, "discarded:identity") == 2
               and _counter(bridge, "discarded:unknown_device") == 1, what="discards")
    # the same (boot_id, seq) twice: applied once
    topic, payload = device.msgs.message("telemetry/metrics", metrics)
    device.send(topic, payload)
    device.send(topic, payload)
    wait_until(lambda: _counter(bridge, "duplicate") == 1, what="duplicate")
    items = world.client.get("/api/v1/devices/table-01/telemetry/metrics", headers=world.headers(ADM)).json()
    assert len(items["items"]) == 1
    for tenant in ("t1", "t2"):
        assert world.client.get("/api/v1/devices/table-02/telemetry/metrics",
                                headers=world.headers(ADM, tenant)).status_code == 404
    assert world.client.get("/api/v1/devices/table-01/telemetry/metrics",
                            headers=world.headers(ADM, "t2")).json()["items"] == []


def test_command_round_trip_and_retained_desired(world: World, broker: BrokerThread, bridge: Bridge) -> None:
    case_id = world.case_in_state("clinically_approved")
    world.publish(case_id)
    shadow = world.client.get("/api/v1/devices/table-01/shadow", headers=world.headers(ADM)).json()
    # a device that subscribes after the publication receives the retained desired
    wait_until(lambda: _pending_outbox(world) == 0, what="outbox drained")
    device = SimDevice(broker.port, "t1", "table-01")
    device.subscribe()
    desired = wait_until(lambda: device.messages("state/desired"), what="retained desired")[-1]
    _topic, envelope, retained = desired
    assert retained and envelope["schema"] == "shadow-desired/1"
    assert envelope["tenant_id"] == "t1" and envelope["device_id"] == "table-01"
    assert envelope["data"]["version"] == shadow["desired_version"]
    assert [c["case_id"] for c in envelope["data"]["cases"]] == [case_id]
    assert world.container.schemas.first_issue("mqtt-envelope", envelope) is None
    # command: API -> cmd/req -> device -> cmd/res -> status
    r = world.client.post("/api/v1/devices/table-01/commands", json={"name": "ping"},
                          headers={**world.headers(ADM), "Idempotency-Key": str(uuid.uuid4())})
    assert r.status_code == 201, r.text
    cmd_id = r.json()["cmd_id"]
    request = wait_until(lambda: device.messages(f"cmd/req/{cmd_id}"), what="command request")[0]
    assert not request[2] and request[1]["data"]["cmd_id"] == cmd_id and request[1]["data"]["name"] == "ping"
    assert world.container.schemas.first_issue("mqtt-envelope", request[1]) is None
    response = {**example("command-response", "succeeded-ping"), "cmd_id": cmd_id}
    device.publish("cmd/res", {**response, "status": "accepted", "finished_at": None}, cmd_id=cmd_id)
    device.publish("cmd/res", response, cmd_id=cmd_id)

    def status() -> str:
        return world.client.get(f"/api/v1/devices/table-01/commands/{cmd_id}",
                                headers=world.headers(ADM)).json()["status"]

    wait_until(lambda: status() == "succeeded", what="command succeeded")
    # a late, out-of-order answer does not rewrite the result
    device.publish("cmd/res", {**response, "status": "failed"}, cmd_id=cmd_id)
    wait_until(lambda: _counter(bridge, "stale") == 1, what="out-of-order response")
    assert status() == "succeeded"
    # the bridge's subscriptions do not cover what it publishes itself (desired, cmd/req)
    assert _counter(bridge, "echo") == 0
    device.close()


def test_bridge_subscribes_exactly_to_its_contract_acl_row() -> None:
    """``mqtt-topics.md`` section 4: the bridge may subscribe only to the five filters of its row;
    a broker enforcing the ACL refuses a wider filter (review: it used ``starkpel/v1/+/devices/+/#``)."""
    import re

    from helpers import CONTRACTS
    from starkpel_cp.bridge.ingest import SUBSCRIPTIONS

    spec = (CONTRACTS / "specs" / "mqtt-topics.md").read_text(encoding="utf-8")
    row = next(line for line in spec.splitlines() if line.startswith("| Puente del plano de control |"))
    may_subscribe = row.strip().strip("|").split("|")[2]
    filters = re.findall(r"`([^`]+)`", may_subscribe)
    prefix = filters[0].rsplit("/", 1)[0]
    expected = [f.replace("…", prefix, 1) for f in filters]
    assert len(expected) == 5 and all(f.startswith("starkpel/v1/+/devices/+/") for f in expected)
    assert sorted(SUBSCRIPTIONS) == sorted(expected)


def test_outbox_survives_a_broker_outage(world: World, broker: BrokerThread, bridge: Bridge) -> None:
    from sqlalchemy import select

    from starkpel_cp.outbox.models import OutboxMessage

    def rows(kind: str) -> list[OutboxMessage]:
        with world.container.session_factory() as db:
            return list(db.scalars(select(OutboxMessage).where(OutboxMessage.kind == kind)
                                   .order_by(OutboxMessage.id)))

    wait_until(lambda: all(row.status != "pending" for row in rows("desired")), what="initial drain")
    port = broker.port
    broker.stop()
    wait_until(lambda: not bridge.connected.is_set(), what="bridge disconnection")
    shadow = world.client.get("/api/v1/devices/table-01/shadow", headers=world.headers(ADM))
    r = world.client.patch("/api/v1/devices/table-01/shadow/desired", json={"sim_quality": "low"},
                           headers={**world.headers(ADM), "If-Match": shadow.headers["ETag"]})
    assert r.status_code == 200, r.text
    r = world.client.post("/api/v1/devices/table-01/commands", json={"name": "ping"},
                          headers={**world.headers(ADM), "Idempotency-Key": str(uuid.uuid4())})
    cmd_id = r.json()["cmd_id"]
    time.sleep(0.5)  # several worker ticks without a broker
    assert rows("desired")[-1].status == "pending" and rows("command")[-1].status == "pending"
    # the broker comes back on the same port: paho reconnects and the outbox is drained
    restarted = BrokerThread(port).start()
    try:
        wait_until(lambda: rows("desired")[-1].status == "published" and rows("command")[-1].status == "published",
                   timeout=45, what="outbox resent after reconnection")
        device = SimDevice(restarted.port, "t1", "table-01")
        device.subscribe()
        desired = wait_until(lambda: device.messages("state/desired"), what="retained desired")[-1][1]
        assert desired["data"]["sim"]["quality"] == "low"
        command = world.client.get(f"/api/v1/devices/table-01/commands/{cmd_id}", headers=world.headers(ADM))
        assert command.json()["status"] == "pending"  # delivered to the broker; no answer yet
        device.close()
    finally:
        bridge.stop()
        restarted.stop()
