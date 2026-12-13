"""Devices: registration, enrollment with a one-time token and a CSR, the tenant's device CA, the
proof-of-possession token exchange, revocation, and the local key provider."""

from __future__ import annotations

import os
import stat
from datetime import UTC, datetime, timedelta
from pathlib import Path

import pytest
from cryptography import x509
from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives.asymmetric import ec, rsa
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

from conftest import ADM, ENG, World
from helpers import make_csr
from starkpel_cp.clock import ManualClock
from starkpel_cp.keys.provider import KeyProviderError, LocalFileKeyProvider


def _enroll(world: World, token: str, csr: str) -> object:
    return world.client.post("/api/v1/device/enroll", json={"enrollment_token": token, "csr_pem": csr})


def _audit(world: World, action: str, tenant: str = "t1") -> list[dict[str, object]]:
    r = world.client.get("/api/v1/audit/events", params={"action": action}, headers=world.headers(ADM, tenant))
    return list(r.json()["items"])


def test_register_requires_tenant_admin_and_ids_are_unique(world: World) -> None:
    assert world.client.post("/api/v1/devices", json={"device_id": "table-02"},
                             headers=world.headers(ENG)).status_code == 403
    r = world.register_device("t1", "table-02")
    assert r.status_code == 201 and r.json()["status"] == "registered" and r.json()["certificate"] is None
    assert world.register_device("t1", "table-02").json()["code"] == "device_exists"
    listed = world.client.get("/api/v1/devices", headers=world.headers(ENG)).json()["items"]
    assert {d["device_id"] for d in listed} == {"table-01", "table-02"}


def test_enrollment_token_works_exactly_once(world: World) -> None:
    world.register_device("t1", "table-02")
    token = world.enrollment_token("t1", "table-02")
    assert token.startswith("spe1.t1.")
    key = ec.generate_private_key(ec.SECP256R1())
    first = _enroll(world, token, make_csr(key, "t1", "table-02"))
    assert first.status_code == 200, first.text
    body = first.json()
    assert body["device_id"] == "table-02" and body["mqtt"]["topic_prefix"] == "starkpel/v1/t1/devices/table-02"
    second = _enroll(world, token, make_csr(key, "t1", "table-02"))
    assert second.status_code == 401 and second.json()["code"] == "invalid_enrollment_token"
    refusals = [e for e in _audit(world, "device.enroll") if e["outcome"] == "rejected"]
    assert refusals[-1]["code"] == "enrollment_token_used"
    device = world.client.get("/api/v1/devices/table-02", headers=world.headers(ADM)).json()
    assert device["status"] == "active" and device["certificate"]["key_algorithm"] == "ec-secp256r1"


def test_unknown_and_malformed_tokens(world: World) -> None:
    world.register_device("t1", "table-02")
    token = world.enrollment_token("t1", "table-02")
    csr = make_csr(ec.generate_private_key(ec.SECP256R1()), "t1", "table-02")
    for bad in (token[:-1] + ("A" if token[-1] != "A" else "B"), "spe1.t1.x.y", token.replace(".t1.", ".t2.")):
        r = _enroll(world, bad, csr)
        assert r.status_code == 401 and r.json()["code"] == "invalid_enrollment_token"
    assert _enroll(world, token, csr).status_code == 200


def test_expired_token_is_refused(world: World) -> None:
    world.register_device("t1", "table-02")
    token = world.enrollment_token("t1", "table-02", ttl_s=60)
    world.container.clock = ManualClock(datetime.now(UTC) + timedelta(seconds=61))
    r = _enroll(world, token, make_csr(ec.generate_private_key(ec.SECP256R1()), "t1", "table-02"))
    assert r.status_code == 401
    assert [e for e in _audit(world, "device.enroll") if e["outcome"] == "rejected"][-1]["code"] == \
        "enrollment_token_expired"
    assert world.client.get("/api/v1/devices/table-02", headers=world.headers(ADM)).json()["status"] == "registered"


