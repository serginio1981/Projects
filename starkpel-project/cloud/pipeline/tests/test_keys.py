"""Signing keys: permissions, key_id, location outside repositories, contract vectors."""

from __future__ import annotations

import hashlib
import json
import pathlib
import stat

import pytest

from starkpel_pipeline.keys import (
    KeyFileError,
    WeakPublicKeyError,
    generate_keypair,
    load_private_key,
    load_public_key,
    verify_detached,
)
from support import CONTRACTS_DIR, run_cli

VECTORS = CONTRACTS_DIR / "vectors"


def test_generated_private_key_is_0600_and_public_files_carry_the_key_id(
    tmp_path: pathlib.Path,
) -> None:
    keys = generate_keypair(tmp_path / "k")
    assert stat.S_IMODE(keys.private_key.stat().st_mode) == 0o600
    raw = bytes.fromhex(keys.public_key_hex_value)
    assert keys.key_id == "ed25519-" + hashlib.sha256(raw).hexdigest()[:32]
    doc = json.loads(keys.public_key_json.read_text(encoding="utf-8"))
    assert doc == {"key_id": keys.key_id, "algorithm": "ed25519",
                   "public_key_hex": raw.hex(), "usage": ["bundle"]}
    assert keys.public_key_hex.read_text(encoding="ascii") == raw.hex() + "\n"
    # Both public formats load to the same trust-store entry.
    assert load_public_key(keys.public_key_json) == load_public_key(keys.public_key_hex)
    key, key_id = load_private_key(keys.private_key)
    assert key_id == keys.key_id
    assert verify_detached(raw, key.sign(b"message"), b"message")
    assert not verify_detached(raw, key.sign(b"message"), b"other message")


def test_existing_key_files_are_never_overwritten(tmp_path: pathlib.Path) -> None:
    keys = generate_keypair(tmp_path)
    before = keys.private_key.read_bytes()
    with pytest.raises(KeyFileError, match="already exists"):
        generate_keypair(tmp_path)
    assert keys.private_key.read_bytes() == before


def test_keys_are_not_written_inside_a_git_working_tree(tmp_path: pathlib.Path) -> None:
    (tmp_path / "repo" / ".git").mkdir(parents=True)
    target = tmp_path / "repo" / "secrets"
    with pytest.raises(KeyFileError, match="git working tree"):
        generate_keypair(target)
    assert not target.exists()
    proc = run_cli("keys", "generate", "--out", str(target))
    assert proc.returncode == 1
    assert not target.exists()


def test_private_key_through_a_symlink_is_refused(tmp_path: pathlib.Path) -> None:
    keys = generate_keypair(tmp_path / "k")
    link = tmp_path / "link.key"
    link.symlink_to(keys.private_key)
    with pytest.raises(KeyFileError, match="link"):
        load_private_key(link)


def test_small_order_and_off_curve_public_keys_are_rejected(tmp_path: pathlib.Path) -> None:
    doc = json.loads((VECTORS / "ed25519-small-order-keys.json").read_text(encoding="utf-8"))
    reject = doc["must_reject"] + doc["must_reject_not_on_curve"]
    assert len(doc["must_reject"]) == 14
    for k, entry in enumerate(reject):
        path = tmp_path / f"reject{k}.hex"
        path.write_text(entry["public_key_hex"] + "\n", encoding="ascii")
        with pytest.raises(WeakPublicKeyError):
            load_public_key(path)
    for k, entry in enumerate(doc["must_accept"]):
        path = tmp_path / f"accept{k}.hex"
        path.write_text(entry["public_key_hex"], encoding="ascii")
        assert load_public_key(path).public_key.hex() == entry["public_key_hex"]
    # The lenient signature is never accepted (the identity key is refused before use).
    lenient = doc["lenient_signature"]
    for message in lenient["messages_hex"]:
        assert not verify_detached(bytes.fromhex(lenient["public_key_hex"]),
                                   bytes.fromhex(lenient["signature_hex"]),
                                   bytes.fromhex(message))


def test_contract_detached_signature_vector(tmp_path: pathlib.Path) -> None:
    doc = json.loads((VECTORS / "signed-envelope.json").read_text(encoding="utf-8"))
    public = bytes.fromhex(doc["public_key_hex"])
    message = bytes.fromhex(doc["detached"]["message_hex"])
    signature = bytes.fromhex(doc["detached"]["signature_hex"])
    assert message == doc["detached"]["message_utf8"].encode("utf-8")
    assert verify_detached(public, signature, message)
    assert not verify_detached(public, signature, message + b" ")
    assert not verify_detached(public, signature[:-1], message)


@pytest.mark.parametrize("content", [
    "not hex at all",
    "ab" * 31,
    '{"algorithm": "rsa", "public_key_hex": "' + "ab" * 32 + '"}',
    '{"algorithm": "ed25519", "algorithm": "ed25519", "public_key_hex": "x"}',
])
def test_malformed_public_key_files_are_rejected(tmp_path: pathlib.Path, content: str) -> None:
    path = tmp_path / "pub"
    path.write_text(content, encoding="utf-8")
    with pytest.raises(KeyFileError):
        load_public_key(path)
