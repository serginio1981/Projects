"""Session logs (UC-31 to UC-33): chain verification exactly per ``session-log.md`` section 7 (all
contract vectors), acceptance policy, device identity, anchor, index and plan summary."""

from __future__ import annotations

import copy
import json
import uuid
from typing import Any

import pytest

from conftest import ADM, ENG, IMG, SUR, World
from helpers import CONTRACTS, EXAMPLES, chain_lines, session_records
from starkpel_cp.sessions.chain import verify_bytes

VECTORS = CONTRACTS / "vectors"
EXPECTED = json.loads((VECTORS / "session-log-chain.expected.json").read_text(encoding="utf-8"))
VECTOR_SESSION = "5b0e0c1e-3f6a-4c58-9a51-7d7a1c2f9e10"


def _schema_check(world: World) -> Any:
    return lambda record: world.container.schemas.first_issue("session-log-record", record) is None


@pytest.mark.parametrize("case", EXPECTED["cases"], ids=[c["name"] for c in EXPECTED["cases"]])
def test_chain_verifier_matches_every_contract_case(world: World, case: dict[str, Any]) -> None:
    result = verify_bytes(bytes.fromhex(case["content_hex"]), schema_check=_schema_check(world))
    assert result.as_dict() == case["expected"]


@pytest.mark.parametrize(("name", "expected"), [
    ("session-log-chain.jsonl", EXPECTED["expected"]),
    ("session-log-chain.truncated.jsonl", EXPECTED["negative"]["truncated"]["expected"]),
    ("session-log-chain.tampered.jsonl", EXPECTED["negative"]["tampered"]["expected"]),
])
def test_chain_verifier_matches_the_vector_files(world: World, name: str, expected: dict[str, Any]) -> None:
    assert verify_bytes((VECTORS / name).read_bytes(), schema_check=_schema_check(world)).as_dict() == expected


def test_verifier_reads_in_chunks_and_bounds_long_lines() -> None:
    from starkpel_cp.sessions import chain

    line = b'{"seq":0,"t_ns":1,"kind":"session_start","data":{"x":"' + b"a" * (chain.MAX_LINE_BYTES + 10) + b'"}}\n'
    result = verify_bytes(line)
    assert (result.verdict, result.reason, result.line) == ("invalid", "line_too_long", 0)


@pytest.fixture
def vector_device(world: World) -> World:
    """The device of the contract vector (tenant demo-tenant, device table-0001)."""
    world.create_tenant("demo-tenant")
    world.enroll("demo-tenant", "table-0001")
    return world


def _get(world: World, session_id: str, tenant: str = "t1", role: str = SUR) -> Any:
    return world.client.get(f"/api/v1/sessions/{session_id}", headers=world.headers(role, tenant))


def test_vector_log_is_accepted_stored_unchanged_and_indexed(vector_device: World) -> None:
    world = vector_device
    content = (VECTORS / "session-log-chain.jsonl").read_bytes()
    headers = world.device_access("demo-tenant", "table-0001")
    r = world.put_log("demo-tenant", "table-0001", VECTOR_SESSION, content, headers)
    assert r.status_code == 201, r.text
    body = r.json()
    assert body["chain"] == EXPECTED["expected"]
    session = body["session"]
    assert session["status"] == "awaiting_anchor" and session["verdict"] == "complete" and session["interpreted"]
    assert session["case_id"] == "0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f"
    # the vector's ticket was not issued by this control plane: the session counts as development
    assert session["ticket_id"] == "7a1b5c1e-58b1-4a39-8c53-0e6f2f0a9d11" and session["development"]
    assert session["flags"] == ["ticket_unrecognised", "development_session"]
    assert session["records"] == 6 and session["end_reason"] == "shutdown"
    log = world.client.get(f"/api/v1/sessions/{VECTOR_SESSION}/log", headers=world.headers(SUR, "demo-tenant"))
    assert log.status_code == 200 and log.content == content
    # idempotent by session_id: same bytes -> the original result; other bytes -> 409
    again = world.put_log("demo-tenant", "table-0001", VECTOR_SESSION, content, headers)
    assert again.status_code == 200 and again.json()["session"]["log_sha256"] == session["log_sha256"]
    other = world.put_log("demo-tenant", "table-0001", VECTOR_SESSION, content + b"\n", headers)
    assert other.status_code == 409


