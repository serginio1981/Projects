"""The hardened broker profile against a real Eclipse Mosquitto binary.

What is exercised: the versioned files ``compose/mosquitto/hardened/mosquitto.conf``,
``acl-bridge`` and ``acl-tenant-demo``, with only file paths and port numbers rewritten for a
temporary directory, plus a second tenant ("other") added exactly as deploy/README.md tells an
operator to do it (copy of the tenant block and of its ACL with the tenant level replaced). Table
certificates and tenant device CAs are issued with the control plane's own code
(``starkpel_cp.devices.pki``), so the broker sees the certificates the cloud really issues.

The broker command comes from ``STARKPEL_MOSQUITTO_CMD`` (split like a shell command line) or,
if unset, from a ``mosquitto`` executable on PATH. Without either, the module is skipped with
that reason. deploy/README.md shows how the official image's binary was used in the build
environment.
"""

from __future__ import annotations

import os
import queue
import re
import shlex
import shutil
import socket
import ssl
import subprocess
import tempfile
import time
import uuid
from collections.abc import Iterator
from dataclasses import dataclass
from datetime import UTC, datetime, timedelta
from pathlib import Path

import pytest
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

paho = pytest.importorskip("paho.mqtt.client")
pki = pytest.importorskip("starkpel_cp.devices.pki")
provider = pytest.importorskip("starkpel_cp.keys.provider")

HARDENED = Path(__file__).resolve().parents[1] / "compose" / "mosquitto" / "hardened"
BRIDGE_CN = "starkpel-cp-bridge"
NOBODY = 65534
TIMEOUT_S = 5.0
QUIET_S = 1.0  # how long to wait to conclude that a message was NOT delivered


def _broker_command() -> list[str] | None:
    raw = os.environ.get("STARKPEL_MOSQUITTO_CMD")
    if raw:
        return shlex.split(raw)
    found = shutil.which("mosquitto")
    return [found] if found else None


COMMAND = _broker_command()
pytestmark = pytest.mark.skipif(COMMAND is None, reason="no Mosquitto binary: set STARKPEL_MOSQUITTO_CMD")


# --- certificates -------------------------------------------------------------------------------
def _write_key(path: Path, key: ec.EllipticCurvePrivateKey) -> None:
    path.write_bytes(key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                                       serialization.NoEncryption()))


def _write_cert(path: Path, cert: x509.Certificate) -> None:
    path.write_bytes(cert.public_bytes(serialization.Encoding.PEM))


def _self_signed_ca(common_name: str, now: datetime) -> tuple[ec.EllipticCurvePrivateKey, x509.Certificate]:
    key = ec.generate_private_key(ec.SECP256R1())
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, common_name)])
    cert = (x509.CertificateBuilder().subject_name(name).issuer_name(name).public_key(key.public_key())
            .serial_number(x509.random_serial_number())
            .not_valid_before(now - timedelta(minutes=5)).not_valid_after(now + timedelta(days=1))
            .add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
            .add_extension(x509.KeyUsage(digital_signature=True, content_commitment=False, key_encipherment=False,
                                         data_encipherment=False, key_agreement=False, key_cert_sign=True,
                                         crl_sign=True, encipher_only=False, decipher_only=False), critical=True)
            .add_extension(x509.SubjectKeyIdentifier.from_public_key(key.public_key()), critical=False)
            .sign(key, hashes.SHA256()))
    return key, cert


def _leaf(ca_key: ec.EllipticCurvePrivateKey, ca_cert: x509.Certificate, common_name: str, now: datetime, *,
          server: bool) -> tuple[ec.EllipticCurvePrivateKey, x509.Certificate]:
    key = ec.generate_private_key(ec.SECP256R1())
    usage = ExtendedKeyUsageOID.SERVER_AUTH if server else ExtendedKeyUsageOID.CLIENT_AUTH
    builder = (x509.CertificateBuilder()
               .subject_name(x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, common_name)]))
               .issuer_name(ca_cert.subject).public_key(key.public_key())
               .serial_number(x509.random_serial_number())
               .not_valid_before(now - timedelta(minutes=5)).not_valid_after(now + timedelta(days=1))
               .add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
               .add_extension(x509.ExtendedKeyUsage([usage]), critical=False))
    if server:
        import ipaddress
        builder = builder.add_extension(x509.SubjectAlternativeName(
            [x509.DNSName("localhost"), x509.IPAddress(ipaddress.ip_address("127.0.0.1"))]), critical=False)
    return key, builder.sign(ca_key, hashes.SHA256())


