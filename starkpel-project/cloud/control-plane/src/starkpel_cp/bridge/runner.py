"""The MQTT bridge process: a paho-mqtt client, a worker thread that applies incoming messages and
drains the outbox, and a timer for the work that depends on time (command expiry, alerts, pruning
of ``desired``). One replica only (``docs/09-nube.md`` section 5.3).

Threads: paho's network loop only queues incoming messages; the worker thread does every database
operation and every publication, so the network loop never blocks on the database and a publish
never waits inside a paho callback. Reconnection is paho's (exponential delay, 1 to 30 s); on each
connection the bridge subscribes again and the outbox is drained.
"""

from __future__ import annotations

import logging
import queue
import ssl
import threading
import time
from dataclasses import dataclass
from typing import Any

import paho.mqtt.client as mqtt
from paho.mqtt.enums import CallbackAPIVersion
from sqlalchemy import select

from ..container import Container
from ..security.principal import Principal
from ..tenancy.models import Tenant
from ..tenancy.scope import bind_tenant
from .ingest import SUBSCRIPTIONS, Ingestor, SystemContext
from .publisher import OutboxPublisher

log = logging.getLogger(__name__)

PUBLISH_TIMEOUT_S = 10.0


@dataclass(frozen=True)
class Incoming:
    topic: str
    payload: bytes


def run_maintenance(container: Container) -> None:
    """Per active tenant, in a transaction of its own: command expiry, alert evaluation (time-based
    rules) and recomputation of ``desired`` (pruning of expired tickets)."""
    from ..commands import service as commands
    from ..shadow import service as shadow
    from ..telemetry import service as telemetry

    with container.session_factory() as session:
        tenants = list(session.scalars(select(Tenant.tenant_id).where(Tenant.status == "active")
                                       .order_by(Tenant.tenant_id)))
    for tenant_id in tenants:
        try:
            with container.session_factory() as session:
                bind_tenant(session, tenant_id)
                principal = Principal("user", "mqtt-bridge", tenant_id, frozenset(), "system")
                ctx = SystemContext(session, tenant_id, principal, container)
                now = container.clock.now()
                commands.sweep(ctx, now)
                telemetry.evaluate_alerts(ctx, now)
                shadow.refresh_all(ctx)
                session.commit()
        except Exception:
            log.exception("maintenance failed for tenant %s", tenant_id)


class Bridge:
    def __init__(self, container: Container, *, host: str | None = None, port: int | None = None,
                 client_id: str | None = None) -> None:
        settings = container.settings
        self.container = container
        self.host = host or settings.mqtt_host
        self.port = port or settings.mqtt_port
        self.ingestor = Ingestor(container)
        self.publisher = OutboxPublisher(container, self._publish)
        self.client = mqtt.Client(CallbackAPIVersion.VERSION2, client_id=client_id or settings.mqtt_client_id,
                                  clean_session=True)
        if settings.mqtt_tls_ca_file is not None:
            self.client.tls_set(ca_certs=str(settings.mqtt_tls_ca_file),
                                certfile=str(settings.mqtt_tls_cert_file) if settings.mqtt_tls_cert_file else None,
                                keyfile=str(settings.mqtt_tls_key_file) if settings.mqtt_tls_key_file else None,
                                cert_reqs=ssl.CERT_REQUIRED, tls_version=ssl.PROTOCOL_TLS_CLIENT)
        self.client.reconnect_delay_set(min_delay=1, max_delay=30)
        self.client.on_connect = self._on_connect
        self.client.on_disconnect = self._on_disconnect
        self.client.on_message = self._on_message
        self.client.on_subscribe = self._on_subscribe
        #: Incoming messages; ``None`` only wakes the worker (a new connection: drain the outbox now).
        self._incoming: queue.Queue[Incoming | None] = queue.Queue()
        self._stop = threading.Event()
        self._worker: threading.Thread | None = None
        self.connected = threading.Event()
        self.subscribed = threading.Event()

    # --- paho callbacks (network thread): no database work here ---------------------------
    def _on_connect(self, client: mqtt.Client, _userdata: Any, _flags: Any, reason_code: Any,
                    _properties: Any) -> None:
        if getattr(reason_code, "is_failure", False):
            log.warning("MQTT connection refused: %s", reason_code)
            return
        self.connected.set()
        client.subscribe([(topic_filter, 1) for topic_filter in SUBSCRIPTIONS])
        log.info("MQTT bridge connected to %s:%s", self.host, self.port)
        self._incoming.put(None)  # wake the worker: drain the outbox now

    def _on_disconnect(self, _client: mqtt.Client, _userdata: Any, _flags: Any, reason_code: Any,
                       _properties: Any) -> None:
        self.connected.clear()
        self.subscribed.clear()
        log.warning("MQTT bridge disconnected: %s", reason_code)

    def _on_message(self, _client: mqtt.Client, _userdata: Any, message: mqtt.MQTTMessage) -> None:
        self._incoming.put(Incoming(message.topic, bytes(message.payload)))

    def _on_subscribe(self, _client: mqtt.Client, _userdata: Any, _mid: int, reason_codes: Any,
                      _properties: Any) -> None:
        refused = [str(code) for code in reason_codes or [] if getattr(code, "is_failure", False)]
        if refused:
            # a broker whose ACL does not grant the bridge row of mqtt-topics.md section 4
            log.error("MQTT broker refused %d of the bridge subscriptions: %s", len(refused), ", ".join(refused))
            return
        self.subscribed.set()

    # --- publication (worker thread) ------------------------------------------------------
    def _publish(self, topic: str, payload: bytes, retain: bool) -> bool:
        if not self.client.is_connected():
            return False  # paho would queue it and resend later; the outbox is the queue
        info = self.client.publish(topic, payload, qos=1, retain=retain)
        if info.rc != mqtt.MQTT_ERR_SUCCESS:
            return False
        try:
            info.wait_for_publish(PUBLISH_TIMEOUT_S)
        except (RuntimeError, ValueError):
            return False
        return info.is_published()

    # --- worker ---------------------------------------------------------------------------
    def _run(self) -> None:
        settings = self.container.settings
        next_maintenance = 0.0
        while not self._stop.is_set():
            try:
                item = self._incoming.get(timeout=settings.bridge_tick_s)
            except queue.Empty:
                item = None
            while item is not None or not self._incoming.empty():  # everything queued, then publish
                if item is not None:
                    self.ingestor.handle(item.topic, item.payload)
                try:
                    item = self._incoming.get_nowait()
                except queue.Empty:
                    item = None
            if self.client.is_connected():
                try:
                    self.publisher.drain()
                except Exception:
                    log.exception("outbox drain failed")
            if time.monotonic() >= next_maintenance:
                run_maintenance(self.container)
                next_maintenance = time.monotonic() + settings.bridge_maintenance_s

    def start(self) -> Bridge:
        self.client.connect_async(self.host, self.port, keepalive=self.container.settings.mqtt_keepalive_s)
        self.client.loop_start()
        self._worker = threading.Thread(target=self._run, name="starkpel-bridge-worker", daemon=True)
        self._worker.start()
        return self

    def stop(self) -> None:
        self._stop.set()
        if self._worker is not None:
            self._worker.join(timeout=30)
        self.client.disconnect()
        self.client.loop_stop()

    def request_stop(self) -> None:
        """Ask ``run_forever`` to return (safe from a signal handler)."""
        self._stop.set()

    def run_forever(self) -> None:
        self.start()
        try:
            while not self._stop.wait(1.0):
                pass
        except KeyboardInterrupt:
            log.info("stopping the MQTT bridge")
        finally:
            self.stop()
