"""The case state machine: every valid transition, every invalid one (409 naming the current state,
nothing changes), quality control, approval and its invalidation by a new bundle."""

from __future__ import annotations

from collections.abc import Callable
from typing import Any

import pytest

from conftest import ADM, ENG, IMG, SUR, World
from starkpel_cp.cases import state as sm

STATES = list(sm.STATES)

# Expected machine, written from docs/06-modelo-de-dominio.md section 4.1 independently of the code.
EXPECTED: dict[str, dict[str, str | None]] = {
    "register_source": {"draft": "deidentified"},
    "upload_bundle": {s: "modeled" for s in ("deidentified", "modeled", "qc_passed", "clinically_approved",
                                             "withdrawn")},
    "qc_pass": {"modeled": "qc_passed"},
    "approve": {"qc_passed": "clinically_approved"},
    # rejections leave the state as it is (None); publishing is the first assignment to a device (review 2:
    # a machine that published from qc_passed went unnoticed: these three were not in the table)
    "qc_reject": {"modeled": None},
    "reject_approval": {"qc_passed": None},
    "publish": {"clinically_approved": "published"},
    "withdraw": {"clinically_approved": "withdrawn", "published": "withdrawn"},
    "archive": {"withdrawn": "archived", "published": "archived"},
}


def test_state_table_matches_the_domain_model() -> None:
    for action, sources in EXPECTED.items():
        for state in STATES:
            if state in sources:
                assert sm.check(action, state).target == sources[state]
            else:
                with pytest.raises(Exception) as info:
                    sm.check(action, state)
                assert info.value.status == 409 and info.value.extensions["current_state"] == state  # type: ignore[attr-defined]
    assert sm.allowed_actions("archived") == ["delete"]


def _actions(world: World) -> dict[str, Callable[[str], Any]]:
    def upload(case_id: str) -> Any:
        version = (world.get_case(case_id)["current_bundle"] or {}).get("case_version", 0) + 1
        return world.upload(case_id, world.bundle_for(case_id, version).tar())

    return {
        "register_source": lambda c: world.register_source(c),
        "upload_bundle": upload,
        "qc_pass": lambda c: world.qc(c),
        "approve": lambda c: world.approve(c),
        "withdraw": lambda c: world.withdraw(c),
        "archive": lambda c: world.archive(c),
    }


@pytest.mark.parametrize("state", STATES)
def test_every_transition_from_every_state(world: World, state: str) -> None:
    actions = _actions(world)
    stuck = world.case_in_state(state)
    for action, run in actions.items():
        target = EXPECTED[action].get(state)
        if target is None:
            before = world.get_case(stuck)
            r = run(stuck)
            assert r.status_code == 409, (state, action, r.text)
            body = r.json()
            assert body["code"] in {"invalid_transition", "stale_bundle"}, body
            if body["code"] == "invalid_transition":
                assert body["current_state"] == state
            after = world.get_case(stuck)
            assert (after["state"], after["row_version"]) == (before["state"], before["row_version"])
        else:
            case_id = world.case_in_state(state)
            r = run(case_id)
            assert r.status_code in {200, 201}, (state, action, r.text)
            assert world.get_case(case_id)["state"] == target


def test_transitions_are_recorded(world: World) -> None:
    case_id = world.case_in_state("withdrawn")
    items = world.client.get(f"/api/v1/cases/{case_id}/transitions", headers=world.headers(SUR)).json()["items"]
    assert [t["action"] for t in items] == ["create", "register_source", "upload_bundle", "qc_pass", "approve",
                                           "withdraw"]
    assert items[-1]["reason"] == "Superseded by a new study."
    assert items[3]["actor_id"] == "img-1" and items[4]["actor_id"] == "sur-1"


def test_quality_control_four_eyes_and_rejection(world: World) -> None:
    case_id = world.case_in_state("modeled")
    r = world.qc(case_id, role=ENG)  # eng-1 uploaded the bundle
    assert r.status_code == 403 and r.json()["code"] == "four_eyes_required"
    r = world.qc(case_id, outcome="reject", role=IMG)
    assert r.status_code == 201
    assert world.get_case(case_id)["state"] == "modeled"  # a rejection keeps the state
    assert world.qc(case_id, sha="f" * 64).json()["code"] == "stale_bundle"
    assert world.qc(case_id).status_code == 201
    case = world.get_case(case_id)
    assert case["state"] == "qc_passed" and case["current_qc_review"]["reviewer_id"] == "img-1"