@dataclass(frozen=True)
class Identity:
    cert: Path
    key: Path


@dataclass
class Broker:
    root: Path
    platform_ca: Path
    bridge_port: int
    tenant_ports: dict[str, int]
    identities: dict[str, Identity]
    log: Path


def _free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def _render(root: Path, bridge_port: int, tenant_ports: dict[str, int]) -> Path:
    """The shipped files with paths and ports rewritten; tenant "other" added by copying "demo"."""
    conf = (HARDENED / "mosquitto.conf").read_text(encoding="utf-8")
    blocks = conf.split("# --- tables of tenant \"demo\"")
    assert len(blocks) == 2, "the tenant block marker changed; update this test and deploy/README.md"
    head, demo_block = blocks[0], "# --- tables of tenant \"demo\"" + blocks[1]
    other_block = demo_block.replace("tenants/demo/", "tenants/other/").replace("acl-tenant-demo", "acl-tenant-other")
    other_block = other_block.replace('tenant "demo"', 'tenant "other"').replace("listener 8883", "listener 8885")
    text = head + demo_block + "\n" + other_block
    text = text.replace("listener 8884", f"listener {bridge_port}")
    text = text.replace("listener 8883", f"listener {tenant_ports['demo']}")
    text = text.replace("listener 8885", f"listener {tenant_ports['other']}")
    text = text.replace("/mosquitto/certs/", f"{root}/certs/").replace("/mosquitto/config/", f"{root}/config/")
    text = text.replace("/mosquitto/data/", f"{root}/data/")
    config_dir = root / "config"
    config_dir.mkdir()
    shutil.copy(HARDENED / "acl-bridge", config_dir / "acl-bridge")
    demo_acl = (HARDENED / "acl-tenant-demo").read_text(encoding="utf-8")
    (config_dir / "acl-tenant-demo").write_text(demo_acl, encoding="utf-8")
    (config_dir / "acl-tenant-other").write_text(demo_acl.replace("starkpel/v1/demo/", "starkpel/v1/other/"),
                                                 encoding="utf-8")
    path = config_dir / "mosquitto.conf"
    path.write_text(text, encoding="utf-8")
    return path


def _issue(root: Path) -> tuple[Path, dict[str, Identity]]:
    now = datetime.now(UTC)
    certs = root / "certs"
    certs.mkdir()
    platform_key, platform_cert = _self_signed_ca("Starkpel test platform CA", now)
    platform_ca = certs / "platform-ca.pem"
    _write_cert(platform_ca, platform_cert)
    broker_key, broker_cert = _leaf(platform_key, platform_cert, "localhost", now, server=True)
    _write_key(certs / "broker.key", broker_key)
    _write_cert(certs / "broker.pem", broker_cert)
    identities: dict[str, Identity] = {}
    bridge_key, bridge_cert = _leaf(platform_key, platform_cert, BRIDGE_CN, now, server=False)
    _write_key(certs / "bridge.key", bridge_key)
    _write_cert(certs / "bridge.pem", bridge_cert)
    identities["bridge"] = Identity(certs / "bridge.pem", certs / "bridge.key")
    # Tenant device CAs and table certificates, issued by the control plane's own code.
    keys = provider.LocalFileKeyProvider(root / "cp-keys")
    for tenant, devices in {"demo": ["mesa-01", "mesa-02"], "other": ["mesa-01"]}.items():
        ref = provider.KeyRefs.device_ca(tenant)
        ca_cert = pki.build_ca_certificate(keys, ref, tenant, now, 30)
        (certs / "tenants" / tenant).mkdir(parents=True)
        _write_cert(certs / "tenants" / tenant / "device-ca.pem", ca_cert)
        for device in devices:
            device_key = ec.generate_private_key(ec.SECP256R1())
            cert = pki.issue_device_certificate(keys, ref, ca_cert, tenant, device, device_key.public_key(), now, 1)
            name = f"{tenant}/{device}"
            stem = certs / f"{tenant}-{device}"
            _write_key(stem.with_suffix(".key"), device_key)
            _write_cert(stem.with_suffix(".pem"), cert)
            identities[name] = Identity(stem.with_suffix(".pem"), stem.with_suffix(".key"))
    shutil.rmtree(root / "cp-keys")
    return platform_ca, identities


