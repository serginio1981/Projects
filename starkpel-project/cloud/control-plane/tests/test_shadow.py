"""Device shadow and publication of a case to a device (UC-07, UC-24): only an approved case, only
its approved bundle, only within the tenant; desired settings; commands; the outbox rows."""

from __future__ import annotations

from typing import Any

import pytest
from sqlalchemy import select

from conftest import ADM, ENG, SUR, World
from starkpel_cp.outbox.models import OutboxMessage


def _shadow(world: World, device_id: str = "table-01", tenant: str = "t1") -> dict[str, Any]:
    r = world.client.get(f"/api/v1/devices/{device_id}/shadow", headers=world.headers(ADM, tenant))
    assert r.status_code == 200, r.text
    return dict(r.json())


def _assign(world: World, case_id: str, device_id: str = "table-01", tenant: str = "t1", role: str = ENG) -> Any:
    return world.client.post(f"/api/v1/devices/{device_id}/cases", json={"case_id": case_id},
                             headers=world.headers(role, tenant))


def _outbox(world: World, tenant: str = "t1", device_id: str = "table-01") -> list[OutboxMessage]:
    with world.container.session_factory() as session:
        return list(session.scalars(select(OutboxMessage).where(
            OutboxMessage.tenant_id == tenant, OutboxMessage.device_id == device_id).order_by(OutboxMessage.id)))


@pytest.mark.parametrize("state", ["draft", "deidentified", "modeled", "qc_passed", "withdrawn", "archived"])
def test_a_case_that_is_not_approved_cannot_be_published(world: World, state: str) -> None:
    case_id = world.case_in_state(state)
    before = _shadow(world)["desired_version"]
    r = _assign(world, case_id)
    assert r.status_code == 409 and r.json()["code"] == "invalid_transition", r.text
    assert world.get_case(case_id)["state"] == state
    assert _shadow(world)["desired_version"] == before


def test_publishing_an_approved_case_adds_its_approved_bundle_to_desired(world: World) -> None:
    case_id = world.case_in_state("clinically_approved")
    sha = world.get_case(case_id)["current_bundle"]["manifest_sha256"]
    before = _shadow(world)
    r = _assign(world, case_id)
    assert r.status_code == 201, r.text
    assert world.get_case(case_id)["state"] == "published"
    after = _shadow(world)
    assert after["desired_version"] == before["desired_version"] + 1
    assert after["desired"]["cases"] == [{"case_id": case_id, "case_version": 1, "manifest_sha256": sha}]
    # idempotent: assigning again changes nothing
    assert _assign(world, case_id).status_code == 200
    assert _shadow(world)["desired_version"] == after["desired_version"]
    # the same published case goes to a second device without a new transition
    world.enroll("t1", "table-02")
    assert _assign(world, case_id, "table-02", role=ADM).status_code == 201
    # the outbox holds the full desired document, retained, newest version last
    rows = [r for r in _outbox(world) if r.kind == "desired"]
    assert rows[-1].retain and rows[-1].desired_version == after["desired_version"]
    assert rows[-1].topic == "starkpel/v1/t1/devices/table-01/state/desired"
    world.container.schemas.validator("shadow-desired").validate(after["desired"])


def test_a_case_of_another_tenant_cannot_be_published(world: World) -> None:
    case_id = world.case_in_state("clinically_approved", "t1")
    r = _assign(world, case_id, tenant="t2")
    assert r.status_code == 404 and r.json()["code"] == "not_found"
    assert world.get_case(case_id, "t1")["state"] == "clinically_approved"
    assert _shadow(world, tenant="t2")["desired"]["cases"] == []


def test_only_case_engineers_and_tenant_admins_publish(world: World) -> None:
    case_id = world.case_in_state("clinically_approved")
    assert _assign(world, case_id, role=SUR).status_code == 403
    assert world.get_case(case_id)["state"] == "clinically_approved"


