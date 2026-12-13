"""Deletion of a case with its bundles (UC-35): logical at once, physical in the store."""

from __future__ import annotations

from typing import Any

from sqlalchemy import text

from conftest import ADM, World
from starkpel_cp.retention import service as retention
from starkpel_cp.storage.base import StorageError


def _delete(world: World, case_id: str) -> Any:
    headers = world.headers(ADM, **{"If-Match": world.etag(case_id)})
    return world.client.delete(f"/api/v1/cases/{case_id}", params={"reason": "created_in_error"}, headers=headers)


def test_delete_case_removes_objects_and_rows(world: World) -> None:
    case_id = world.case_in_state("withdrawn")
    world.upload(case_id, world.bundle_for(case_id, 2).tar())
    assert world.container.storage.list_keys("tenants/t1/")
    r = _delete(world, case_id)
    assert r.status_code == 200, r.text
    body = r.json()
    assert body["physical_status"] == "done" and len(body["manifest_sha256s"]) == 2
    assert world.container.storage.list_keys("tenants/t1/") == []
    assert world.client.get(f"/api/v1/cases/{case_id}", headers=world.headers(ADM)).status_code == 404
    for sha in body["manifest_sha256s"]:
        assert world.client.get(f"/api/v1/bundles/{sha}", headers=world.headers(ADM)).status_code == 404
    with world.container.engine.connect() as connection:
        for table in ("cases", "bundles", "bundle_blobs", "case_transitions", "qc_reviews", "clinical_approvals"):
            count = connection.execute(text(f"SELECT count(*) FROM {table} WHERE tenant_id = 't1'")).scalar_one()  # noqa: S608
            assert count == 0, table
        titles = connection.execute(text("SELECT content FROM audit_events")).scalars().all()
    assert not any("Synthetic phantom" in t for t in titles)
    deletions = world.client.get("/api/v1/deletions", headers=world.headers(ADM)).json()["items"]
    assert deletions[0]["resource_id"] == case_id and deletions[0]["reason"] == "created_in_error"
    events = world.client.get("/api/v1/audit/events", params={"resource_id": case_id, "limit": 200},
                              headers=world.headers(ADM)).json()["items"]
    assert {"case.delete", "case.purge"} <= {e["action"] for e in events}
    r = world.client.post("/api/v1/cases", json={"case_id": case_id, "title": "reuse"},
                          headers=world.headers("case_engineer"))
    assert r.status_code == 409 and r.json()["code"] == "case_id_exists"


def test_published_case_must_be_withdrawn_first(world: World) -> None:
    case_id = world.case_in_state("published")
    r = _delete(world, case_id)
    assert r.status_code == 409 and r.json()["current_state"] == "published"


def test_storage_failure_leaves_a_pending_deletion(world: World, monkeypatch: Any) -> None:
    case_id = world.case_in_state("modeled")
    store = world.container.storage
    original = store.delete_prefix

    def broken(prefix: str) -> int:
        raise StorageError("store unavailable")

    monkeypatch.setattr(store, "delete_prefix", broken)
    r = _delete(world, case_id)
    assert r.status_code == 200 and r.json()["physical_status"] == "pending"
    assert world.client.get(f"/api/v1/cases/{case_id}", headers=world.headers(ADM)).status_code == 404
    assert store.list_keys("tenants/t1/")  # objects still there
    monkeypatch.setattr(store, "delete_prefix", original)
    done = retention.retry_pending(world.container.session_factory, "t1", store, world.container.clock.now())
    assert done == 1 and store.list_keys("tenants/t1/") == []
    deletions = world.client.get("/api/v1/deletions", headers=world.headers(ADM)).json()["items"]
    assert deletions[0]["physical_status"] == "done" and deletions[0]["attempts"] == 2