def test_truncated_log_is_accepted_flagged(vector_device: World) -> None:
    content = (VECTORS / "session-log-chain.truncated.jsonl").read_bytes()
    r = vector_device.put_log("demo-tenant", "table-0001", VECTOR_SESSION, content)
    assert r.status_code == 201, r.text
    session = r.json()["session"]
    assert session["status"] == "verified_incomplete" and session["verdict"] == "incomplete"
    assert session["records"] == 5 and session["truncated_tail_bytes"] == 150


def test_broken_chain_is_rejected_audited_and_not_stored(vector_device: World) -> None:
    world = vector_device
    content = (VECTORS / "session-log-chain.tampered.jsonl").read_bytes()
    r = world.put_log("demo-tenant", "table-0001", VECTOR_SESSION, content)
    assert r.status_code == 422 and r.json()["code"] == "log_broken"
    assert r.json()["chain"]["first_broken_seq"] == 4
    assert _get(world, VECTOR_SESSION, "demo-tenant").status_code == 404
    assert world.container.storage.list_keys("tenants/demo-tenant/") == []
    events = world.client.get("/api/v1/audit/events", params={"action": "session.upload"},
                              headers=world.headers(ADM, "demo-tenant")).json()["items"]
    assert [(e["outcome"], e["code"]) for e in events] == [("rejected", "log_broken")]


@pytest.mark.parametrize("name", ["empty_file", "not_json_line", "seq_gap", "record_after_session_end"])
def test_invalid_logs_are_rejected(vector_device: World, name: str) -> None:
    case = next(c for c in EXPECTED["cases"] if c["name"] == name)
    r = vector_device.put_log("demo-tenant", "table-0001", str(uuid.uuid4()), bytes.fromhex(case["content_hex"]))
    assert r.status_code == 422 and r.json()["code"] == "log_invalid"
    assert r.json()["chain"]["reason"] == case["expected"]["reason"]


def test_log_of_another_tenants_device_is_rejected(world: World) -> None:
    case_id = world.case_in_state("clinically_approved")
    session_id = str(uuid.uuid4())
    t1_log = chain_lines(session_records(session_id, "t1", "table-01", world.case_ref(case_id), ticket_id=None))
    # the device table-01 of t2 uploads a log produced by table-01 of t1
    r = world.put_log("t2", "table-01", session_id, t1_log)
    assert r.status_code == 422 and r.json()["code"] == "log_device_mismatch"
    assert _get(world, session_id, "t2").status_code == 404
    # nor can another device of the same tenant upload it, nor a session id taken by another device
    world.enroll("t1", "table-02")
    assert world.put_log("t1", "table-02", session_id, t1_log).json()["code"] == "log_device_mismatch"
    assert world.put_log("t1", "table-01", session_id, t1_log).status_code == 201
    mine = chain_lines(session_records(session_id, "t1", "table-02", world.case_ref(case_id), ticket_id=None))
    assert world.put_log("t1", "table-02", session_id, mine).status_code == 409
    # the session is invisible from t2 and to roles outside the matrix
    assert _get(world, session_id, "t2").status_code == 404
    assert _get(world, session_id, "t1", role=IMG).status_code == 403


