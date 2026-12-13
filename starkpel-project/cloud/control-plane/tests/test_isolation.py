"""Tenant isolation: a resource of another tenant is answered with 404 on every endpoint that
names one, with valid bodies and ``If-Match: *``, and nothing changes in the owning tenant."""

from __future__ import annotations

from typing import Any

import pytest

from conftest import ADM, ENG, IMG, SUR, World
from helpers import BundleKey
from starkpel_cp.security.permissions import PERMISSIONS
from starkpel_cp.tenancy.scope import TenantScopeError

ALL_PEOPLE = [SUR, IMG, ENG, ADM]
RESOURCE_PARAMS = ("{case_id}", "{key_id}", "{manifest_sha256}", "{device_id}", "{ticket_id}", "{session_id}")
#: The upload of a session log names a session the calling device creates; its isolation (a log of
#: another tenant's device) is proven in test_sessions.py.
NOT_A_LOOKUP = {("PUT", "/api/v1/device/sessions/{session_id}/log")}


def _body(method: str, template: str, sha: str, world: World, owned: dict[str, str]) -> dict[str, Any]:
    if method not in {"POST", "PATCH"}:
        return {}
    if template.endswith("/bundles"):
        return {"content": b"not-a-tar", "headers": {"Content-Type": "application/x-tar"}}
    bodies: dict[str, dict[str, Any]] = {
        "/tickets/{ticket_id}/revoke": {"reason": "other"},
        "/devices/{device_id}/cases": {"case_id": owned["case_id"]},
        "/devices/{device_id}/commands": {"name": "ping"},
        "/shadow/desired": {"sim_quality": "low"},
        "/enrollment-tokens": {},
        "/source": {"kind": "synthetic_phantom"},
        "/qc-reviews": {"manifest_sha256": sha, "outcome": "pass"},
        "/approvals": {"manifest_sha256": sha, "decision": "approved", "scope_note": "x"},
        "/withdraw": {"reason": "x"},
        "/revoke": {"reason": "x"},
        "{case_id}": {"title": "renamed by another tenant"},
    }
    for suffix, body in bodies.items():
        if template.endswith(suffix):
            return {"json": body}
    return {}


@pytest.fixture
def owned(world: World) -> dict[str, str]:
    case_id = world.case_in_state("clinically_approved", "t1")
    world.enroll("t1", "table-09")  # exists only in t1 (table-01 exists in both tenants)
    world.publish(case_id, "t1")
    world.publish(case_id, "t1", device_id="table-09")
    case = world.get_case(case_id, "t1")
    sha = case["current_bundle"]["manifest_sha256"]
    ticket = world.client.post("/api/v1/tickets", headers=world.headers(ENG, "t1"), json={
        "device_id": "table-09", "case_id": case_id, "authorized_users": [{"user_id": "sur-1", "role": "surgeon"}]})
    assert ticket.status_code == 201, ticket.text
    command = world.client.post("/api/v1/devices/table-09/commands", json={"name": "ping"},
                                headers=world.headers(ADM, "t1"))
    assert command.status_code == 201, command.text
    session_id = world.upload_session("t1", "table-09", case_id, ticket.json()["ticket_id"])
    return {"case_id": case_id, "manifest_sha256": sha, "key_id": world.bundle_keys["t1"].key_id,
            "blob_file": "lv_endo_indices.bin", "row_version": str(case["row_version"]), "device_id": "table-09",
            "ticket_id": ticket.json()["ticket_id"], "cmd_id": command.json()["cmd_id"], "session_id": session_id}