@pytest.mark.parametrize(("case", "code"), [
    ("rsa2048", "weak_key"),
    ("secp256k1", "weak_key"),
    ("other_device_cn", "csr_subject_mismatch"),
    ("other_tenant_o", "csr_subject_mismatch"),
    ("foreign_san", "csr_subject_mismatch"),
    ("garbage", "csr_invalid"),
])
def test_weak_or_manipulated_csr_is_refused_without_consuming_the_token(world: World, case: str, code: str) -> None:
    world.register_device("t1", "table-02")
    token = world.enrollment_token("t1", "table-02")
    good_key = ec.generate_private_key(ec.SECP256R1())
    csr = {
        "rsa2048": lambda: make_csr(rsa.generate_private_key(65537, 2048), "t1", "table-02"),
        "secp256k1": lambda: make_csr(ec.generate_private_key(ec.SECP256K1()), "t1", "table-02"),
        "other_device_cn": lambda: make_csr(good_key, "t1", "table-02", common_name="table-01"),
        "other_tenant_o": lambda: make_csr(good_key, "t1", "table-02", organization="t2"),
        "foreign_san": lambda: make_csr(good_key, "t1", "table-02",
                                        extra_san="urn:starkpel:tenant:t2:device:table-02"),
        "garbage": lambda: "-----BEGIN CERTIFICATE REQUEST-----\nAAAA\n-----END CERTIFICATE REQUEST-----\n",
    }[case]()
    r = _enroll(world, token, csr)
    assert r.status_code == 422 and r.json()["code"] == code, r.text
    # the refusal consumed nothing: the same token still enrolls with a correct request
    assert _enroll(world, token, make_csr(good_key, "t1", "table-02")).status_code == 200


def test_ed25519_and_rsa3072_keys_are_accepted(world: World) -> None:
    for device_id, key in (("table-03", Ed25519PrivateKey.generate()),
                           ("table-04", rsa.generate_private_key(65537, 3072))):
        world.register_device("t1", device_id)
        r = _enroll(world, world.enrollment_token("t1", device_id), make_csr(key, "t1", device_id))
        assert r.status_code == 200, r.text


def test_certificate_identifies_device_and_chains_to_its_tenant_ca_only(world: World) -> None:
    mine = world.enrolled[("t1", "table-01")].enrollment
    other = world.enrolled[("t2", "table-01")].enrollment
    cert = x509.load_pem_x509_certificate(mine["certificate_pem"].encode())
    ca = x509.load_pem_x509_certificate(mine["ca_certificates_pem"][0].encode())
    other_ca = x509.load_pem_x509_certificate(other["ca_certificates_pem"][0].encode())
    assert cert.subject.get_attributes_for_oid(NameOID.COMMON_NAME)[0].value == "table-01"
    assert cert.subject.get_attributes_for_oid(NameOID.ORGANIZATION_NAME)[0].value == "t1"
    san = cert.extensions.get_extension_for_class(x509.SubjectAlternativeName).value
    assert san.get_values_for_type(x509.UniformResourceIdentifier) == ["urn:starkpel:tenant:t1:device:table-01"]
    assert cert.extensions.get_extension_for_class(x509.BasicConstraints).value.ca is False
    assert ExtendedKeyUsageOID.CLIENT_AUTH in cert.extensions.get_extension_for_class(x509.ExtendedKeyUsage).value
    cert.verify_directly_issued_by(ca)
    assert ca.extensions.get_extension_for_class(x509.BasicConstraints).value.ca is True
    with pytest.raises((ValueError, InvalidSignature)):
        cert.verify_directly_issued_by(other_ca)
    assert ca.public_key() != other_ca.public_key()
    # the tenant's CA is the same for every device of the tenant
    again = world.enroll("t1", "table-02").enrollment
    assert again["ca_certificates_pem"] == mine["ca_certificates_pem"]


