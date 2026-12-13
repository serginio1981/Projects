"""Rehearsal tickets (UC-08): signed envelope verified with the published key by a verifier written
here from ``signed-documents.md``; bounded validity window; revocation through the desired shadow."""

from __future__ import annotations

import base64
import json
from datetime import UTC, datetime, timedelta
from typing import Any

import pytest

from conftest import ADM, ENG, IMG, SUR, World
from helpers import EnvelopeRejectedError, b64url, verify_envelope
from starkpel_cp.bridge.runner import run_maintenance
from starkpel_cp.clock import ManualClock, parse_rfc3339_utc

USERS = [{"user_id": "sur-1", "role": "surgeon"}, {"user_id": "eng-1", "role": "case_engineer"}]


@pytest.fixture
def published(world: World) -> str:
    case_id = world.case_in_state("clinically_approved")
    world.publish(case_id)
    return case_id


def _issue(world: World, case_id: str, role: str = ENG, **body: Any) -> Any:
    return world.client.post("/api/v1/tickets", headers=world.headers(role),
                             json={"device_id": "table-01", "case_id": case_id, "authorized_users": USERS, **body})


def _trust_store(world: World, tenant: str = "t1") -> dict[str, tuple[bytes, set[str]]]:
    keys = world.enrolled[(tenant, "table-01")].enrollment["trust_store"]
    return {k["key_id"]: (bytes.fromhex(k["public_key_hex"]), set(k["usages"])) for k in keys}


def _payload(envelope: dict[str, str]) -> dict[str, Any]:
    text = envelope["payload"]
    return dict(json.loads(base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))))


def _desired(world: World) -> dict[str, Any]:
    return dict(world.client.get("/api/v1/devices/table-01/shadow", headers=world.headers(ADM)).json()["desired"])


def test_ticket_verifies_with_the_published_key(world: World, published: str) -> None:
    r = _issue(world, published)
    assert r.status_code == 201, r.text
    ticket = r.json()
    document = verify_envelope(ticket["envelope"], _trust_store(world), "ticket", "ticket_format")
    world.container.schemas.validator("rehearsal-ticket").validate(document)
    case = world.get_case(published)
    assert document["ticket_id"] == ticket["ticket_id"]
    assert (document["tenant_id"], document["device_id"], document["case_id"]) == ("t1", "table-01", published)
    assert document["manifest_sha256"] == case["current_bundle"]["manifest_sha256"]
    assert document["authorized_users"] == USERS
    assert document["scope_note"] == "Approved for rehearsal of the reference approach only."
    # the envelope reaches the device in desired.tickets, byte for byte
    assert _desired(world)["tickets"] == [ticket["envelope"]]
    # what the verifier refuses: another tenant's key, a key without the ticket usage, a changed payload
    with pytest.raises(EnvelopeRejectedError) as other_tenant:
        verify_envelope(ticket["envelope"], _trust_store(world, "t2"), "ticket", "ticket_format")
    assert other_tenant.value.code == "unknown_key"
    bundle_only = {k: (v[0], {"bundle"}) for k, v in _trust_store(world).items()}
    with pytest.raises(EnvelopeRejectedError) as wrong_usage:
        verify_envelope(ticket["envelope"], bundle_only, "ticket", "ticket_format")
    assert wrong_usage.value.code == "unknown_key"
    payload = _payload(ticket["envelope"])
    payload["device_id"] = "table-99"
    forged = {**ticket["envelope"], "payload": base64.urlsafe_b64encode(
        json.dumps(payload, separators=(",", ":")).encode()).rstrip(b"=").decode()}
    with pytest.raises(EnvelopeRejectedError) as changed:
        verify_envelope(forged, _trust_store(world), "ticket", "ticket_format")
    assert changed.value.code == "signature_invalid"


def test_the_verifier_of_these_tests_refuses_what_the_contract_refuses() -> None:
    """Review 2: the verifier accepted NaN and Infinity in the payload (``signed-documents.md`` section 5,
    step 3: strict JSON)."""
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

    key = Ed25519PrivateKey.generate()
    store = {"k": (key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw), {"ticket"})}

    def seal(payload: bytes) -> dict[str, str]:
        return {"payload": b64url(payload), "sig": b64url(key.sign(payload)), "key_id": "k"}

    assert verify_envelope(seal(b'{"ticket_format":1}'), store, "ticket", "ticket_format") == {"ticket_format": 1}
    for bad in (b'{"ticket_format":1,"x":NaN}', b'{"ticket_format":1,"x":-Infinity}',
                b'{"ticket_format":1,"ticket_format":1}', b'[1]', b'\xff'):
        with pytest.raises(EnvelopeRejectedError) as refused:
            verify_envelope(seal(bad), store, "ticket", "ticket_format")
        assert refused.value.code == "payload_invalid", bad