def test_every_endpoint_with_a_resource_answers_404_to_another_tenant(world: World, owned: dict[str, str]) -> None:
    probed = 0
    for (method, template), rule in sorted(PERMISSIONS.items()):
        if rule.scope not in {"tenant", "device"} or not any(p in template for p in RESOURCE_PARAMS):
            continue
        if (method, template) in NOT_A_LOOKUP:
            continue
        path = template.format(**owned)
        is_device = rule.scope == "device"
        headers = world.device("t2") if is_device else world.headers(ALL_PEOPLE, "t2", sub="intruder-1")
        kwargs = _body(method, template, owned["manifest_sha256"], world, owned)
        headers = {**headers, "If-Match": "*", **kwargs.pop("headers", {})}
        if method == "DELETE":
            kwargs["params"] = {"reason": "other"}
        r = world.client.request(method, path, headers=headers, **kwargs)
        assert r.status_code == 404, (method, template, r.status_code, r.text)
        assert r.json()["code"] == "not_found"
        probed += 1
    assert probed >= 40
    # nothing changed in t1
    case = world.get_case(owned["case_id"], "t1")
    assert case["state"] == "published" and str(case["row_version"]) == owned["row_version"]
    key = world.client.get(f"/api/v1/signing-keys/{owned['key_id']}", headers=world.headers(ENG, "t1")).json()
    assert key["status"] == "active"
    r = world.client.get(f"/api/v1/device/bundles/{owned['manifest_sha256']}/manifest.json", headers=world.device("t1"))
    assert r.status_code == 200
    adm = world.headers(ADM, "t1")
    assert world.client.get("/api/v1/devices/table-09", headers=adm).json()["status"] == "active"
    assert world.client.get(f"/api/v1/tickets/{owned['ticket_id']}", headers=adm).json()["status"] == "valid"
    assert [a["case_id"] for a in world.client.get("/api/v1/devices/table-09/cases", headers=adm).json()] == [
        owned["case_id"]]
    assert world.client.get(f"/api/v1/sessions/{owned['session_id']}", headers=adm).status_code == 200


def test_lists_show_only_the_own_tenant(world: World, owned: dict[str, str]) -> None:
    headers = world.headers(ALL_PEOPLE, "t2")
    assert world.client.get("/api/v1/cases", headers=headers).json()["items"] == []
    keys = world.client.get("/api/v1/signing-keys", headers=headers).json()["items"]
    assert [k["key_id"] for k in keys] == [world.bundle_keys["t2"].key_id]
    events = world.client.get("/api/v1/audit/events", headers=headers).json()["items"]
    assert all(e["resource_id"] != owned["case_id"] for e in events)


def test_key_of_another_tenant_does_not_sign_for_this_one(world: World) -> None:
    case_id = world.case_in_state("deidentified", "t2")
    bundle = world.bundle_for(case_id, tenant="t2", key=world.bundle_keys["t1"])
    r = world.upload(case_id, bundle.tar(), tenant="t2")
    assert r.status_code == 422 and r.json()["code"] == "unknown_key"


def test_same_case_id_in_two_tenants_is_independent(world: World) -> None:
    case_id = world.create_case("t1")
    r = world.client.post("/api/v1/cases", json={"case_id": case_id, "title": "Same id elsewhere"},
                          headers=world.headers(ENG, "t2"))
    assert r.status_code == 201
    assert world.get_case(case_id, "t2")["title"] == "Same id elsewhere"
    assert world.get_case(case_id, "t1")["title"] != "Same id elsewhere"


def test_repository_layer_refuses_unscoped_access(world: World) -> None:
    from sqlalchemy import select

    from starkpel_cp.cases.models import Case
    from starkpel_cp.tenancy.scope import bind_tenant

    world.create_case("t1")
    with world.container.session_factory() as session:
        with pytest.raises(TenantScopeError):
            session.scalars(select(Case)).all()
        bind_tenant(session, "t2")
        # even a query that names the other tenant is filtered to the bound tenant
        assert session.scalars(select(Case).where(Case.tenant_id == "t1")).all() == []
        session.add(Case(tenant_id="t1", case_id="x", title="x", state="draft"))
        with pytest.raises(TenantScopeError):
            session.flush()
        session.rollback()


def test_key_registered_in_two_tenants(world: World) -> None:
    shared = BundleKey.generate()
    world.register_key("t1", shared)
    r = world.client.post("/api/v1/signing-keys", json=shared.pub_json(), headers=world.headers(ADM, "t2"))
    assert r.status_code == 201  # each tenant decides what it trusts