def _wait_listening(port: int, proc: subprocess.Popen[bytes], log: Path) -> None:
    deadline = time.monotonic() + TIMEOUT_S
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise RuntimeError("mosquitto exited:\n" + log.read_text(encoding="utf-8", errors="replace"))
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                return
        except OSError:
            time.sleep(0.05)
    raise RuntimeError(f"mosquitto is not listening on {port}")


def _private_root(tmp_path_factory: pytest.TempPathFactory) -> Path:
    if os.geteuid() != 0:
        return tmp_path_factory.mktemp("broker")
    # Started as root, Mosquitto drops its privileges (to "mosquitto", or "nobody" where that user
    # does not exist, as here) before it reads the ACL files, like the container does. The files must
    # then be reachable by that user: use a directory directly under the system temporary directory.
    return Path(tempfile.mkdtemp(prefix="starkpel-broker-"))


def _hand_over(root: Path) -> None:
    if os.geteuid() != 0:
        return
    for path in [root, *root.rglob("*")]:
        os.chown(path, NOBODY, NOBODY)
        path.chmod(0o700 if path.is_dir() else 0o600)  # Mosquitto warns about world-readable ACL files


@pytest.fixture(scope="module")
def broker(tmp_path_factory: pytest.TempPathFactory) -> Iterator[Broker]:
    assert COMMAND is not None
    root = _private_root(tmp_path_factory)
    bridge_port = _free_port()
    tenant_ports = {"demo": _free_port(), "other": _free_port()}
    platform_ca, identities = _issue(root)
    conf = _render(root, bridge_port, tenant_ports)
    (root / "data").mkdir()
    _hand_over(root)
    log = root / "mosquitto.log"
    with log.open("wb") as out:
        proc = subprocess.Popen([*COMMAND, "-c", str(conf)], stdout=out, stderr=subprocess.STDOUT)
    try:
        for port in (bridge_port, *tenant_ports.values()):
            _wait_listening(port, proc, log)
        yield Broker(root, platform_ca, bridge_port, tenant_ports, identities, log)
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=TIMEOUT_S)
        except subprocess.TimeoutExpired:
            proc.kill()
        if os.geteuid() == 0:
            shutil.rmtree(root, ignore_errors=True)


# --- MQTT clients ---------------------------------------------------------------------------------
class Client:
    """A paho client that records what happens, for assertions."""

    def __init__(self, broker: Broker, port: int, identity: Identity | None, client_id: str) -> None:
        self.messages: queue.Queue[tuple[str, bytes, bool]] = queue.Queue()
        self.subacks: queue.Queue[list[int]] = queue.Queue()
        self.connected: queue.Queue[bool] = queue.Queue()
        self.disconnected: queue.Queue[object] = queue.Queue()
        self.mqtt = paho.Client(paho.CallbackAPIVersion.VERSION2, client_id=client_id, protocol=paho.MQTTv311)
        self.mqtt.tls_set(ca_certs=str(broker.platform_ca),
                          certfile=str(identity.cert) if identity else None,
                          keyfile=str(identity.key) if identity else None,
                          cert_reqs=ssl.CERT_REQUIRED, tls_version=ssl.PROTOCOL_TLS_CLIENT)
        self.mqtt.on_connect = lambda _c, _u, _f, rc, _p: self.connected.put(not rc.is_failure)
        self.mqtt.on_disconnect = lambda _c, _u, _f, rc, _p: self.disconnected.put(rc)
        self.mqtt.on_message = lambda _c, _u, msg: self.messages.put((msg.topic, msg.payload, bool(msg.retain)))
        self.mqtt.on_subscribe = lambda _c, _u, _m, codes, _p: self.subacks.put([int(c.value) for c in codes])
        self.port = port

    def will(self, topic: str, payload: bytes) -> Client:
        self.mqtt.will_set(topic, payload, qos=1, retain=True)
        return self

    def connect(self) -> bool:
        """True if the broker accepted the TLS handshake and the CONNECT."""
        try:
            self.mqtt.connect("127.0.0.1", self.port, keepalive=30)
        except (ssl.SSLError, OSError):
            return False
        self.mqtt.loop_start()
        try:
            return self.connected.get(timeout=TIMEOUT_S)
        except queue.Empty:
            return False

    def subscribe(self, topic: str) -> list[int]:
        self.mqtt.subscribe(topic, qos=1)
        return self.subacks.get(timeout=TIMEOUT_S)

    def publish(self, topic: str, payload: bytes, retain: bool = False) -> None:
        self.mqtt.publish(topic, payload, qos=1, retain=retain).wait_for_publish(timeout=TIMEOUT_S)

    def received(self, wait_s: float = TIMEOUT_S) -> list[tuple[str, bytes, bool]]:
        out: list[tuple[str, bytes, bool]] = []
        deadline = time.monotonic() + wait_s
        while (left := deadline - time.monotonic()) > 0:
            try:
                out.append(self.messages.get(timeout=left))
            except queue.Empty:
                break
        return out

    def close(self) -> None:
        self.mqtt.disconnect()
        self.mqtt.loop_stop()