def test_unassign_and_withdraw_update_desired(world: World) -> None:
    case_id = world.case_in_state("clinically_approved")
    assert _assign(world, case_id).status_code == 201
    r = world.client.delete(f"/api/v1/devices/table-01/cases/{case_id}", headers=world.headers(ENG))
    assert r.status_code == 204
    assert _shadow(world)["desired"]["cases"] == []
    assert _assign(world, case_id).status_code == 201
    ticket = world.client.post("/api/v1/tickets", headers=world.headers(ENG), json={
        "device_id": "table-01", "case_id": case_id, "authorized_users": [{"user_id": "sur-1", "role": "surgeon"}]})
    assert ticket.status_code == 201, ticket.text
    assert world.withdraw(case_id).status_code == 200
    desired = _shadow(world)["desired"]
    assert desired["cases"] == [] and desired["tickets"] == []
    assert desired["revoked_ticket_ids"] == [ticket.json()["ticket_id"]]
    assert [(w["case_id"], w["case_version"]) for w in desired["withdrawn_cases"]] == [(case_id, 1)]
    # a published (assigned) case cannot be deleted; the hook ``before_case_deleted`` (case_in_use) is a
    # second line behind the state machine
    other = world.case_in_state("clinically_approved")
    assert _assign(world, other).status_code == 201
    r = world.client.delete(f"/api/v1/cases/{other}", params={"reason": "other"},
                            headers=world.headers(ADM, **{"If-Match": world.etag(other)}))
    assert r.status_code == 409


def test_desired_settings_need_tenant_admin_and_if_match(world: World) -> None:
    shadow = _shadow(world)
    etag = f'"{shadow["row_version"]}"'
    url = "/api/v1/devices/table-01/shadow/desired"
    assert world.client.patch(url, json={"sim_quality": "low"},
                              headers=world.headers(ENG, **{"If-Match": etag})).status_code == 403
    assert world.client.patch(url, json={"sim_quality": "low"}, headers=world.headers(ADM)).status_code == 428
    r = world.client.patch(url, json={"sim_quality": "low", "telemetry_period_s": 5},
                           headers=world.headers(ADM, **{"If-Match": etag}))
    assert r.status_code == 200, r.text
    assert r.json()["desired"]["sim"] == {"quality": "low"} and r.json()["desired"]["telemetry"] == {"period_s": 5}
    assert r.json()["desired_version"] == shadow["desired_version"] + 1
    stale = world.client.patch(url, json={"sim_quality": "high"}, headers=world.headers(ADM, **{"If-Match": etag}))
    assert stale.status_code == 412
    r = world.client.patch(url, json={"software_target_version": "9.9.9"},
                           headers=world.headers(ADM, **{"If-Match": r.headers["ETag"]}))
    assert r.status_code == 422 and r.json()["code"] == "unknown_release"
    # the pending difference reports that nothing was reported yet
    assert _shadow(world)["pending"] == [{"field": "reported", "desired": shadow["desired_version"] + 1,
                                          "reported": None}]


def test_commands_are_created_validated_and_queued(world: World) -> None:
    url = "/api/v1/devices/table-01/commands"
    assert world.client.post(url, json={"name": "ping"}, headers=world.headers(ENG)).status_code == 403
    r = world.client.post(url, json={"name": "run_self_test", "params": {"tests": ["storage", "clock"]},
                                     "ttl_s": 120}, headers=world.headers(ADM))
    assert r.status_code == 201, r.text
    command = r.json()
    assert command["status"] == "pending" and command["name"] == "run_self_test"
    for bad in ({"name": "reboot"}, {"name": "run_self_test", "params": {"tests": ["nope"]}},
                {"name": "ping", "ttl_s": 10**6}, {"name": "start_ota", "params": {"release_id": "x"}}):
        assert world.client.post(url, json=bad, headers=world.headers(ADM)).status_code == 422, bad
    queued = [row for row in _outbox(world) if row.kind == "command"]
    assert [row.cmd_id for row in queued] == [command["cmd_id"]]
    assert queued[0].topic == f"starkpel/v1/t1/devices/table-01/cmd/req/{command['cmd_id']}" and not queued[0].retain
    listed = world.client.get(url, headers=world.headers(ENG)).json()["items"]
    assert [c["cmd_id"] for c in listed] == [command["cmd_id"]]
    assert world.client.get(f"{url}/{command['cmd_id']}", headers=world.headers(ENG)).json()["status"] == "pending"
    # a device that is not enrolled receives no commands
    world.register_device("t1", "table-05")
    r = world.client.post("/api/v1/devices/table-05/commands", json={"name": "ping"}, headers=world.headers(ADM))
    assert r.status_code == 409 and r.json()["code"] == "device_not_active"


