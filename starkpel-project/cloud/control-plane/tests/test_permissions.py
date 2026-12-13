"""The permission matrix: every route has exactly one rule, and every role is checked against
every endpoint (allowed roles get past authorization, the others get 403 without effect)."""

from __future__ import annotations

from typing import Any

import pytest
from fastapi.routing import APIRoute, iter_route_contexts

from conftest import ADM, ENG, IMG, SUR, World
from starkpel_cp.security.permissions import PERMISSIONS, Rule

ACTORS = ["surgeon", "imaging_specialist", "case_engineer", "tenant_admin", "platform_admin",
          "platform_admin_in_tenant", "device"]


def _routes(world: World) -> set[tuple[str, str]]:
    found: set[tuple[str, str]] = set()
    # FastAPI keeps included routers nested; ``iter_route_contexts`` yields every effective route.
    for context in iter_route_contexts(world.app.routes):
        for method in context.methods or ():
            found.add((method, context.path))
    return found


def test_every_route_has_exactly_one_rule_and_no_rule_is_stale(world: World) -> None:
    routes = _routes(world)
    assert routes, "no routes registered"
    assert routes - set(PERMISSIONS) == set(), "routes without a permission rule"
    assert set(PERMISSIONS) - routes == set(), "rules for routes that do not exist"
    # the only non-API routes are none at all (no docs, no schema endpoint)
    assert all(isinstance(c.original_route, APIRoute) for c in iter_route_contexts(world.app.routes))


def test_every_tenant_rule_names_an_audit_action() -> None:
    for key, rule in PERMISSIONS.items():
        if rule.scope in {"tenant", "device"}:
            assert rule.action and rule.resource, key
        if rule.scope != "public":
            assert rule.roles, key


def _headers(world: World, actor: str) -> dict[str, str]:
    if actor == "platform_admin":
        return world.platform()
    if actor == "platform_admin_in_tenant":
        return world.headers(["platform_admin"], "t1", sub="pa-1")
    if actor == "device":
        return world.device("t1")
    return world.headers(actor, "t1")


def _allowed(rule: Rule, actor: str) -> bool:
    if rule.scope == "public":
        return True
    if rule.scope == "platform":
        return actor in {"platform_admin", "platform_admin_in_tenant"}  # the role decides, not the claim
    if rule.scope == "device":
        return actor == "device"
    return actor in rule.roles


@pytest.fixture
def resources(world: World) -> dict[str, str]:
    case_id = world.case_in_state("modeled")
    sha = world.get_case(case_id)["current_bundle"]["manifest_sha256"]
    blob = world.client.get(f"/api/v1/bundles/{sha}", headers=world.headers(ENG)).json()["blobs"][0]["file"]
    # part B resources: unknown ids are enough to reach (or be refused before) the endpoint
    return {"case_id": case_id, "manifest_sha256": sha, "blob_file": blob, "tenant_id": "t1",
            "key_id": world.bundle_keys["t1"].key_id, "device_id": "table-01",
            "cmd_id": "00000000-0000-4000-8000-000000000001", "ticket_id": "00000000-0000-4000-8000-000000000002",
            "session_id": "00000000-0000-4000-8000-000000000003"}


def _call(world: World, method: str, path: str, headers: dict[str, str]) -> Any:
    if method in {"POST", "PATCH"}:
        if path.endswith("/bundles"):
            return world.client.request(method, path, content=b"",
                                        headers={**headers, "Content-Type": "application/x-tar"})
        return world.client.request(method, path, json={}, headers=headers)
    return world.client.request(method, path, headers=headers)


def test_role_by_endpoint_matrix(world: World, resources: dict[str, str]) -> None:
    before = world.get_case(resources["case_id"])
    checked = 0
    for (method, template), rule in sorted(PERMISSIONS.items()):
        path = template.format(**resources)
        for actor in ACTORS:
            r = _call(world, method, path, _headers(world, actor))
            if _allowed(rule, actor):
                assert r.status_code not in {401, 403}, (method, template, actor, r.status_code, r.text)
            else:
                assert r.status_code == 403, (method, template, actor, r.status_code, r.text)
                assert r.json()["code"] == "forbidden"
            checked += 1
    assert checked == len(PERMISSIONS) * len(ACTORS)
    after = world.get_case(resources["case_id"])
    assert after["row_version"] == before["row_version"] and after["state"] == before["state"]


def test_role_denials_are_audited(world: World) -> None:
    r = world.client.post("/api/v1/cases", json={"title": "x"}, headers=world.headers(SUR))
    assert r.status_code == 403
    events = world.client.get("/api/v1/audit/events", params={"action": "case.create"},
                              headers=world.headers(ADM)).json()["items"]
    denied = [e for e in events if e["outcome"] == "denied"]
    assert denied and denied[-1]["actor_id"] == "sur-1" and denied[-1]["code"] == "forbidden"


def test_platform_admin_cannot_read_clinical_data(world: World) -> None:
    case_id = world.create_case()
    for path in (f"/api/v1/cases/{case_id}", "/api/v1/cases", "/api/v1/audit/events"):
        assert world.client.get(path, headers=world.platform()).status_code == 403
        assert world.client.get(path, headers=world.headers(["platform_admin"], "t1")).status_code == 403
    # but manages tenants
    assert world.client.get("/api/v1/tenants", headers=world.platform()).status_code == 200


def test_four_eyes_compares_people_not_roles(world: World) -> None:
    case_id = world.case_in_state("modeled")
    # the uploader (eng-1) holding both preparer roles still may not pass its own bundle
    r = world.qc(case_id, role=[IMG, ENG], sub="eng-1")  # type: ignore[arg-type]
    assert r.status_code == 403 and r.json()["code"] == "four_eyes_required"
    assert world.qc(case_id, role=ENG, sub="eng-2").status_code == 201