@pytest.fixture
def clients(broker: Broker) -> Iterator[list[Client]]:
    made: list[Client] = []
    yield made
    for client in made:
        client.close()


def _table(broker: Broker, clients: list[Client], name: str, client_id: str | None = None,
           listener: str | None = None) -> Client:
    tenant, device = name.split("/")
    port = broker.tenant_ports[listener or tenant]
    client = Client(broker, port, broker.identities[name], client_id or device)
    clients.append(client)
    return client


def _bridge(broker: Broker, clients: list[Client]) -> Client:
    client = Client(broker, broker.bridge_port, broker.identities["bridge"], BRIDGE_CN)
    clients.append(client)
    assert client.connect()
    for topic in ("presence", "state/reported", "telemetry/#", "events", "cmd/res/+"):
        assert client.subscribe(f"starkpel/v1/+/devices/+/{topic}") == [1], topic
    return client


def P(tenant: str, device: str) -> str:  # noqa: N802 - the contract calls this prefix P
    return f"starkpel/v1/{tenant}/devices/{device}"



# --- tests ----------------------------------------------------------------------------------------
def test_table_publishes_only_on_its_own_upstream_topics(broker: Broker, clients: list[Client]) -> None:
    bridge = _bridge(broker, clients)
    table = _table(broker, clients, "demo/mesa-01")
    assert table.connect()
    cmd = str(uuid.uuid4())
    allowed = [f"{P('demo', 'mesa-01')}/{t}" for t in
               ("presence", "state/reported", "telemetry/metrics", "telemetry/latency", "events", f"cmd/res/{cmd}")]
    denied = [
        f"{P('demo', 'mesa-02')}/state/reported",   # another table of the same tenant
        f"{P('other', 'mesa-01')}/state/reported",  # same device id in another tenant
        f"{P('demo', 'mesa-01')}/state/desired",     # downstream topic of its own
        f"{P('demo', 'mesa-01')}/cmd/req/{cmd}",
        "starkpel/v1/demo/devices/mesa-01",          # outside the topic tree of the contract
    ]
    for topic in denied + allowed:
        table.publish(topic, b"{}")
    got = sorted(topic for topic, _payload, retained in bridge.received(QUIET_S + 1) if not retained)
    assert got == sorted(allowed)


def test_table_receives_only_its_own_downstream_topics(broker: Broker, clients: list[Client]) -> None:
    """Mosquitto 2.1.4 with acl_file grants every SUBSCRIBE (SUBACK QoS 1) and enforces read
    access when it delivers; what matters is what reaches the table."""
    bridge = _bridge(broker, clients)
    table = _table(broker, clients, "demo/mesa-01")
    assert table.connect()
    for topic in (f"{P('demo', 'mesa-01')}/state/desired", f"{P('demo', 'mesa-01')}/cmd/req/+",
                  f"{P('demo', 'mesa-02')}/state/desired", f"{P('other', 'mesa-01')}/cmd/req/+",
                  "starkpel/v1/#", "starkpel/v1/demo/devices/+/state/desired", f"{P('demo', 'mesa-02')}/presence"):
        table.subscribe(topic)
    other = _table(broker, clients, "demo/mesa-02")
    assert other.connect()
    other.publish(f"{P('demo', 'mesa-02')}/presence", b"{}")
    cmd = str(uuid.uuid4())
    for target in (P("demo", "mesa-02"), P("other", "mesa-01"), P("demo", "mesa-01")):
        bridge.publish(f"{target}/cmd/req/{cmd}", b"{}")
        bridge.publish(f"{target}/state/desired", b"{}")
    got = sorted({topic for topic, _payload, _retain in table.received(QUIET_S + 1)})
    assert got == [f"{P('demo', 'mesa-01')}/cmd/req/{cmd}", f"{P('demo', 'mesa-01')}/state/desired"]