def _rich_extra() -> list[dict[str, Any]]:
    def example(name: str, **changes: Any) -> dict[str, Any]:
        record = json.loads((EXAMPLES / "session-log-record" / f"{name}.json").read_text(encoding="utf-8"))
        data = copy.deepcopy(record["data"])
        data.update(changes)
        return {"kind": record["kind"], "data": data}

    measurement = example("measurement-created")["data"]["measurement"]
    second = {**measurement, "id": 2, "label": "Mid septum", "value": 11.0}
    return [
        example("metric-plan-baseline", operator="sur-1"),
        {"kind": "command", "data": {"tick": 700, "origin": "ws", "command": {"name": "set_tool",
                                                                                "params": {"tool": "resect"}},
                                     "status": "applied", "reason": None}},
        example("command-from-pedal"),
        example("tool-arming-armed"),
        example("command-rejected"),
        {"kind": "command", "data": {"tick": 1990, "origin": "ws", "command": {"name": "undo", "params": {}},
                                     "status": "applied", "reason": None}},
        example("measurement-created"),
        {"kind": "measurement", "data": {"tick": 1600, "action": "created", "measurement": second}},
        {"kind": "measurement", "data": {"tick": 1700, "action": "updated",
                                         "measurement": {**measurement, "value": 14.5}}},
        {"kind": "measurement", "data": {"tick": 1800, "action": "deleted", "measurement": second}},
        example("annotation-created"),
        example("risk-event-perforation"),
        example("supervisor-transition"),
        {"kind": "supervisor", "data": {"tick": 2110, "from": "stopped", "to": "active", "reasons": []}},
        example("risk-ack", acknowledged_by="sur-1"),
        example("operator-change", **{"from": "sur-1", "to": "eng-1"}),
        {"kind": "state_hash", "data": {"tick": 3000, "sha256": "1" * 64, "particle_count": 40, "tet_count": 90,
                                        "removed_tet_count": 9, "topology_version": 2}},
        {"kind": "metric", "data": {"tick": 3000, "name": "sim.removed_volume", "value": 1200.0, "unit": "mm3",
                                    "attrs": {}}},
        example("metric-plan-final", operator="eng-1"),
    ]


def test_plan_summary_reflects_what_was_logged(world: World) -> None:
    case_id = world.case_in_state("clinically_approved")
    world.publish(case_id)
    ticket = world.client.post("/api/v1/tickets", headers=world.headers(ENG), json={
        "device_id": "table-01", "case_id": case_id, "authorized_users": [{"user_id": "sur-1", "role": "surgeon"}]})
    ticket_id = ticket.json()["ticket_id"]
    extra = _rich_extra()
    records = session_records(str(uuid.uuid4()), "t1", "table-01", world.case_ref(case_id), ticket_id=ticket_id,
                              extra=extra)
    for record in records:  # the generated log is schema valid, record by record
        issue = world.container.schemas.first_issue("session-log-record", {"seq": 0, "prev": "0" * 64, **record})
        assert issue is None, (record["kind"], issue)
    session_id = records[0]["data"]["session_id"]
    r = world.put_log("t1", "table-01", session_id, chain_lines(records))
    assert r.status_code == 201, r.text
    session = r.json()["session"]
    assert session["interpreted"] and session["schema_errors"] == [] and session["flags"] == []
    assert session["tools_used"] == ["navigate", "resect"]
    assert session["removed_tet_count"] == 9 and session["removed_volume_mm3"] == 1200.0
    assert session["measurement_count"] == 1 and session["warnings"] == {"stop_asserted": 1}
    assert session["users"] == ["eng-1", "sur-1"] and session["ticket_id"] == ticket_id
    summary = world.client.get(f"/api/v1/sessions/{session_id}/plan-summary", headers=world.headers(SUR)).json()
    summary = summary["summary"]
    assert summary["plan"]["baseline"]["plan"]["approach"] == "transaortic"
    assert summary["plan"]["final"]["operator"] == "eng-1"
    assert summary["operators"] == {"initial": "sur-1", "changes": [{"tick": 3600, "from": "sur-1", "to": "eng-1"}],
                                    "all": ["eng-1", "sur-1"]}
    assert summary["actions"] == {"applied": 3, "rejected": 1, "undo": 1}
    assert summary["destructive_tools_armed"] == ["resect"]
    assert [m["value"] for m in summary["final_measurements"]] == [14.5]
    assert [a["label"] for a in summary["final_annotations"]] == ["planned_entry"]
    assert summary["risk_events"][0]["acknowledged"] == {"tick": 2160, "by": "sur-1"}
    assert summary["removed"] == {"tet_count": 9, "volume_mm3": 1200.0}
    assert summary["development_session"] is False and summary["log_verdict"] == "complete"
    # the stored summary can be rebuilt from the stored file
    from starkpel_cp.sessions import service

    ctx = world.as_device("t1", "table-01")
    try:
        assert service.rebuild_summary(ctx, service.get_session(ctx.repo, session_id)) == summary
    finally:
        ctx.session.close()
    # queries by case, device and ticket
    for params in ({"case_id": case_id}, {"device_id": "table-01"}, {"ticket_id": ticket_id}):
        items = world.client.get("/api/v1/sessions", params=params, headers=world.headers(ENG)).json()["items"]
        assert [i["session_id"] for i in items] == [session_id]


