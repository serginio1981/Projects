"""Shared cryptographic helpers against the vectors of the contracts (no keys of our own)."""

from __future__ import annotations

import json

import pytest

from helpers import CONTRACTS
from starkpel_cp.contracts import ContractSchemas, SchemaIssue
from starkpel_cp.crypto import EnvelopeError, TrustedKey, ed25519_public_key_problem, ed25519_verify, open_envelope

VECTORS = CONTRACTS / "vectors"


@pytest.fixture(scope="module")
def schemas() -> ContractSchemas:
    return ContractSchemas(CONTRACTS)


def test_small_order_and_off_curve_keys_are_rejected() -> None:
    data = json.loads((VECTORS / "ed25519-small-order-keys.json").read_text(encoding="utf-8"))
    for entry in data["must_reject"] + data["must_reject_not_on_curve"]:
        assert ed25519_public_key_problem(bytes.fromhex(entry["public_key_hex"])) is not None, entry["name"]
    for entry in data["must_accept"]:
        assert ed25519_public_key_problem(bytes.fromhex(entry["public_key_hex"])) is None, entry["name"]


def test_detached_signature_vector() -> None:
    data = json.loads((VECTORS / "signed-envelope.json").read_text(encoding="utf-8"))
    detached = data["detached"]
    public = bytes.fromhex(data["public_key_hex"])
    message = bytes.fromhex(detached["message_hex"])
    signature = bytes.fromhex(detached["signature_hex"])
    assert ed25519_verify(public, message, signature)
    assert not ed25519_verify(public, message + b" ", signature)


def test_signed_envelopes(schemas: ContractSchemas) -> None:
    data = json.loads((VECTORS / "signed-envelope.json").read_text(encoding="utf-8"))
    trusted = TrustedKey(bytes.fromhex(data["public_key_hex"]), frozenset({"ticket"}))
    ticket = next(d for d in data["documents"] if d["payload_schema"] == "rehearsal-ticket")
    payload, document = open_envelope(ticket["envelope"], lambda k: trusted if k == data["key_id"] else None,
                                      "ticket", schemas, "rehearsal-ticket", "ticket_format")
    assert payload == bytes.fromhex(ticket["payload_hex"]) and document["ticket_format"] == 1
    with pytest.raises(EnvelopeError) as info:
        open_envelope(ticket["envelope"], lambda k: trusted, "ota", schemas, "rehearsal-ticket", "ticket_format")
    assert info.value.code == "unknown_key"
    for case in data["must_fail"]:
        key = TrustedKey(bytes.fromhex(case["public_key_hex"]), frozenset({"ticket"}))
        with pytest.raises(EnvelopeError) as info:
            open_envelope(case["envelope"], lambda k, key=key: key, "ticket", schemas, "rehearsal-ticket",
                          "ticket_format")
        assert info.value.code == "signature_invalid", case["name"]


def test_a_signed_document_with_a_date_that_does_not_exist_is_payload_invalid(schemas: ContractSchemas) -> None:
    """``signed-documents.md``, decision 12: the schema pattern admits 30 February; the receiver
    answers ``payload_invalid`` (review finding: the date was accepted before)."""
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

    from starkpel_cp.crypto import b64url_encode

    data = json.loads((VECTORS / "signed-envelope.json").read_text(encoding="utf-8"))
    vector = next(d for d in data["documents"] if d["payload_schema"] == "rehearsal-ticket")
    document = json.loads(bytes.fromhex(vector["payload_hex"]))
    key = Ed25519PrivateKey.generate()
    trusted = TrustedKey(key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw), frozenset({"ticket"}))

    def envelope(doc: dict[str, object]) -> dict[str, object]:
        payload = json.dumps(doc).encode()
        return {**vector["envelope"], "payload": b64url_encode(payload), "sig": b64url_encode(key.sign(payload))}

    open_envelope(envelope(document), lambda _k: trusted, "ticket", schemas, "rehearsal-ticket", "ticket_format")
    broken = {**document, "not_after": "2026-02-30T08:00:00Z"}
    assert schemas.validator("rehearsal-ticket").is_valid(broken)  # the pattern alone admits it
    with pytest.raises(EnvelopeError) as info:
        open_envelope(envelope(broken), lambda _k: trusted, "ticket", schemas, "rehearsal-ticket", "ticket_format")
    assert info.value.code == "payload_invalid"
    assert schemas.first_issue("rehearsal-ticket", broken) == SchemaIssue(pointer="/not_after", keyword="calendar_date")