def test_bridge_reaches_exactly_the_addressed_table(broker: Broker, clients: list[Client]) -> None:
    bridge = _bridge(broker, clients)
    tables = {name: _table(broker, clients, name) for name in ("demo/mesa-01", "demo/mesa-02", "other/mesa-01")}
    # demo/mesa-01 and other/mesa-01 share the client id "mesa-01": connect them one at a time.
    for name in ("demo/mesa-01", "demo/mesa-02"):
        assert tables[name].connect()
        tenant, device = name.split("/")
        assert tables[name].subscribe(f"{P(tenant, device)}/state/desired") == [1]
    bridge.publish(f"{P('demo', 'mesa-01')}/state/desired", b'{"v":1}', retain=True)
    assert [(t, p) for t, p, _r in tables["demo/mesa-01"].received(QUIET_S)] == [
        (f"{P('demo', 'mesa-01')}/state/desired", b'{"v":1}')]
    assert tables["demo/mesa-02"].received(QUIET_S) == []
    tables["demo/mesa-01"].close()
    # The retained desired of demo/mesa-01 is not visible to other/mesa-01 (different tenant level).
    assert tables["other/mesa-01"].connect()
    assert tables["other/mesa-01"].subscribe(f"{P('other', 'mesa-01')}/state/desired") == [1]
    assert tables["other/mesa-01"].received(QUIET_S) == []
    bridge.publish(f"{P('demo', 'mesa-01')}/state/desired", b"", retain=True)  # clear the retained message


def test_bridge_cannot_publish_upstream_topics(broker: Broker, clients: list[Client]) -> None:
    bridge = _bridge(broker, clients)  # subscribed to state/reported, so it would see its own message
    bridge.publish(f"{P('demo', 'mesa-01')}/state/reported", b"{}")
    assert bridge.received(QUIET_S) == []


@pytest.mark.parametrize(("identity", "listener"), [
    ("other/mesa-01", "demo"),   # certificate of another tenant's CA
    ("bridge", "demo"),          # platform certificate on a table listener
    ("demo/mesa-01", "bridge"),  # table certificate on the bridge listener
    (None, "demo"),              # no client certificate
    (None, "bridge"),
])
def test_wrong_or_missing_certificate_is_refused(broker: Broker, clients: list[Client], identity: str | None,
                                                 listener: str) -> None:
    port = broker.bridge_port if listener == "bridge" else broker.tenant_ports[listener]
    client = Client(broker, port, broker.identities[identity] if identity else None, "probe")
    clients.append(client)
    assert client.connect() is False


def test_client_id_is_taken_from_the_certificate(broker: Broker, clients: list[Client]) -> None:
    victim = _table(broker, clients, "demo/mesa-02")
    assert victim.connect()
    # demo/mesa-01 asks for the client id of demo/mesa-02; the broker replaces it with its own CN.
    intruder = _table(broker, clients, "demo/mesa-01", client_id="mesa-02")
    assert intruder.connect()
    with pytest.raises(queue.Empty):
        victim.disconnected.get(timeout=QUIET_S)


def test_last_will_reaches_the_bridge(broker: Broker, clients: list[Client]) -> None:
    bridge = _bridge(broker, clients)
    topic = f"{P('demo', 'mesa-02')}/presence"
    table = _table(broker, clients, "demo/mesa-02").will(topic, b"offline")
    assert table.connect()
    table.mqtt.socket().close()  # abrupt loss of the connection: the broker publishes the will
    got = [(t, p) for t, p, _r in bridge.received(TIMEOUT_S)]
    assert (topic, b"offline") in got