def test_development_session_is_flagged_and_audited(world: World) -> None:
    case_id = world.case_in_state("clinically_approved")
    session_id = world.upload_session("t1", "table-01", case_id, ticket_id=None)
    session = _get(world, session_id).json()
    assert session["development"] and "development_session" in session["flags"]
    events = world.client.get("/api/v1/audit/events", params={"action": "session.development"},
                              headers=world.headers(ADM)).json()["items"]
    assert [e["resource_id"] for e in events] == [session_id]
    # a ticket the cloud did not issue for this device and case does not make it a rehearsal
    world.publish(case_id)
    other_case = world.case_in_state("clinically_approved")
    world.publish(other_case)
    ticket = world.client.post("/api/v1/tickets", headers=world.headers(ENG), json={
        "device_id": "table-01", "case_id": other_case,
        "authorized_users": [{"user_id": "sur-1", "role": "surgeon"}]}).json()["ticket_id"]
    # ... nor does a ticket of this case issued for another device of the tenant (review: a mutation
    # that dropped the device comparison went unnoticed)
    world.enroll("t1", "table-02")
    assert world.client.post("/api/v1/devices/table-02/cases", json={"case_id": case_id},
                             headers=world.headers(ENG)).status_code == 201
    foreign = world.client.post("/api/v1/tickets", headers=world.headers(ENG), json={
        "device_id": "table-02", "case_id": case_id,
        "authorized_users": [{"user_id": "sur-1", "role": "surgeon"}]}).json()["ticket_id"]
    for ticket_id in (str(uuid.uuid4()), ticket, foreign):
        flagged = _get(world, world.upload_session("t1", "table-01", case_id, ticket_id=ticket_id)).json()
        assert flagged["development"] and flagged["flags"][:2] == ["ticket_unrecognised", "development_session"]
    good = world.client.post("/api/v1/tickets", headers=world.headers(ENG), json={
        "device_id": "table-01", "case_id": case_id,
        "authorized_users": [{"user_id": "sur-1", "role": "surgeon"}]}).json()["ticket_id"]
    rehearsal = _get(world, world.upload_session("t1", "table-01", case_id, ticket_id=good)).json()
    assert not rehearsal["development"] and rehearsal["flags"] == []


def test_a_ticket_of_another_bundle_of_the_case_is_not_recognised(world: World) -> None:
    """Review 2: the ticket names one bundle (case, version, manifest); a log that declares another
    bundle of the same case with that ticket is not a rehearsal under it."""
    case_id = world.case_in_state("clinically_approved")
    world.publish(case_id)
    ticket_id = world.client.post("/api/v1/tickets", headers=world.headers(ENG), json={
        "device_id": "table-01", "case_id": case_id,
        "authorized_users": [{"user_id": "sur-1", "role": "surgeon"}]}).json()["ticket_id"]
    ref = world.case_ref(case_id)
    for declared in ({**ref, "manifest_sha256": "a" * 64}, {**ref, "case_version": ref["case_version"] + 1}):
        session_id = str(uuid.uuid4())
        r = world.put_log("t1", "table-01", session_id,
                          chain_lines(session_records(session_id, "t1", "table-01", declared, ticket_id=ticket_id)))
        assert r.status_code == 201, r.text
        session = r.json()["session"]
        assert session["development"] and session["flags"][:2] == ["ticket_unrecognised", "development_session"]
    same = _get(world, world.upload_session("t1", "table-01", case_id, ticket_id=ticket_id)).json()
    assert not same["development"] and same["flags"] == []