def test_approval_needs_scope_note_and_the_current_bundle(world: World) -> None:
    case_id = world.case_in_state("qc_passed")
    case = world.get_case(case_id)
    sha = case["current_bundle"]["manifest_sha256"]
    headers = world.headers(SUR, **{"If-Match": f'"{case["row_version"]}"'})
    r = world.client.post(f"/api/v1/cases/{case_id}/approvals", json={"manifest_sha256": sha, "decision": "approved"},
                          headers=headers)
    assert r.status_code == 422
    assert world.approve(case_id, sha="e" * 64).json()["code"] == "stale_bundle"
    assert world.approve(case_id, decision="rejected").status_code == 201
    assert world.get_case(case_id)["state"] == "qc_passed"
    assert world.approve(case_id).status_code == 201
    case = world.get_case(case_id)
    approval = case["current_approval"]
    assert case["state"] == "clinically_approved"
    assert approval["approver_id"] == "sur-1" and approval["manifest_sha256"] == sha and approval["case_version"] == 1
    assert approval["scope_note"].startswith("Approved for rehearsal")


def test_new_bundle_invalidates_quality_review_and_approval(world: World) -> None:
    case_id = world.case_in_state("clinically_approved")
    old_sha = world.get_case(case_id)["current_bundle"]["manifest_sha256"]
    r = world.upload(case_id, world.bundle_for(case_id, 2).tar())
    assert r.status_code == 201
    case = world.get_case(case_id)
    assert case["state"] == "modeled" and case["current_bundle"]["case_version"] == 2
    assert case["current_bundle"]["manifest_sha256"] != old_sha
    assert case["current_approval"] is None and case["current_qc_review"] is None
    # the old approval stays in the history, bound to the old bundle
    approvals = world.client.get(f"/api/v1/cases/{case_id}/approvals", headers=world.headers(SUR)).json()["items"]
    assert [a["manifest_sha256"] for a in approvals] == [old_sha]
    # approving needs a new review of the new bundle, and the old hash is refused
    assert world.approve(case_id).json()["code"] == "invalid_transition"
    assert world.qc(case_id, sha=old_sha).json()["code"] == "stale_bundle"


def test_withdrawal_needs_a_reason_and_runs_hooks(world: World) -> None:
    seen: list[str] = []
    world.container.hooks.on_case_withdrawn.append(lambda ctx, case: seen.append(case.case_id))
    case_id = world.case_in_state("clinically_approved")
    r = world.client.post(f"/api/v1/cases/{case_id}/withdraw", json={"reason": ""},
                          headers=world.headers(SUR, **{"If-Match": world.etag(case_id)}))
    assert r.status_code == 422
    assert world.withdraw(case_id, role=ADM).status_code == 200
    assert seen == [case_id]


def test_hook_refusal_aborts_the_transition(world: World) -> None:
    from starkpel_cp.errors import conflict

    def refuse(ctx: Any, case: Any) -> None:
        raise conflict("tickets_active", "refused by a hook")

    case_id = world.case_in_state("published")
    world.container.hooks.on_case_archived.append(refuse)
    r = world.archive(case_id)
    assert r.status_code == 409 and r.json()["code"] == "tickets_active"
    assert world.get_case(case_id)["state"] == "published"


def test_published_and_archived_refuse_new_bundles(world: World) -> None:
    for state in ("published", "archived"):
        case_id = world.case_in_state(state)
        r = world.upload(case_id, world.bundle_for(case_id, 2).tar())
        assert r.status_code == 409 and r.json()["current_state"] == state


def test_metadata_update_and_versioning(world: World) -> None:
    case_id = world.create_case()
    etag = world.etag(case_id)
    r = world.client.patch(f"/api/v1/cases/{case_id}", json={"title": "Phantom B"},
                           headers=world.headers(IMG, **{"If-Match": etag}))
    assert r.status_code == 200 and r.json()["title"] == "Phantom B"
    assert r.headers["etag"] != etag
    archived = world.case_in_state("archived")
    r = world.client.patch(f"/api/v1/cases/{archived}", json={"title": "x"},
                           headers=world.headers(IMG, **{"If-Match": world.etag(archived)}))
    assert r.status_code == 409


def test_source_registration_rules(world: World) -> None:
    case_id = world.create_case()
    etag = world.etag(case_id)
    url = f"/api/v1/cases/{case_id}/source"
    h = world.headers(ENG, **{"If-Match": etag})
    assert world.client.post(url, json={"kind": "deidentified_study"}, headers=h).json()["code"] == \
        "deid_attestation_missing"
    assert world.client.post(url, json={"kind": "deidentified_study", "deid_attestation": {"x": 1}},
                             headers=h).json()["code"] == "attestation_invalid"
    assert world.client.post(url, json={"kind": "synthetic_phantom", "deid_attestation": {}},
                             headers=h).json()["code"] == "attestation_not_allowed"
    assert world.register_source(case_id, kind="deidentified_study").status_code == 200
    case = world.get_case(case_id)
    assert case["source_kind"] == "deidentified_study" and case["deid_attestation_id"]
    r = world.upload(case_id, world.bundle_for(case_id, kind="deidentified_study").tar())
    assert r.status_code == 201, r.text