def test_validity_window_is_bounded_by_the_tenant_policy(world: World, published: str) -> None:
    document = _payload(_issue(world, published).json()["envelope"])
    span = parse_rfc3339_utc(document["not_after"]) - parse_rfc3339_utc(document["not_before"])
    assert span == timedelta(hours=72)  # RNF-45 default (provisional)
    assert _issue(world, published, validity_s=7 * 24 * 3600).status_code == 201  # the maximum is allowed
    r = _issue(world, published, validity_s=7 * 24 * 3600 + 1)
    assert r.status_code == 422 and r.json()["code"] == "validity_too_long"
    far = (datetime.now(UTC) + timedelta(days=30)).isoformat()
    assert _issue(world, published, not_before=far).json()["code"] == "invalid_window"
    past = (datetime.now(UTC) - timedelta(hours=1)).isoformat()
    assert _issue(world, published, not_before=past).json()["code"] == "invalid_window"
    # a stricter tenant policy applies at once
    tenant = world.client.get("/api/v1/tenant", headers=world.headers(ADM))
    r = world.client.patch("/api/v1/tenant/policy", json={"ticket_validity_default_s": 3600,
                                                          "ticket_validity_max_s": 7200},
                           headers=world.headers(ADM, **{"If-Match": tenant.headers["ETag"]}))
    assert r.status_code == 200, r.text
    assert _issue(world, published, validity_s=7201).json()["code"] == "validity_too_long"


def test_ticket_needs_a_published_assigned_case_and_known_users(world: World, published: str) -> None:
    approved = world.case_in_state("clinically_approved")
    r = _issue(world, approved)
    assert r.status_code == 409 and r.json()["code"] == "invalid_transition"
    world.enroll("t1", "table-02")
    r = world.client.post("/api/v1/tickets", headers=world.headers(ENG), json={
        "device_id": "table-02", "case_id": published, "authorized_users": USERS})
    assert r.status_code == 409 and r.json()["code"] == "case_not_assigned"
    r = _issue(world, published, authorized_users=[{"user_id": "nobody-7", "role": "surgeon"}])
    assert r.status_code == 422 and r.json()["code"] == "unknown_user"
    r = _issue(world, published, authorized_users=[{"user_id": "eng-1", "role": "surgeon"}])
    assert r.status_code == 422 and r.json()["code"] == "unknown_user"  # a known user, not with that role
    assert _issue(world, published, role=SUR).status_code == 403
    assert _issue(world, published, role=IMG).status_code == 403
    r = world.client.post("/api/v1/tickets", headers=world.headers(ENG, "t2"), json={
        "device_id": "table-01", "case_id": published, "authorized_users": USERS})
    assert r.status_code == 404


def test_tickets_are_issued_only_for_active_devices(world: World, published: str) -> None:
    """A registered device that never enrolled, or a revoked one, gets no ticket (review: no test
    failed with the device status check removed)."""
    assert world.register_device("t1", "table-03").status_code == 201
    assert world.client.post("/api/v1/devices/table-03/cases", json={"case_id": published},
                             headers=world.headers(ENG)).status_code == 201
    r = world.client.post("/api/v1/tickets", headers=world.headers(ENG), json={
        "device_id": "table-03", "case_id": published, "authorized_users": USERS})
    assert r.status_code == 409 and r.json()["code"] == "device_not_active"
    device = world.client.get("/api/v1/devices/table-01", headers=world.headers(ADM))
    assert world.client.post("/api/v1/devices/table-01/revoke", json={"reason": "decommissioned"},
                             headers=world.headers(ADM, **{"If-Match": device.headers["ETag"]})).status_code == 200
    r = _issue(world, published)
    assert r.status_code == 409 and r.json()["code"] == "device_not_active"


def test_an_assignment_of_another_bundle_does_not_authorise_a_ticket(world: World, published: str) -> None:
    """Defence in depth behind the state machine (no API path leaves such an assignment active):
    the assignment must name the current bundle (review: no test failed with that check removed)."""
    from sqlalchemy import update

    from starkpel_cp.shadow.models import CaseAssignment
    from starkpel_cp.tenancy.scope import bind_tenant

    with world.container.session_factory() as db:
        bind_tenant(db, "t1")
        db.execute(update(CaseAssignment).where(CaseAssignment.case_id == published,
                                                CaseAssignment.active.is_(True))
                   .values(manifest_sha256="0" * 64))
        db.commit()
    r = _issue(world, published)
    assert r.status_code == 409 and r.json()["code"] == "case_not_assigned"


def test_revocation_reaches_the_device_through_desired(world: World, published: str) -> None:
    ticket = _issue(world, published).json()
    version = world.client.get("/api/v1/devices/table-01/shadow", headers=world.headers(ADM)).json()
    url = f"/api/v1/tickets/{ticket['ticket_id']}"
    assert world.client.get(url, headers=world.headers(SUR)).json()["status"] == "valid"
    r = world.client.post(url + "/revoke", json={"reason": "user_change"},
                          headers=world.headers(ENG, **{"If-Match": f'"{ticket["row_version"]}"'}))
    assert r.status_code == 200 and r.json()["status"] == "revoked"
    desired = _desired(world)
    assert desired["revoked_ticket_ids"] == [ticket["ticket_id"]] and desired["tickets"] == []
    assert desired["version"] > version["desired_version"]
    r = world.client.post(url + "/revoke", json={"reason": "other"},
                          headers=world.headers(ENG, **{"If-Match": "*"}))
    assert r.status_code == 409
    # once the ticket expires, the revocation is pruned from desired (mqtt-topics.md 6.1)
    world.container.clock = ManualClock(datetime.now(UTC) + timedelta(hours=73))
    run_maintenance(world.container)
    assert _desired(world)["revoked_ticket_ids"] == []
    listed = world.client.get("/api/v1/tickets", params={"device_id": "table-01"}, headers=world.headers(SUR))
    assert [t["status"] for t in listed.json()["items"]] == ["revoked"]