def test_known_limit_same_device_id_in_two_tenants_share_one_client_id(broker: Broker,
                                                                        clients: list[Client]) -> None:
    """Characterisation of a documented limit (deploy/README.md): client identifiers are global in
    the broker and equal to device_id, which is unique only inside a tenant."""
    first = _table(broker, clients, "demo/mesa-01")
    assert first.connect()
    second = _table(broker, clients, "other/mesa-01")
    assert second.connect()
    assert first.disconnected.get(timeout=TIMEOUT_S) is not None


#: The one notice Mosquitto 2.1 prints for this configuration (deploy/README.md explains it).
KNOWN_NOTICE = re.compile(r"The 'per_listener_settings' option is now deprecated and will be removed in version 3\.0\.")
#: Notices about the test machine, not about the configuration: no "mosquitto" user outside the
#: image, and no IPv6 in some build environments.
ENVIRONMENT_NOTICE = re.compile(r"Unable to drop privileges to 'mosquitto'|Address family not supported by protocol")


def test_broker_log_has_no_configuration_problem(broker: Broker) -> None:
    lines = broker.log.read_text(encoding="utf-8", errors="replace").splitlines()
    # Only the start-up lines: later lines report the refused TLS handshakes these tests provoke.
    end = next(i for i, line in enumerate(lines) if re.search(r"mosquitto version \S+ running", line))
    startup = lines[: end + 1]
    problems = [line for line in startup if re.search(r"(?i)error|warning|unknown|deprecated|replace this|invalid",
                                                       line) and not KNOWN_NOTICE.search(line)
                and not ENVIRONMENT_NOTICE.search(line)]
    assert problems == []
    assert any(KNOWN_NOTICE.search(line) for line in startup)


def test_dev_profile_starts_and_relays_plain_mqtt(tmp_path_factory: pytest.TempPathFactory) -> None:
    """The development profile (compose/mosquitto/dev/mosquitto.conf) with its port and data path
    rewritten: an anonymous plain client reaches another one."""
    assert COMMAND is not None
    root = _private_root(tmp_path_factory)
    port = _free_port()
    text = (HARDENED.parent / "dev" / "mosquitto.conf").read_text(encoding="utf-8")
    assert "listener 1883" in text
    text = text.replace("listener 1883", f"listener {port} 127.0.0.1").replace("/mosquitto/data/", f"{root}/data/")
    (root / "data").mkdir()
    conf = root / "mosquitto.conf"
    conf.write_text(text, encoding="utf-8")
    _hand_over(root)
    log = root / "dev.log"
    with log.open("wb") as out:
        proc = subprocess.Popen([*COMMAND, "-c", str(conf)], stdout=out, stderr=subprocess.STDOUT)
    try:
        _wait_listening(port, proc, log)
        received: queue.Queue[bytes] = queue.Queue()
        sub = paho.Client(paho.CallbackAPIVersion.VERSION2, client_id="dev-sub", protocol=paho.MQTTv311)
        sub.on_message = lambda _c, _u, msg: received.put(msg.payload)
        subscribed: queue.Queue[int] = queue.Queue()
        sub.on_subscribe = lambda _c, _u, mid, _codes, _p: subscribed.put(mid)
        sub.connect("127.0.0.1", port)
        sub.loop_start()
        sub.subscribe("starkpel/v1/demo/devices/mesa-01/presence", qos=1)
        subscribed.get(timeout=TIMEOUT_S)
        pub = paho.Client(paho.CallbackAPIVersion.VERSION2, client_id="dev-pub", protocol=paho.MQTTv311)
        pub.connect("127.0.0.1", port)
        pub.loop_start()
        pub.publish("starkpel/v1/demo/devices/mesa-01/presence", b"{}", qos=1).wait_for_publish(timeout=TIMEOUT_S)
        assert received.get(timeout=TIMEOUT_S) == b"{}"
        for client in (sub, pub):
            client.disconnect()
            client.loop_stop()
        startup = log.read_text(encoding="utf-8", errors="replace").splitlines()
        assert [line for line in startup if re.search(r"(?i)error|deprecated|unknown", line)] == []
    finally:
        proc.terminate()
        proc.wait(timeout=TIMEOUT_S)
        if os.geteuid() == 0:
            shutil.rmtree(root, ignore_errors=True)