def test_every_read_of_session_data_is_audited(world: World) -> None:
    """Part A, section 4: reads of session data are audited, the listing included (review 2: the
    listing was not, and removing the audit of a single read went unnoticed)."""
    case_id = world.case_in_state("clinically_approved")
    session_id = world.upload_session("t1", "table-01", case_id, ticket_id=None)
    base = f"/api/v1/sessions/{session_id}"
    for path in ("/api/v1/sessions", base, base + "/plan-summary", base + "/log"):
        assert world.client.get(path, headers=world.headers(ENG)).status_code == 200, path
    events = world.client.get("/api/v1/audit/events", params={"actor_id": "eng-1", "resource_type": "session"},
                              headers=world.headers(ADM)).json()["items"]
    actions = [e["action"] for e in events]
    for expected in ("session.list", "session.read", "session.read_summary", "session.download"):
        assert actions.count(expected) == 1, (expected, actions)
    # a refused read (another tenant's session) is not a read of session data
    assert _get(world, session_id, "t2", role=ENG).status_code == 404


def test_schema_errors_are_stored_but_not_interpreted(world: World) -> None:
    case_id = world.case_in_state("clinically_approved")
    extra = [{"kind": "future_kind", "data": {"x": 1}}]
    session_id = world.upload_session("t1", "table-01", case_id, ticket_id=None, extra=extra)
    session = _get(world, session_id).json()
    assert session["verdict"] == "complete" and session["schema_errors"] == [1] and not session["interpreted"]
    assert session["case_id"] is None
    r = world.client.get(f"/api/v1/sessions/{session_id}/plan-summary", headers=world.headers(SUR))
    assert r.status_code == 409 and r.json()["code"] == "not_interpreted"


# Records a device could write that do not validate. Before the review the plan summary builder
# interpreted them and the upload ended in a 500 (KeyError, ValueError, TypeError, AttributeError):
# the log was never stored and the device would retry forever.
MALFORMED_RECORDS = [
    {"kind": "metric", "data": {"tick": 1, "name": "sim.removed_volume", "unit": "mm3"}},
    {"kind": "metric", "data": {"tick": 1, "name": "sim.removed_volume", "unit": "mm3", "value": "x"}},
    {"kind": "supervisor", "data": {"tick": 1, "from": "ready", "to": "active", "reasons": 5}},
    {"kind": "command", "data": {"tick": 1, "status": "applied", "command": "x"}},
    {"kind": "command", "data": {"tick": 1, "status": "applied", "command": {"name": "set_tool", "params": [1]}}},
    {"kind": "risk_ack", "data": {"tick": 1, "risk_id": [1], "acknowledged_by": "x"}},
    {"kind": "tool_arming", "data": {"tick": 1, "tool": {"a": 1}, "armed": True}},
    {"kind": "operator_change", "data": {"tick": 1, "from": "a", "to": {"b": 1}}},
]


@pytest.mark.parametrize("extra", MALFORMED_RECORDS, ids=[f"{r['kind']}-{i}" for i, r in enumerate(MALFORMED_RECORDS)])
def test_malformed_records_are_stored_flagged_and_not_interpreted(world: World, extra: dict[str, Any]) -> None:
    case_id = world.case_in_state("clinically_approved")
    session_id = world.upload_session("t1", "table-01", case_id, ticket_id=None, extra=[extra])
    session = _get(world, session_id).json()
    assert session["verdict"] == "complete" and session["schema_errors"] == [1] and not session["interpreted"]
    assert "schema_errors" in session["flags"] and session["removed_volume_mm3"] is None


@pytest.mark.parametrize("ticket_id", [{"a": 1}, [1], 7, True])
def test_a_header_with_a_non_string_ticket_id_is_flagged_not_a_crash(world: World, ticket_id: Any) -> None:
    case_id = world.case_in_state("clinically_approved")
    session_id = str(uuid.uuid4())
    records = session_records(session_id, "t1", "table-01", world.case_ref(case_id), ticket_id=None)
    records[0]["data"]["ticket_id"] = ticket_id
    r = world.put_log("t1", "table-01", session_id, chain_lines(records))
    assert r.status_code == 201, r.text
    session = _get(world, session_id).json()
    assert session["schema_errors"] == [0] and not session["interpreted"]
    assert {"ticket_unrecognised", "development_session"} <= set(session["flags"])


