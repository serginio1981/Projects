"""Audit log: one hash chain per tenant that verifies, and any alteration is detected."""

from __future__ import annotations

from sqlalchemy import text

from conftest import ADM, ENG, World
from starkpel_cp.audit import service as audit
from starkpel_cp.tenancy.scope import bind_tenant


def _verify(world: World, tenant: str = "t1") -> audit.ChainVerdict:
    with world.container.session_factory() as session:
        bind_tenant(session, tenant)
        return audit.verify_chain(session, tenant)


def test_chain_verifies_and_records_who_what_when(world: World) -> None:
    case_id = world.case_in_state("qc_passed")
    world.client.get(f"/api/v1/cases/{case_id}", headers=world.headers(ADM))
    verdict = _verify(world)
    assert verdict.intact and verdict.events_checked >= 10
    r = world.client.get("/api/v1/audit/verify", headers=world.headers(ADM))
    assert r.status_code == 200 and r.json()["intact"] is True
    events = world.client.get("/api/v1/audit/events", params={"resource_id": case_id, "limit": 200},
                              headers=world.headers(ADM)).json()["items"]
    actions = [e["action"] for e in events]
    for expected in ("case.create", "case.register_source", "bundle.upload", "case.qc_pass", "case.read"):
        assert expected in actions
    first = events[0]
    assert first["actor_id"] == "eng-1" and first["actor_roles"] == [ENG] and first["outcome"] == "success"
    assert all(e["prev_hash"] != e["record_hash"] for e in events)
    # the case title never reaches the log
    with world.container.session_factory() as session:
        bind_tenant(session, "t1")
        assert "Synthetic phantom" not in "".join(session.scalars(text("SELECT content FROM audit_events")).all())


def test_tampering_is_detected(world: World) -> None:
    world.case_in_state("modeled")
    assert _verify(world).intact
    with world.container.engine.begin() as connection:  # an attacker with direct database access
        connection.execute(text("UPDATE audit_events SET actor_id = 'someone-else' WHERE tenant_id = 't1' AND seq = 3"))
    verdict = _verify(world)
    assert not verdict.intact and verdict.first_bad_seq == 3 and verdict.reason == "content_mismatch"
    r = world.client.get("/api/v1/audit/verify", headers=world.headers(ADM)).json()
    assert r["intact"] is False and r["first_bad_seq"] == 3


def test_rewritten_hash_and_deleted_event_are_detected(world: World) -> None:
    world.case_in_state("modeled")
    with world.container.engine.begin() as connection:
        connection.execute(text("UPDATE audit_events SET record_hash = :h WHERE tenant_id = 't1' AND seq = 2"),
                           {"h": "0" * 64})
    assert _verify(world).reason in {"record_hash_mismatch", "prev_hash_mismatch"}


def test_deleted_event_is_detected(world: World) -> None:
    world.case_in_state("modeled")
    with world.container.engine.begin() as connection:
        connection.execute(text("DELETE FROM audit_events WHERE tenant_id = 't1' AND seq = 4"))
    verdict = _verify(world)
    assert not verdict.intact and verdict.reason == "missing_event" and verdict.first_bad_seq == 4


def test_truncated_tail_is_detected(world: World) -> None:
    world.case_in_state("modeled")
    with world.container.engine.begin() as connection:
        last = connection.execute(text("SELECT max(seq) FROM audit_events WHERE tenant_id = 't1'")).scalar_one()
        connection.execute(text("DELETE FROM audit_events WHERE tenant_id = 't1' AND seq = :s"), {"s": last})
    assert _verify(world).reason == "head_mismatch"


def test_chains_are_per_tenant(world: World) -> None:
    world.case_in_state("modeled", "t2")
    assert _verify(world, "t1").intact and _verify(world, "t2").intact
    t1 = world.client.get("/api/v1/audit/events", headers=world.headers(ADM, "t1")).json()["items"]
    assert [e["seq"] for e in t1] == list(range(1, len(t1) + 1))


def test_audit_endpoints_are_for_tenant_admins(world: World) -> None:
    for role in (ENG, "surgeon", "imaging_specialist"):
        assert world.client.get("/api/v1/audit/events", headers=world.headers(role)).status_code == 403
