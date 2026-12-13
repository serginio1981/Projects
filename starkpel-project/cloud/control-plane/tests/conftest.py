"""Fixtures: a fresh application per test (temporary SQLite database and object store), tokens
signed by keys generated for the test session, and a ``World`` that drives the API."""

from __future__ import annotations

import uuid
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
from cryptography.hazmat.primitives.asymmetric import ec
from fastapi.testclient import TestClient

from helpers import (
    AUDIENCE,
    DEVICE_AUDIENCE,
    DEVICE_ISSUER,
    ISSUER,
    Bundle,
    BundleKey,
    EnrolledDevice,
    TokenKeys,
    build_bundle,
    chain_lines,
    example_attestation,
    make_csr,
    session_records,
)
from starkpel_cp.config import Settings
from starkpel_cp.context import TenantContext
from starkpel_cp.db import Base
from starkpel_cp.main import create_app
from starkpel_cp.models import metadata
from starkpel_cp.security.principal import Principal
from starkpel_cp.tenancy.scope import bind_tenant

ENG, IMG, SUR, ADM = "case_engineer", "imaging_specialist", "surgeon", "tenant_admin"
USERS = {ENG: "eng-1", IMG: "img-1", SUR: "sur-1", ADM: "adm-1"}


@pytest.fixture(scope="session")
def token_keys() -> TokenKeys:
    return TokenKeys()


def make_settings(tmp_path: Path, token_keys: TokenKeys, **overrides: Any) -> Settings:
    (tmp_path / "store").mkdir(exist_ok=True)
    (tmp_path / "tmp").mkdir(exist_ok=True)
    values: dict[str, Any] = {
        "database_url": f"sqlite:///{tmp_path / 'cp.db'}",
        "jwt_issuer": ISSUER, "jwt_audience": AUDIENCE, "jwt_jwks": token_keys.jwks(),
        "jwt_algorithms": ("ES256", "EdDSA"),
        "device_token_issuer": DEVICE_ISSUER, "device_token_audience": DEVICE_AUDIENCE,
        "device_token_jwks": token_keys.device_jwks(),
        "storage_backend": "local", "storage_local_root": tmp_path / "store", "temp_dir": tmp_path / "tmp",
        "user_ref_refresh_s": 0,
        "key_provider_local_dir": tmp_path / "keys",
    }
    values.update(overrides)
    return Settings(**values)