def test_ota_release_is_signed_registered_by_platform_and_targetable(world: World) -> None:
    from datetime import UTC, datetime, timedelta

    from helpers import verify_envelope

    body = {"channel": "stable", "version": "0.2.0", "target": "x86_64-unknown-linux-gnu",
            "artifacts": [{"name": "starkpel-edge.tar", "url": "https://updates.example.invalid/0.2.0.tar",
                           "size_bytes": 1024, "sha256": "c" * 64}],
            "not_after": (datetime.now(UTC) + timedelta(days=30)).isoformat()}
    assert world.client.post("/api/v1/ota-releases", json=body, headers=world.headers(ADM)).status_code == 403
    r = world.client.post("/api/v1/ota-releases", json=body, headers=world.platform())
    assert r.status_code == 201, r.text
    release = r.json()
    assert world.client.post("/api/v1/ota-releases", json=body, headers=world.platform()).status_code == 409
    http_body = {**body, "version": "0.2.1", "artifacts": [{**body["artifacts"][0], "url": "http://x.invalid/a"}]}
    assert world.client.post("/api/v1/ota-releases", json=http_body, headers=world.platform()).status_code == 422
    store = {k["key_id"]: (bytes.fromhex(k["public_key_hex"]), set(k["usages"]))
             for k in world.enrolled[("t1", "table-01")].enrollment["trust_store"]}
    manifest = verify_envelope(release["envelope"], store, "ota", "ota_format")
    world.container.schemas.validator("ota-manifest").validate(manifest)
    assert manifest["version"] == "0.2.0" and manifest["release_id"] == release["release_id"]
    listed = world.client.get("/api/v1/ota-releases", headers=world.headers(ADM)).json()["items"]
    assert [x["release_id"] for x in listed] == [release["release_id"]]
    # target version in desired, then start_ota carries the signed manifest
    etag = f'"{_shadow(world)["row_version"]}"'
    r = world.client.patch("/api/v1/devices/table-01/shadow/desired", json={"software_target_version": "0.2.0"},
                           headers=world.headers(ADM, **{"If-Match": etag}))
    assert r.status_code == 200 and r.json()["desired"]["software"]["target_version"] == "0.2.0"
    r = world.client.post("/api/v1/devices/table-01/commands",
                          json={"name": "start_ota", "params": {"release_id": release["release_id"]}},
                          headers=world.headers(ADM))
    assert r.status_code == 201, r.text
    assert r.json()["params"] == {"manifest": release["envelope"]}