def test_enrollment_returns_the_trust_store(world: World) -> None:
    store = world.enrolled[("t1", "table-01")].enrollment["trust_store"]
    usages = {u for k in store for u in k["usages"]}
    assert usages == {"bundle", "ticket", "ota"}
    bundle_keys = [k["key_id"] for k in store if "bundle" in k["usages"]]
    assert bundle_keys == [world.bundle_keys["t1"].key_id]
    t2_ticket = [k for k in world.enrolled[("t2", "table-01")].enrollment["trust_store"] if "ticket" in k["usages"]]
    t1_ticket = [k for k in store if "ticket" in k["usages"]]
    assert t1_ticket[0]["public_key_hex"] != t2_ticket[0]["public_key_hex"]  # one ticket key per tenant


def test_token_exchange_by_proof_of_possession(world: World) -> None:
    device = world.enrolled[("t1", "table-01")]
    headers = world.device_access("t1", "table-01")
    # an access token reaches the device API (a bundle that is not assigned answers 404, not 401)
    r = world.client.get("/api/v1/device/bundles/" + "a" * 64 + "/manifest.json", headers=headers)
    assert r.status_code == 404
    # replay of the same assertion
    assertion = device.assertion(jti="fixed-jti-0001")
    assert world.client.post("/api/v1/device/token", json={"assertion": assertion}).status_code == 200
    assert world.client.post("/api/v1/device/token", json={"assertion": assertion}).status_code == 401
    # too long, wrong audience, other tenant claim, signed by a key that is not the certificate's
    for bad in (device.assertion(lifetime_s=3600), device.assertion(audience="something-else"),
                device.assertion(tenant_id="t2")):
        assert world.client.post("/api/v1/device/token", json={"assertion": bad}).status_code == 401
    impostor = type(device)(device.tenant_id, device.device_id, ec.generate_private_key(ec.SECP256R1()),
                            device.enrollment)
    r = world.client.post("/api/v1/device/token", json={"assertion": impostor.assertion()})
    assert r.status_code == 401 and r.json()["code"] == "invalid_assertion"
    codes = {e["code"] for e in _audit(world, "device.token") if e["outcome"] == "rejected"}
    assert {"assertion_replayed", "assertion_invalid"} <= codes


def test_reenrollment_revokes_the_previous_certificate(world: World) -> None:
    old = world.enrolled[("t1", "table-01")]
    world.enroll("t1", "table-01")
    r = world.client.post("/api/v1/device/token", json={"assertion": old.assertion()})
    assert r.status_code == 401
    assert world.client.post("/api/v1/device/token",
                             json={"assertion": world.enrolled[("t1", "table-01")].assertion()}).status_code == 200


def test_revoked_device_is_refused_everywhere(world: World) -> None:
    device = world.enrolled[("t1", "table-01")]
    access = world.device_access("t1", "table-01")
    pending_token = world.enrollment_token("t1", "table-01")
    etag = f'"{world.client.get("/api/v1/devices/table-01", headers=world.headers(ADM)).json()["row_version"]}"'
    r = world.client.post("/api/v1/devices/table-01/revoke", json={"reason": "stolen"},
                          headers=world.headers(ADM, **{"If-Match": etag}))
    assert r.status_code == 200 and r.json()["status"] == "revoked"
    # token exchange, device API with a still-unexpired access token, enrollment, a new token
    assert world.client.post("/api/v1/device/token", json={"assertion": device.assertion()}).status_code == 401
    r = world.client.get("/api/v1/device/bundles/" + "a" * 64 + "/manifest.json", headers=access)
    assert r.status_code == 401 and r.json()["code"] == "device_inactive"
    csr = make_csr(ec.generate_private_key(ec.SECP256R1()), "t1", "table-01")
    assert _enroll(world, pending_token, csr).status_code == 401
    assert world.client.post("/api/v1/devices/table-01/enrollment-tokens", json={},
                             headers=world.headers(ADM)).json()["code"] == "device_revoked"
    # the last desired is empty and queued for the bridge
    shadow = world.client.get("/api/v1/devices/table-01/shadow", headers=world.headers(ADM)).json()
    assert shadow["desired"]["cases"] == [] and shadow["desired"]["tickets"] == []