@pytest.mark.parametrize(("index", "field"), [(0, "started_at"), (-1, "ended_at")])
def test_a_date_that_does_not_exist_is_a_schema_error(world: World, index: int, field: str) -> None:
    """``common.schema.json`` ``rfc3339_utc``: the pattern admits 30 February; the receiver rejects it."""
    case_id = world.case_in_state("clinically_approved")
    session_id = str(uuid.uuid4())
    records = session_records(session_id, "t1", "table-01", world.case_ref(case_id), ticket_id=None)
    records[index]["data"][field] = "2026-02-30T10:00:00Z"
    assert world.container.schemas.validator("common:rfc3339_utc").is_valid("2026-02-30T10:00:00Z")  # the pattern
    r = world.put_log("t1", "table-01", session_id, chain_lines(records))
    assert r.status_code == 201, r.text
    session = _get(world, session_id).json()
    position = index % len(records)
    assert session["schema_errors"] == [position] and not session["interpreted"]
    assert session["started_at"] is None and session["ended_at"] is None


def _anchor(world: World, session_id: str, record_count: int, last: str) -> None:
    from starkpel_cp.telemetry import service as telemetry

    ctx = world.as_device("t1", "table-01")
    telemetry.ingest_event(ctx, "table-01", {
        "event": "session_ended", "event_id": str(uuid.uuid4()), "occurred_at": "2026-01-15T14:40:00Z",
        "session_id": session_id, "reason": "completed", "duration_s": 600.0, "record_count": record_count,
        "last_record_sha256": last})
    ctx.session.commit()
    ctx.session.close()


def test_anchor_before_or_after_the_file(world: World) -> None:
    case_id = world.case_in_state("clinically_approved")
    ref = world.case_ref(case_id)
    # anchor after the file: matching -> verified
    first = world.upload_session("t1", "table-01", case_id, ticket_id=None)
    row = _get(world, first).json()
    _anchor(world, first, row["records"], row["last_record_sha256"])
    assert _get(world, first).json()["status"] == "verified"
    # anchor before the file: announced, then verified on upload
    second = str(uuid.uuid4())
    content = chain_lines(session_records(second, "t1", "table-01", ref, ticket_id=None))
    lines = content.split(b"\n")
    import hashlib

    _anchor(world, second, len(lines) - 1, hashlib.sha256(lines[-2]).hexdigest())
    assert _get(world, second).json()["status"] == "announced"
    assert world.put_log("t1", "table-01", second, content).json()["session"]["status"] == "verified"
    # a complete chain that does not match its anchor is discrepant, not verified
    third = str(uuid.uuid4())
    _anchor(world, third, 3, "f" * 64)
    content = chain_lines(session_records(third, "t1", "table-01", ref, ticket_id=None))
    session = world.put_log("t1", "table-01", third, content).json()["session"]
    assert session["status"] == "discrepant" and session["anchor_status"] == "mismatch"


def test_summary_reads_the_removed_volume_metric_the_edge_runtime_writes() -> None:
    """The edge runtime (``starkpel-runtime``) logs the removed volume as the metric
    ``rehearsal.removed_volume``; the summary must read it as well as the name first proposed here
    (integration defect found by the end-to-end demonstration)."""
    from starkpel_cp.sessions.summary import PlanSummaryBuilder

    for name, expected in (("rehearsal.removed_volume", 321.5), ("sim.removed_volume", 321.5),
                           ("rehearsal.residual_thickness", None)):
        builder = PlanSummaryBuilder()
        builder.add(0, {"t_ns": 1, "kind": "metric",
                        "data": {"tick": 5, "name": name, "value": 321.5, "unit": "mm3", "attrs": {}}})
        assert builder.removed_volume_mm3 == expected, name
    # a sample in another unit is not a volume
    builder = PlanSummaryBuilder()
    builder.add(0, {"t_ns": 1, "kind": "metric",
                    "data": {"tick": 5, "name": "rehearsal.removed_volume", "value": 3.0, "unit": "mm", "attrs": {}}})
    assert builder.removed_volume_mm3 is None
