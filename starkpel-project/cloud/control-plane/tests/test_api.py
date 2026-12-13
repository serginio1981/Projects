"""Uniform HTTP behaviour: problem+json errors, idempotency keys, cursor pagination, optimistic
locking, strict JSON bodies, health probes and request ids."""

from __future__ import annotations

from conftest import ADM, ENG, IMG, World


def test_problem_json_shape(world: World) -> None:
    r = world.client.get("/api/v1/cases/does-not-exist", headers=world.headers(ENG))
    assert r.status_code == 404
    assert r.headers["content-type"].startswith("application/problem+json")
    body = r.json()
    assert body["type"] == "urn:starkpel:problem:not_found" and body["status"] == 404 and body["code"] == "not_found"
    assert body["request_id"] == r.headers["x-request-id"]
    r = world.client.get("/api/v1/nothing-here", headers=world.headers(ENG))
    assert r.status_code == 404 and r.json()["code"] == "route_not_found"
    r = world.client.put("/api/v1/cases", headers=world.headers(ENG))
    assert r.status_code == 405 and r.json()["code"] == "method_not_allowed"


def test_request_id_is_kept_or_replaced(world: World) -> None:
    r = world.client.get("/healthz", headers={"X-Request-ID": "trace-12345678"})
    assert r.headers["x-request-id"] == "trace-12345678"
    r = world.client.get("/healthz", headers={"X-Request-ID": "bad id with spaces"})
    assert r.headers["x-request-id"] != "bad id with spaces"


def test_health_and_readiness(world: World) -> None:
    assert world.client.get("/healthz").json() == {"status": "ok"}
    assert world.client.get("/readyz").json() == {"status": "ready"}


def test_readiness_fails_when_storage_is_gone(world: World) -> None:
    root = world.container.settings.storage_local_root
    root.rename(root.with_name("moved"))
    r = world.client.get("/readyz")
    assert r.status_code == 503 and r.json()["code"] == "not_ready"


def test_strict_json_bodies(world: World) -> None:
    h = world.headers(ENG, **{"Content-Type": "application/json"})
    r = world.client.post("/api/v1/cases", content=b'{"title": "a", "title": "b"}', headers=h)
    assert r.status_code == 400 and r.json()["code"] == "malformed_json"
    r = world.client.post("/api/v1/cases", content=b'{"title": NaN}', headers=h)
    assert r.status_code == 400
    r = world.client.post("/api/v1/cases", content=b'\xef\xbb\xbf{"title": "a"}', headers=h)
    assert r.status_code == 400
    r = world.client.post("/api/v1/cases", content=b'{"title": "a", "extra": 1}', headers=h)
    assert r.status_code == 422 and r.json()["code"] == "validation_error"
    assert "a" not in str(r.json()["errors"][0].get("input", ""))
    r = world.client.post("/api/v1/cases", content=b"title=a",
                          headers=world.headers(ENG, **{"Content-Type": "application/x-www-form-urlencoded"}))
    assert r.status_code == 415
    big = b'{"title": "' + b"x" * 300_000 + b'"}'
    r = world.client.post("/api/v1/cases", content=big, headers=h)
    assert r.status_code == 413


def test_idempotent_creation(world: World) -> None:
    h = world.headers(ENG, **{"Idempotency-Key": "create-case-0001"})
    first = world.client.post("/api/v1/cases", json={"title": "Phantom"}, headers=h)
    again = world.client.post("/api/v1/cases", json={"title": "Phantom"}, headers=h)
    assert first.status_code == again.status_code == 201
    assert first.json() == again.json() and again.headers["idempotent-replayed"] == "true"
    assert again.headers["etag"] == first.headers["etag"] and again.headers["location"] == first.headers["location"]
    assert len(world.client.get("/api/v1/cases", headers=world.headers(ENG)).json()["items"]) == 1
    other = world.client.post("/api/v1/cases", json={"title": "Another"}, headers=h)
    assert other.status_code == 422 and other.json()["code"] == "idempotency_key_reused"
    # the key belongs to its caller: another person may use the same key
    mine = world.client.post("/api/v1/cases", json={"title": "Phantom"},
                             headers=world.headers(IMG, **{"Idempotency-Key": "create-case-0001"}))
    assert mine.status_code == 201 and mine.json()["case_id"] != first.json()["case_id"]
    bad = world.client.post("/api/v1/cases", json={"title": "x"},
                            headers=world.headers(ENG, **{"Idempotency-Key": "no spaces allowed"}))
    assert bad.status_code == 400


def test_idempotent_bundle_upload(world: World) -> None:
    case_id = world.case_in_state("deidentified")
    data = world.bundle_for(case_id).tar()
    etag = world.etag(case_id)
    headers = world.headers(ENG, **{"Content-Type": "application/x-tar", "If-Match": etag,
                                    "Idempotency-Key": "upload-1"})
    first = world.client.post(f"/api/v1/cases/{case_id}/bundles", content=data, headers=headers)
    again = world.client.post(f"/api/v1/cases/{case_id}/bundles", content=data, headers=headers)
    assert first.status_code == again.status_code == 201 and again.headers["idempotent-replayed"] == "true"