def test_local_key_provider_keeps_keys_private(tmp_path: Path) -> None:
    directory = tmp_path / "keys"
    provider = LocalFileKeyProvider(directory)
    provider.ensure_key("tenants/t1/device-ca", "ec-p256")
    provider.ensure_key("tenants/t1/ticket-signing", "ed25519")
    assert stat.S_IMODE(directory.stat().st_mode) == 0o700
    files = [p for p in directory.rglob("*") if p.is_file()]
    assert len(files) == 2 and all(stat.S_IMODE(p.stat().st_mode) == 0o600 for p in files)
    signature = provider.sign("tenants/t1/ticket-signing", b"payload")
    public = provider.public_key("tenants/t1/ticket-signing")
    public.verify(signature, b"payload")  # type: ignore[call-arg]
    # same key on a second provider (restart), refused when readable by others or of another type
    assert LocalFileKeyProvider(directory).ed25519_public_bytes("tenants/t1/ticket-signing") == \
        provider.ed25519_public_bytes("tenants/t1/ticket-signing")
    with pytest.raises(KeyProviderError):
        provider.ensure_key("tenants/t1/ticket-signing", "ec-p256")
    os.chmod(files[0], 0o644)
    with pytest.raises(KeyProviderError):
        for ref in ("tenants/t1/device-ca", "tenants/t1/ticket-signing"):
            LocalFileKeyProvider(directory).public_key(ref)
    with pytest.raises(KeyProviderError):
        provider.ensure_key("../escape", "ed25519")


def test_without_key_provider_enrollment_is_unavailable(tmp_path: Path, token_keys: object) -> None:
    from fastapi.testclient import TestClient

    from conftest import make_settings
    from starkpel_cp.main import create_app
    from starkpel_cp.models import metadata

    app = create_app(make_settings(tmp_path, token_keys, key_provider_local_dir=None))  # type: ignore[arg-type]
    metadata.create_all(app.state.container.engine)
    with TestClient(app) as client:
        r = client.post("/api/v1/device/enroll", json={"enrollment_token": "spe1.t1." + "0" * 32 + "." + "A" * 43,
                                                       "csr_pem": "x"})
        assert r.status_code == 401  # unknown tenant first; nothing reveals the provider state
    app.state.container.engine.dispose()


@pytest.mark.parametrize("already_enrolled", [False, True])
def test_a_token_used_concurrently_is_consumed_once(world: World, monkeypatch: pytest.MonkeyPatch,
                                                    already_enrolled: bool) -> None:
    """Two enrollments with the same token that overlap: the second to commit fails (the device
    row is versioned), so the one-time token never issues two certificates (review check)."""
    from starkpel_cp.devices import pki
    from starkpel_cp.devices import service as device_service

    if already_enrolled:
        world.enroll("t1", "table-07")
    else:
        world.register_device("t1", "table-07")
    token = world.enrollment_token("t1", "table-07")
    csr = make_csr(ec.generate_private_key(ec.SECP256R1()), "t1", "table-07")
    original = pki.check_csr
    raced: list[bool] = []

    def check_while_another_request_enrolls(csr_pem: str, tenant_id: str, device_id: str) -> object:
        if not raced:
            raced.append(True)
            with world.container.session_factory() as other:  # the concurrent request commits first
                device_service.enroll(other, world.container, token, csr, None)
                other.commit()
        return original(csr_pem, tenant_id, device_id)

    monkeypatch.setattr(pki, "check_csr", check_while_another_request_enrolls)
    r = _enroll(world, token, csr)
    assert raced and r.status_code == 409 and r.json()["code"] == "concurrent_modification"
    device = world.client.get("/api/v1/devices/table-07", headers=world.headers(ADM)).json()
    assert device["status"] == "active"
    with world.container.session_factory() as db:
        from sqlalchemy import select

        from starkpel_cp.devices.models import DeviceCertificate
        from starkpel_cp.tenancy.scope import bind_tenant

        bind_tenant(db, "t1")
        certificates = db.scalars(select(DeviceCertificate).where(
            DeviceCertificate.tenant_id == "t1", DeviceCertificate.device_id == "table-07")).all()
    assert sum(c.status == "active" for c in certificates) == 1
    assert len(certificates) == (2 if already_enrolled else 1)