def test_a_channel_change_cannot_keep_a_target_version_of_another_channel(world: World) -> None:
    """Review finding: changing ``software_channel`` alone left ``target_version`` pointing to a
    release of the previous channel, a pair that no release exists for."""
    from datetime import UTC, datetime, timedelta

    for channel in ("stable", "beta"):
        body = {"channel": channel, "version": "1.2.0" if channel == "stable" else "1.3.0-beta.1",
                "target": "x86_64-unknown-linux-gnu",
                "artifacts": [{"name": "edge.tar", "url": f"https://updates.example.invalid/{channel}.tar",
                               "size_bytes": 10, "sha256": "a" * 64}],
                "not_after": (datetime.now(UTC) + timedelta(days=30)).isoformat()}
        assert world.client.post("/api/v1/ota-releases", json=body, headers=world.platform()).status_code == 201
    url = "/api/v1/devices/table-01/shadow/desired"
    r = world.client.patch(url, json={"software_target_version": "1.2.0"},
                           headers=world.headers(ADM, **{"If-Match": f'"{_shadow(world)["row_version"]}"'}))
    assert r.status_code == 200, r.text
    etag = r.headers["ETag"]
    r = world.client.patch(url, json={"software_channel": "beta"}, headers=world.headers(ADM, **{"If-Match": etag}))
    assert r.status_code == 422 and r.json()["code"] == "unknown_release"
    assert _shadow(world)["desired"]["software"] == {"channel": "stable", "target_version": "1.2.0"}
    r = world.client.patch(url, json={"software_channel": "beta", "software_target_version": "1.3.0-beta.1"},
                           headers=world.headers(ADM, **{"If-Match": etag}))
    assert r.status_code == 200 and r.json()["desired"]["software"] == {"channel": "beta",
                                                                         "target_version": "1.3.0-beta.1"}
    r = world.client.patch(url, json={"software_channel": "stable", "software_target_version": None},
                           headers=world.headers(ADM, **{"If-Match": r.headers["ETag"]}))
    assert r.status_code == 200 and r.json()["desired"]["software"] == {"channel": "stable", "target_version": None}


def test_archiving_a_published_case_takes_it_off_the_devices_and_revokes_its_tickets(world: World) -> None:
    """Review 2: a mutation that left an archived case on the devices (hook ``on_case_archived``
    removed) went unnoticed."""
    case_id = world.case_in_state("clinically_approved")
    assert _assign(world, case_id).status_code == 201
    ticket = world.client.post("/api/v1/tickets", headers=world.headers(ENG), json={
        "device_id": "table-01", "case_id": case_id, "authorized_users": [{"user_id": "sur-1", "role": "surgeon"}]})
    assert ticket.status_code == 201, ticket.text
    ticket_id = ticket.json()["ticket_id"]
    assert [c["case_id"] for c in _shadow(world)["desired"]["cases"]] == [case_id]
    assert world.archive(case_id).status_code == 200
    desired = _shadow(world)["desired"]
    assert desired["cases"] == [] and desired["tickets"] == []
    assert desired["revoked_ticket_ids"] == [ticket_id]
    assert desired["withdrawn_cases"] == []  # archiving is not a withdrawal of the version
    status = world.client.get(f"/api/v1/tickets/{ticket_id}", headers=world.headers(ENG)).json()
    assert status["status"] == "revoked" and status["revoke_reason"] == "case_archived"


def test_withdrawn_versions_are_pruned_from_desired_with_their_last_live_ticket(world: World) -> None:
    """``mqtt-topics.md`` 6.1: a withdrawn version stays in ``withdrawn_cases`` only while a ticket
    issued for it on this device has not expired (review: no test failed with the pruning removed)."""
    from datetime import UTC, datetime, timedelta

    from starkpel_cp.bridge.runner import run_maintenance
    from starkpel_cp.clock import ManualClock

    without_ticket = world.case_in_state("clinically_approved")
    assert _assign(world, without_ticket).status_code == 201
    assert world.withdraw(without_ticket).status_code == 200
    assert _shadow(world)["desired"]["withdrawn_cases"] == []  # no ticket: nothing to keep it for
    with_ticket = world.case_in_state("clinically_approved")
    assert _assign(world, with_ticket).status_code == 201
    ticket = world.client.post("/api/v1/tickets", headers=world.headers(ENG), json={
        "device_id": "table-01", "case_id": with_ticket, "authorized_users": [{"user_id": "sur-1", "role": "surgeon"}],
        "validity_s": 3600})
    assert ticket.status_code == 201, ticket.text
    assert world.withdraw(with_ticket).status_code == 200
    assert [w["case_id"] for w in _shadow(world)["desired"]["withdrawn_cases"]] == [with_ticket]
    world.container.clock = ManualClock(datetime.now(UTC) + timedelta(hours=2))
    run_maintenance(world.container)
    desired = _shadow(world)["desired"]
    assert desired["withdrawn_cases"] == [] and desired["revoked_ticket_ids"] == []