def test_cursor_pagination(world: World) -> None:
    ids = [world.create_case(title=f"Phantom {i}") for i in range(5)]
    seen: list[str] = []
    cursor = None
    pages = 0
    while True:
        params = {"limit": 2} | ({"cursor": cursor} if cursor else {})
        body = world.client.get("/api/v1/cases", params=params, headers=world.headers(ENG)).json()
        seen += [c["case_id"] for c in body["items"]]
        pages += 1
        cursor = body["next_cursor"]
        if cursor is None:
            break
    assert seen == ids and pages == 3
    h = world.headers(ENG)
    assert world.client.get("/api/v1/cases", params={"cursor": "garbage!"}, headers=h).json()["code"] == \
        "invalid_cursor"
    other_kind = world.client.get("/api/v1/signing-keys", params={"limit": 1}, headers=h).json()["next_cursor"]
    world.register_key("t1")
    other_kind = world.client.get("/api/v1/signing-keys", params={"limit": 1}, headers=h).json()["next_cursor"]
    assert world.client.get("/api/v1/cases", params={"cursor": other_kind}, headers=h).status_code == 400
    assert world.client.get("/api/v1/cases", params={"limit": 0}, headers=h).status_code == 422
    assert world.client.get("/api/v1/cases", params={"limit": 201}, headers=h).status_code == 422
    drafts = world.client.get("/api/v1/cases", params={"state": "draft"}, headers=h).json()["items"]
    assert len(drafts) == 5
    assert world.client.get("/api/v1/cases", params={"state": "modeled"}, headers=h).json()["items"] == []


def test_optimistic_locking(world: World) -> None:
    case_id = world.create_case()
    url = f"/api/v1/cases/{case_id}"
    r = world.client.patch(url, json={"title": "B"}, headers=world.headers(ENG))
    assert r.status_code == 428 and r.json()["code"] == "precondition_required"
    etag = world.etag(case_id)
    assert world.client.patch(url, json={"title": "B"}, headers=world.headers(ENG, **{"If-Match": etag})).status_code \
        == 200
    r = world.client.patch(url, json={"title": "C"}, headers=world.headers(IMG, **{"If-Match": etag}))
    assert r.status_code == 412 and r.json()["code"] == "precondition_failed"
    assert world.get_case(case_id)["title"] == "B"


def test_concurrent_modification_is_a_conflict(world: World) -> None:
    """Two writers that read the same version: the second commit fails on the row version."""
    from starkpel_cp.cases import service
    from starkpel_cp.cases.schemas import CaseUpdate
    from starkpel_cp.context import TenantContext
    from starkpel_cp.security.principal import Principal
    from starkpel_cp.tenancy.scope import bind_tenant

    case_id = world.create_case()
    principal = Principal("user", "eng-1", "t1", frozenset({ENG}), "test")
    sessions = [world.container.session_factory() for _ in range(2)]
    contexts = []
    for session in sessions:
        bind_tenant(session, "t1")
        contexts.append(TenantContext(session, "t1", principal, world.container))
    cases = [service.get_case(ctx.repo, case_id) for ctx in contexts]
    service.update_case(contexts[0], cases[0], CaseUpdate(title="first"))
    sessions[0].commit()
    import pytest
    from sqlalchemy.orm.exc import StaleDataError

    with pytest.raises(StaleDataError):
        service.update_case(contexts[1], cases[1], CaseUpdate(title="second"))
    for session in sessions:
        session.close()
    assert world.get_case(case_id)["title"] == "first"


def test_own_tenant_and_policy(world: World) -> None:
    r = world.client.get("/api/v1/tenant", headers=world.headers(ENG))
    assert r.status_code == 200 and r.json()["tenant_id"] == "t1"
    etag = r.headers["etag"]
    h = world.headers(ADM, **{"If-Match": etag})
    bad = world.client.patch("/api/v1/tenant/policy", json={"ticket_validity_default_s": 900_000}, headers=h)
    assert bad.status_code == 422
    ok = world.client.patch("/api/v1/tenant/policy", json={"ticket_validity_default_s": 3600}, headers=h)
    assert ok.status_code == 200 and ok.json()["ticket_validity_default_s"] == 3600


def test_tenant_registry(world: World) -> None:
    r = world.client.post("/api/v1/tenants", json={"tenant_id": "t1", "display_name": "Again"},
                          headers=world.platform())
    assert r.status_code == 409
    r = world.client.post("/api/v1/tenants", json={"tenant_id": "bad/id", "display_name": "x"},
                          headers=world.platform())
    assert r.status_code == 422
    assert world.client.get("/api/v1/tenants/unknown", headers=world.platform()).status_code == 404
    # the creation of a tenant is the first event of its own chain
    events = world.client.get("/api/v1/audit/events", headers=world.headers(ADM, "t2")).json()["items"]
    assert events[0]["action"] == "tenant.create" and events[0]["actor_id"] == "pa-1"