class World:
    """Drives the API as the people of two tenants, ``t1`` and ``t2``."""

    def __init__(self, client: TestClient, keys: TokenKeys) -> None:
        self.client = client
        self.keys = keys
        self.app = client.app
        self.container = client.app.state.container  # type: ignore[attr-defined]
        self.bundle_keys: dict[str, BundleKey] = {}
        self.enrolled: dict[tuple[str, str], EnrolledDevice] = {}

    # --- tokens ---------------------------------------------------------------------------
    def headers(self, role: str | list[str], tenant: str | None = "t1", sub: str | None = None,
                **extra: str) -> dict[str, str]:
        roles = [role] if isinstance(role, str) else role
        subject = sub or (USERS.get(roles[0], "user-x") if roles else "user-x")
        token = self.keys.user_token(subject, tenant, roles)
        return {"Authorization": f"Bearer {token}", **extra}

    def platform(self, **extra: str) -> dict[str, str]:
        return {"Authorization": f"Bearer {self.keys.user_token('pa-1', None, ['platform_admin'])}", **extra}

    def device(self, tenant: str = "t1", device_id: str = "table-01") -> dict[str, str]:
        return {"Authorization": f"Bearer {self.keys.device_token(device_id, tenant)}"}

    # --- setup ----------------------------------------------------------------------------
    def create_tenant(self, tenant_id: str) -> None:
        r = self.client.post("/api/v1/tenants", json={"tenant_id": tenant_id, "display_name": f"Hospital {tenant_id}"},
                             headers=self.platform())
        assert r.status_code == 201, r.text

    def register_key(self, tenant: str = "t1", key: BundleKey | None = None) -> BundleKey:
        key = key or BundleKey.generate()
        r = self.client.post("/api/v1/signing-keys", json=key.pub_json(), headers=self.headers(ADM, tenant))
        assert r.status_code == 201, r.text
        self.bundle_keys[tenant] = key
        return key

    def get_case(self, case_id: str, tenant: str = "t1") -> dict[str, Any]:
        r = self.client.get(f"/api/v1/cases/{case_id}", headers=self.headers(ENG, tenant))
        assert r.status_code == 200, r.text
        return r.json()

    def etag(self, case_id: str, tenant: str = "t1") -> str:
        return f'"{self.get_case(case_id, tenant)["row_version"]}"'

    def create_case(self, tenant: str = "t1", title: str = "Synthetic phantom") -> str:
        r = self.client.post("/api/v1/cases", json={"title": title}, headers=self.headers(ENG, tenant))
        assert r.status_code == 201, r.text
        return r.json()["case_id"]

    def register_source(self, case_id: str, tenant: str = "t1", kind: str = "synthetic_phantom") -> Any:
        body: dict[str, Any] = {"kind": kind}
        if kind == "deidentified_study":
            body["deid_attestation"] = example_attestation()
        return self.client.post(f"/api/v1/cases/{case_id}/source", json=body,
                                headers=self.headers(ENG, tenant, **{"If-Match": self.etag(case_id, tenant)}))

    def bundle_for(self, case_id: str, version: int = 1, tenant: str = "t1", kind: str = "synthetic_phantom",
                   key: BundleKey | None = None) -> Bundle:
        key = key or self.bundle_keys[tenant]
        attestation = example_attestation() if kind == "deidentified_study" else None
        return build_bundle(case_id, version, key, kind=kind, attestation=attestation)

    def upload(self, case_id: str, data: bytes, tenant: str = "t1", role: str = ENG, sub: str | None = None,
               if_match: str | None = None) -> Any:
        headers = self.headers(role, tenant, sub=sub, **{"Content-Type": "application/x-tar",
                                                         "If-Match": if_match or self.etag(case_id, tenant)})
        return self.client.post(f"/api/v1/cases/{case_id}/bundles", content=data, headers=headers)

    def qc(self, case_id: str, outcome: str = "pass", role: str = IMG, tenant: str = "t1",
           sha: str | None = None, sub: str | None = None) -> Any:
        case = self.get_case(case_id, tenant)
        sha = sha or (case["current_bundle"] or {}).get("manifest_sha256") or "0" * 64
        return self.client.post(f"/api/v1/cases/{case_id}/qc-reviews",
                                json={"manifest_sha256": sha, "outcome": outcome},
                                headers=self.headers(role, tenant, sub=sub, **{"If-Match": f'"{case["row_version"]}"'}))

    def approve(self, case_id: str, decision: str = "approved", tenant: str = "t1", sha: str | None = None) -> Any:
        case = self.get_case(case_id, tenant)
        sha = sha or (case["current_bundle"] or {}).get("manifest_sha256") or "0" * 64
        body: dict[str, Any] = {"manifest_sha256": sha, "decision": decision}
        if decision == "approved":
            body["scope_note"] = "Approved for rehearsal of the reference approach only."
        return self.client.post(f"/api/v1/cases/{case_id}/approvals", json=body,
                                headers=self.headers(SUR, tenant, **{"If-Match": f'"{case["row_version"]}"'}))

    def withdraw(self, case_id: str, tenant: str = "t1", role: str = SUR) -> Any:
        return self.client.post(f"/api/v1/cases/{case_id}/withdraw", json={"reason": "Superseded by a new study."},
                                headers=self.headers(role, tenant, **{"If-Match": self.etag(case_id, tenant)}))

    def archive(self, case_id: str, tenant: str = "t1") -> Any:
        return self.client.post(f"/api/v1/cases/{case_id}/archive",
                                headers=self.headers(ADM, tenant, **{"If-Match": self.etag(case_id, tenant)}))

    def publish(self, case_id: str, tenant: str = "t1", device_id: str = "table-01") -> None:
        """``clinically_approved -> published`` through its HTTP route (part B): publishing a case
        to a device."""
        r = self.client.post(f"/api/v1/devices/{device_id}/cases", json={"case_id": case_id},
                             headers=self.headers(ENG, tenant))
        assert r.status_code in (200, 201), r.text

    # --- devices (part B) -----------------------------------------------------------------
    def register_device(self, tenant: str = "t1", device_id: str = "table-01") -> Any:
        return self.client.post("/api/v1/devices", json={"device_id": device_id}, headers=self.headers(ADM, tenant))

    def enrollment_token(self, tenant: str = "t1", device_id: str = "table-01", **body: Any) -> str:
        r = self.client.post(f"/api/v1/devices/{device_id}/enrollment-tokens", json=body,
                             headers=self.headers(ADM, tenant))
        assert r.status_code == 201, r.text
        return str(r.json()["token"])

    def enroll(self, tenant: str = "t1", device_id: str = "table-01", key: Any = None) -> EnrolledDevice:
        """Register (when needed) and enroll a device with a fresh key; returns its credentials."""
        if self.client.get(f"/api/v1/devices/{device_id}", headers=self.headers(ADM, tenant)).status_code == 404:
            assert self.register_device(tenant, device_id).status_code == 201
        key = key or ec.generate_private_key(ec.SECP256R1())
        token = self.enrollment_token(tenant, device_id)
        r = self.client.post("/api/v1/device/enroll", json={"enrollment_token": token,
                                                            "csr_pem": make_csr(key, tenant, device_id)})
        assert r.status_code == 200, r.text
        device = EnrolledDevice(tenant, device_id, key, r.json())
        self.enrolled[(tenant, device_id)] = device
        return device

    def device_access(self, tenant: str = "t1", device_id: str = "table-01") -> dict[str, str]:
        """Headers with a device access token obtained through the proof-of-possession exchange."""
        device = self.enrolled[(tenant, device_id)]
        r = self.client.post("/api/v1/device/token", json={"assertion": device.assertion()})
        assert r.status_code == 200, r.text
        return {"Authorization": f"Bearer {r.json()['access_token']}"}

    def case_ref(self, case_id: str, tenant: str = "t1") -> dict[str, Any]:
        bundle = self.get_case(case_id, tenant)["current_bundle"]
        return {"case_id": case_id, "case_version": bundle["case_version"],
                "manifest_sha256": bundle["manifest_sha256"]}

    def put_log(self, tenant: str, device_id: str, session_id: str, content: bytes,
                headers: dict[str, str] | None = None) -> Any:
        return self.client.put(f"/api/v1/device/sessions/{session_id}/log", content=content,
                               headers={**(headers or self.device(tenant, device_id)),
                                        "Content-Type": "application/x-ndjson"})

    def upload_session(self, tenant: str, device_id: str, case_id: str, ticket_id: str | None,
                       extra: list[dict[str, Any]] | None = None) -> str:
        """Upload a small valid session log of ``device_id``; returns its session id."""
        session_id = str(uuid.uuid4())
        content = chain_lines(session_records(session_id, tenant, device_id, self.case_ref(case_id, tenant),
                                              ticket_id=ticket_id, extra=extra))
        r = self.put_log(tenant, device_id, session_id, content)
        assert r.status_code == 201, r.text
        return session_id

    def as_device(self, tenant: str, device_id: str) -> TenantContext:
        """A service context of a device (what the MQTT bridge uses); the caller commits."""
        session = self.container.session_factory()
        bind_tenant(session, tenant)
        principal = Principal("device", device_id, tenant, frozenset({"device"}), "mqtt-bridge")
        return TenantContext(session, tenant, principal, self.container)

    def case_in_state(self, state: str, tenant: str = "t1") -> str:
        """A new case brought to ``state`` through its normal path."""
        case_id = self.create_case(tenant)
        if state == "draft":
            return case_id
        assert self.register_source(case_id, tenant).status_code == 200
        if state == "deidentified":
            return case_id
        r = self.upload(case_id, self.bundle_for(case_id, 1, tenant).tar(), tenant)
        assert r.status_code == 201, r.text
        if state == "modeled":
            return case_id
        assert self.qc(case_id, tenant=tenant).status_code == 201
        if state == "qc_passed":
            return case_id
        assert self.approve(case_id, tenant=tenant).status_code == 201
        if state == "clinically_approved":
            return case_id
        if state in {"published", "archived"}:
            self.publish(case_id, tenant)
            if state == "published":
                return case_id
            assert self.archive(case_id, tenant).status_code == 200
            return case_id
        assert self.withdraw(case_id, tenant).status_code == 200
        if state == "withdrawn":
            return case_id
        raise ValueError(state)


@pytest.fixture
def app_settings(tmp_path: Path, token_keys: TokenKeys) -> Settings:
    return make_settings(tmp_path, token_keys)


@pytest.fixture
def client(app_settings: Settings) -> Iterator[TestClient]:
    app = create_app(app_settings)
    assert metadata is Base.metadata
    metadata.create_all(app.state.container.engine)
    with TestClient(app) as test_client:
        yield test_client
    app.state.container.engine.dispose()


@pytest.fixture
def world(client: TestClient, token_keys: TokenKeys) -> World:
    w = World(client, token_keys)
    w.create_tenant("t1")
    w.create_tenant("t2")
    w.register_key("t1")
    w.register_key("t2")
    w.enroll("t1", "table-01")
    w.enroll("t2", "table-01")
    return w
