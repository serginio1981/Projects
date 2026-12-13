"""Case bundle: schema, hashes and sizes, verification, and detection of tampering."""

from __future__ import annotations

import hashlib
import json
import math
import os
import pathlib
import stat
from typing import Any

import numpy as np
import pytest

from starkpel_pipeline.bundle import BundleBuildError, build_bundle
from starkpel_pipeline.keys import (
    KeyFileError,
    KeyPairPaths,
    TrustedKey,
    load_private_key,
    load_public_key,
)
from starkpel_pipeline.verify import VerifyReport, verify_bundle
from support import copy_tree, load_draft, read_blobs, run_cli, schema_validator


def _trust(keys: KeyPairPaths) -> dict[str, TrustedKey]:
    key = load_public_key(keys.public_key_json)
    return {key.key_id: key}


def _manifest(bundle: pathlib.Path) -> dict[str, Any]:
    return json.loads((bundle / "manifest.json").read_text(encoding="utf-8"))


def _verify(bundle: pathlib.Path, keys: KeyPairPaths, **kwargs: Any) -> VerifyReport:
    return verify_bundle(bundle, _trust(keys), **kwargs)


def _resign(bundle: pathlib.Path, manifest: dict[str, Any], keys: KeyPairPaths) -> None:
    """Write ``manifest`` and a valid signature by ``keys`` (simulates a signer that signs a
    manifest which is wrong in content: the signature alone must not make it acceptable)."""
    data = (json.dumps(manifest, indent=2) + "\n").encode("utf-8")
    key, _ = load_private_key(keys.private_key)
    (bundle / "manifest.json").write_bytes(data)
    (bundle / "manifest.sig").write_bytes(key.sign(data))


def _replace_blob(bundle: pathlib.Path, manifest: dict[str, Any], name: str,
                  array: np.ndarray) -> None:
    entry = manifest["blobs"][name]
    data = array.astype({"f32": "<f4", "u32": "<u4"}[entry["dtype"]]).tobytes()
    (bundle / entry["path"]).write_bytes(data)
    entry["byte_length"] = len(data)
    entry["sha256"] = hashlib.sha256(data).hexdigest()
    entry["shape"] = list(array.shape)


@pytest.fixture
def bundle_copy(signed_bundle: pathlib.Path, tmp_path: pathlib.Path) -> pathlib.Path:
    return copy_tree(signed_bundle, tmp_path / "bundle")


# --- what the bundle contains -----------------------------------------------------------------


def test_manifest_validates_against_the_contract_schema(signed_bundle: pathlib.Path) -> None:
    manifest = _manifest(signed_bundle)
    errors = sorted(schema_validator("case-manifest").iter_errors(manifest), key=str)
    assert errors == []
    assert manifest["bundle_format"] == 1
    assert manifest["created_at"] == "2026-01-15T14:30:00Z"
    assert manifest["signing"]["algorithm"] == "ed25519"


def test_hashes_sizes_and_layout_are_correct(signed_bundle: pathlib.Path,
                                             default_draft: pathlib.Path) -> None:
    manifest = _manifest(signed_bundle)
    assert sorted(os.listdir(signed_bundle)) == ["blobs", "manifest.json", "manifest.sig"]
    assert sorted(os.listdir(signed_bundle / "blobs")) == sorted(
        f"{name}.bin" for name in manifest["blobs"])
    for name, entry in manifest["blobs"].items():
        data = (signed_bundle / entry["path"]).read_bytes()
        assert entry["path"] == f"blobs/{name}.bin"
        assert entry["byte_length"] == len(data) == 4 * math.prod(entry["shape"])
        assert entry["sha256"] == hashlib.sha256(data).hexdigest()
    # The blobs are the draft's blobs, byte for byte.
    _, draft_arrays = load_draft(default_draft)
    bundle_arrays = read_blobs(signed_bundle, manifest["blobs"])
    for name, arr in draft_arrays.items():
        assert np.array_equal(arr, bundle_arrays[name])
    assert (signed_bundle / "manifest.sig").stat().st_size == 64


def test_signature_covers_the_exact_manifest_bytes(signed_bundle: pathlib.Path,
                                                   session_keys: KeyPairPaths) -> None:
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

    public = Ed25519PublicKey.from_public_bytes(bytes.fromhex(session_keys.public_key_hex_value))
    public.verify((signed_bundle / "manifest.sig").read_bytes(),
                  (signed_bundle / "manifest.json").read_bytes())  # raises if invalid
    assert _manifest(signed_bundle)["signing"]["key_id"] == session_keys.key_id


def test_verification_succeeds(signed_bundle: pathlib.Path, session_keys: KeyPairPaths) -> None:
    report = _verify(signed_bundle, session_keys)
    assert report.ok, report.details
    assert report.passed_steps == [1, 2, 3, 4, 6, 7, 8, 9]
    assert report.skipped_steps == [5]
    assert report.warnings == []
    sha = hashlib.sha256((signed_bundle / "manifest.json").read_bytes()).hexdigest()
    assert report.manifest_sha256 == sha
    pinned = _verify(signed_bundle, session_keys, expected_manifest_sha256=sha)
    assert pinned.ok
    assert pinned.passed_steps == [1, 2, 3, 4, 5, 6, 7, 8, 9]


def test_building_twice_with_the_same_time_gives_the_same_manifest(
    signed_bundle: pathlib.Path, default_draft: pathlib.Path, session_keys: KeyPairPaths,
    tmp_path: pathlib.Path,
) -> None:
    build_bundle(default_draft, session_keys.private_key, tmp_path / "b",
                 created_at="2026-01-15T14:30:00Z")
    assert (tmp_path / "b" / "manifest.json").read_bytes() == (
        signed_bundle / "manifest.json").read_bytes()
    # Ed25519 signatures are deterministic (RFC 8032).
    assert (tmp_path / "b" / "manifest.sig").read_bytes() == (
        signed_bundle / "manifest.sig").read_bytes()


# --- tampering without re-signing -------------------------------------------------------------


def test_modified_blob_byte_is_detected(bundle_copy: pathlib.Path,
                                        session_keys: KeyPairPaths) -> None:
    path = bundle_copy / "blobs" / "sim_nodes.bin"
    data = bytearray(path.read_bytes())
    data[1000] ^= 0x01
    path.write_bytes(bytes(data))
    report = _verify(bundle_copy, session_keys)
    assert (report.ok, report.failed_step, report.code) == (False, 8, "hash_mismatch")


@pytest.mark.parametrize("how", ["truncate", "extend", "delete"])
def test_blob_size_changes_and_missing_blobs_are_detected(
    bundle_copy: pathlib.Path, session_keys: KeyPairPaths, how: str,
) -> None:
    path = bundle_copy / "blobs" / "lv_endo_indices.bin"
    if how == "truncate":
        path.write_bytes(path.read_bytes()[:-4])
    elif how == "extend":
        path.write_bytes(path.read_bytes() + b"\0\0\0\0")
    else:
        path.unlink()
    report = _verify(bundle_copy, session_keys)
    assert (report.failed_step, report.code) == (8, "hash_mismatch")


def test_blob_replaced_by_a_link_is_refused(bundle_copy: pathlib.Path,
                                            session_keys: KeyPairPaths,
                                            tmp_path: pathlib.Path) -> None:
    path = bundle_copy / "blobs" / "sim_fixed.bin"
    outside = tmp_path / "outside.bin"
    outside.write_bytes(path.read_bytes())
    path.unlink()
    path.symlink_to(outside)
    report = _verify(bundle_copy, session_keys)
    assert (report.failed_step, report.code) == (8, "hash_mismatch")


@pytest.mark.parametrize("edit", ["title", "reserialize", "append_space"])
def test_modified_manifest_is_detected(bundle_copy: pathlib.Path,
                                       session_keys: KeyPairPaths, edit: str) -> None:
    raw = (bundle_copy / "manifest.json").read_bytes()
    manifest = json.loads(raw)
    if edit == "title":
        manifest["title"] += " (edited)"
        raw = (json.dumps(manifest, indent=2) + "\n").encode()
    elif edit == "reserialize":
        raw = json.dumps(manifest, separators=(",", ":")).encode()  # same content
    else:
        raw += b" "
    (bundle_copy / "manifest.json").write_bytes(raw)
    report = _verify(bundle_copy, session_keys)
    assert (report.failed_step, report.code) == (4, "signature_invalid")


@pytest.mark.parametrize("edit", ["flip_bit", "truncate", "delete", "zeros"])
def test_modified_signature_is_detected(bundle_copy: pathlib.Path,
                                        session_keys: KeyPairPaths, edit: str) -> None:
    path = bundle_copy / "manifest.sig"
    sig = bytearray(path.read_bytes())
    if edit == "flip_bit":
        sig[10] ^= 0x80
        path.write_bytes(bytes(sig))
    elif edit == "truncate":
        path.write_bytes(bytes(sig[:63]))
    elif edit == "zeros":
        path.write_bytes(bytes(64))
    else:
        path.unlink()
    report = _verify(bundle_copy, session_keys)
    assert (report.failed_step, report.code) == (4, "signature_invalid")


def test_wrong_key_is_detected(signed_bundle: pathlib.Path, other_keys: KeyPairPaths) -> None:
    report = _verify(signed_bundle, other_keys)
    assert (report.failed_step, report.code) == (3, "unknown_key")


def test_known_key_id_bound_to_another_key_fails_the_signature(
    signed_bundle: pathlib.Path, session_keys: KeyPairPaths, other_keys: KeyPairPaths,
) -> None:
    impostor = TrustedKey(session_keys.key_id, bytes.fromhex(other_keys.public_key_hex_value))
    report = verify_bundle(signed_bundle, {session_keys.key_id: impostor})
    assert (report.failed_step, report.code) == (4, "signature_invalid")


def test_bundle_signed_by_another_key_with_a_borrowed_key_id_fails(
    bundle_copy: pathlib.Path, session_keys: KeyPairPaths, other_keys: KeyPairPaths,
) -> None:
    # The attacker keeps the trusted key_id in the manifest but signs with their own key.
    _resign(bundle_copy, _manifest(bundle_copy), other_keys)
    report = _verify(bundle_copy, session_keys)
    assert (report.failed_step, report.code) == (4, "signature_invalid")


def test_expected_manifest_hash_mismatch_is_detected(signed_bundle: pathlib.Path,
                                                     session_keys: KeyPairPaths) -> None:
    report = _verify(signed_bundle, session_keys, expected_manifest_sha256="0" * 64)
    assert (report.failed_step, report.code) == (5, "hash_mismatch")


@pytest.mark.parametrize("raw", [b"\xef\xbb\xbf{}", b'{"a": 1, "a": 2}', b"[1, 2]",
                                 b'{"x": NaN}', b"\xff\xfe"])
def test_malformed_manifest_fails_step_1(bundle_copy: pathlib.Path,
                                         session_keys: KeyPairPaths, raw: bytes) -> None:
    (bundle_copy / "manifest.json").write_bytes(raw)
    report = _verify(bundle_copy, session_keys)
    assert (report.failed_step, report.code) == (1, "manifest_invalid")


@pytest.mark.parametrize("value", [2, "1", 1.0, True])
def test_unsupported_bundle_format_fails_step_2(bundle_copy: pathlib.Path,
                                                session_keys: KeyPairPaths,
                                                value: object) -> None:
    manifest = _manifest(bundle_copy)
    manifest["bundle_format"] = value
    raw = json.dumps(manifest).encode()
    (bundle_copy / "manifest.json").write_bytes(raw)
    report = _verify(bundle_copy, session_keys)
    assert (report.failed_step, report.code) == (2, "unsupported_format")


# --- validly signed but wrong in content ------------------------------------------------------


def test_signed_manifest_that_breaks_the_schema_fails_step_6(
    bundle_copy: pathlib.Path, session_keys: KeyPairPaths,
) -> None:
    manifest = _manifest(bundle_copy)
    manifest["units"] = "mm"
    _resign(bundle_copy, manifest, session_keys)
    report = _verify(bundle_copy, session_keys)
    assert (report.failed_step, report.code) == (6, "manifest_invalid")


def test_signed_manifest_that_breaks_group_a_fails_step_7(
    bundle_copy: pathlib.Path, session_keys: KeyPairPaths,
) -> None:
    manifest = _manifest(bundle_copy)
    manifest["sim_region"]["rest_phase_index"] = manifest["anatomy"]["cycle"]["phase_count"]
    _resign(bundle_copy, manifest, session_keys)
    report = _verify(bundle_copy, session_keys)
    assert (report.failed_step, report.code) == (7, "manifest_invalid")
    assert any("A8" in d for d in report.details)


@pytest.mark.parametrize("defect", ["inverted_tet", "nan_vertex", "index_out_of_range",
                                    "fixed_not_increasing", "repeated_vertex"])
def test_signed_bundle_with_invalid_geometry_fails_step_9(
    bundle_copy: pathlib.Path, session_keys: KeyPairPaths, defect: str,
) -> None:
    manifest = _manifest(bundle_copy)
    arrays = read_blobs(bundle_copy, manifest["blobs"])
    if defect == "inverted_tet":
        tets = arrays["sim_tets"].copy()
        tets[5, [2, 3]] = tets[5, [3, 2]]
        _replace_blob(bundle_copy, manifest, "sim_tets", tets)
        expected = "B4"
    elif defect == "nan_vertex":
        pos = arrays["lv_endo_positions"].copy()
        pos[3, 7, 1] = np.nan
        _replace_blob(bundle_copy, manifest, "lv_endo_positions", pos)
        expected = "B1"
    elif defect == "index_out_of_range":
        tri = arrays["wall_outer_indices"].copy()
        tri[0, 0] = arrays["wall_outer_positions"].shape[1]
        _replace_blob(bundle_copy, manifest, "wall_outer_indices", tri)
        expected = "B2"
    elif defect == "fixed_not_increasing":
        fixed = arrays["sim_fixed"].copy()
        fixed[[0, 1]] = fixed[[1, 0]]
        _replace_blob(bundle_copy, manifest, "sim_fixed", fixed)
        expected = "B3"
    else:
        tri = arrays["lv_endo_indices"].copy()
        tri[4, 1] = tri[4, 0]
        _replace_blob(bundle_copy, manifest, "lv_endo_indices", tri)
        expected = "B5"
    _resign(bundle_copy, manifest, session_keys)
    report = _verify(bundle_copy, session_keys)
    assert (report.failed_step, report.code) == (9, "manifest_invalid")
    assert any(d.startswith(expected) for d in report.details), report.details


def test_unlisted_files_produce_warnings_not_failures(bundle_copy: pathlib.Path,
                                                      session_keys: KeyPairPaths) -> None:
    (bundle_copy / "blobs" / "extra.bin").write_bytes(b"1234")
    (bundle_copy / "notes.txt").write_text("x")
    report = _verify(bundle_copy, session_keys)
    assert report.ok
    assert len(report.warnings) == 2


# --- building ---------------------------------------------------------------------------------


def test_draft_that_breaks_the_contract_is_refused_and_nothing_is_written(
    default_draft: pathlib.Path, session_keys: KeyPairPaths, tmp_path: pathlib.Path,
) -> None:
    draft = copy_tree(default_draft, tmp_path / "draft")
    doc = json.loads((draft / "bundle-draft.json").read_text(encoding="utf-8"))
    doc["manifest"]["sim_region"]["rest_phase_index"] = 99
    (draft / "bundle-draft.json").write_text(json.dumps(doc), encoding="utf-8")
    with pytest.raises(BundleBuildError):
        build_bundle(draft, session_keys.private_key, tmp_path / "out")
    assert not (tmp_path / "out").exists()
    assert not [p for p in tmp_path.iterdir() if p.name.startswith(".out")]


def test_draft_blob_with_inverted_tetrahedron_is_refused(
    default_draft: pathlib.Path, session_keys: KeyPairPaths, tmp_path: pathlib.Path,
) -> None:
    draft = copy_tree(default_draft, tmp_path / "draft")
    tets = np.frombuffer((draft / "blobs" / "sim_tets.bin").read_bytes(), "<u4").reshape(-1, 4)
    tets = tets.copy()
    tets[0, [0, 1]] = tets[0, [1, 0]]
    (draft / "blobs" / "sim_tets.bin").write_bytes(tets.astype("<u4").tobytes())
    with pytest.raises(BundleBuildError, match="B4"):
        build_bundle(draft, session_keys.private_key, tmp_path / "out")
    assert not (tmp_path / "out").exists()


def test_private_key_with_open_permissions_is_refused(
    default_draft: pathlib.Path, session_keys: KeyPairPaths, tmp_path: pathlib.Path,
) -> None:
    key = tmp_path / "copy.key"
    key.write_bytes(session_keys.private_key.read_bytes())
    key.chmod(0o644)
    with pytest.raises(KeyFileError, match="too open"):
        build_bundle(default_draft, key, tmp_path / "out")
    assert stat.S_IMODE(session_keys.private_key.stat().st_mode) == 0o600


@pytest.mark.parametrize("value", ["2026-02-30T10:00:00Z", "2026-01-15T14:30:00+01:00",
                                   "yesterday"])
def test_invalid_created_at_is_refused(default_draft: pathlib.Path,
                                       session_keys: KeyPairPaths, tmp_path: pathlib.Path,
                                       value: str) -> None:
    with pytest.raises(BundleBuildError):
        build_bundle(default_draft, session_keys.private_key, tmp_path / "out",
                     created_at=value)
    assert not (tmp_path / "out").exists()


def test_output_inside_the_draft_is_refused(default_draft: pathlib.Path,
                                            session_keys: KeyPairPaths,
                                            tmp_path: pathlib.Path) -> None:
    draft = copy_tree(default_draft, tmp_path / "draft")
    with pytest.raises(BundleBuildError, match=r"must not contain each other"):
        build_bundle(draft, session_keys.private_key, draft / "bundle")
    assert not (draft / "bundle").exists()


def test_cli_verify_reports_tampering_with_exit_1(bundle_copy: pathlib.Path,
                                                  session_keys: KeyPairPaths) -> None:
    proc = run_cli("verify", "--bundle", str(bundle_copy), "--pubkey",
                   str(session_keys.public_key_hex), "--json")
    assert proc.returncode == 0, proc.stderr
    assert json.loads(proc.stdout)["ok"] is True
    blob = bundle_copy / "blobs" / "wall_outer_positions.bin"
    data = bytearray(blob.read_bytes())
    data[-1] ^= 0x10
    blob.write_bytes(bytes(data))
    proc = run_cli("verify", "--bundle", str(bundle_copy), "--pubkey",
                   str(session_keys.public_key_json))
    assert proc.returncode == 1
    assert "FAILED at step 8" in proc.stdout
    assert "hash_mismatch" in proc.stdout


# --- review hardening: key usage, strict JSON limits, created_at, bundle contents -----------


def _public_json_with_usage(keys: KeyPairPaths, dest: pathlib.Path, usage: object) -> pathlib.Path:
    doc = json.loads(keys.public_key_json.read_text(encoding="utf-8"))
    doc["usage"] = usage
    dest.write_text(json.dumps(doc), encoding="utf-8")
    return dest


def test_key_without_the_bundle_usage_is_an_unknown_key(signed_bundle: pathlib.Path,
                                                        session_keys: KeyPairPaths,
                                                        tmp_path: pathlib.Path) -> None:
    """signed-documents.md, section 4: a valid signature by a key without the required usage
    is treated as an unknown key."""
    ticket_only = load_public_key(_public_json_with_usage(session_keys, tmp_path / "t.json",
                                                          ["ticket", "ota"]))
    assert ticket_only.usages == ("ticket", "ota")
    report = verify_bundle(signed_bundle, {ticket_only.key_id: ticket_only})
    assert (report.failed_step, report.code) == (3, "unknown_key")
    proc = run_cli("verify", "--bundle", str(signed_bundle), "--pubkey", str(tmp_path / "t.json"))
    assert proc.returncode == 1
    assert "FAILED at step 3" in proc.stdout
    assert "unknown_key" in proc.stdout
    both = load_public_key(_public_json_with_usage(session_keys, tmp_path / "b.json",
                                                   ["ticket", "bundle"]))
    assert verify_bundle(signed_bundle, {both.key_id: both}).ok
    assert load_public_key(session_keys.public_key_hex).usages == ("bundle",)
    assert load_public_key(session_keys.public_key_json).usages == ("bundle",)


@pytest.mark.parametrize("usage", [["bundle", "bundle"], ["sign"], "bundle", [1], None])
def test_invalid_usage_list_is_refused(session_keys: KeyPairPaths, tmp_path: pathlib.Path,
                                       usage: object) -> None:
    path = _public_json_with_usage(session_keys, tmp_path / "k.json", usage)
    with pytest.raises(KeyFileError, match="usage"):
        load_public_key(path)


def _deep(n: int) -> bytes:
    return b'{"a":' * n + b"1" + b"}" * n


@pytest.mark.parametrize("raw", [
    _deep(100_000),                                   # would exhaust the parser's recursion
    b'{"bundle_format": 1' + b"0" * 5000 + b"}",      # beyond Python's int conversion limit
    b'{"bundle_format": 1, "title": "\\ud800"}',      # lone surrogate (Rust refuses it)
    b'{"bundle_format": 1, "\\udfff": 2}',            # lone surrogate in a key
], ids=["deep_nesting", "huge_integer", "lone_surrogate_value", "lone_surrogate_key"])
def test_hostile_manifest_fails_step_1_without_a_crash(bundle_copy: pathlib.Path,
                                                       session_keys: KeyPairPaths,
                                                       raw: bytes) -> None:
    (bundle_copy / "manifest.json").write_bytes(raw)
    report = _verify(bundle_copy, session_keys)
    assert (report.failed_step, report.code) == (1, "manifest_invalid")
    proc = run_cli("verify", "--bundle", str(bundle_copy), "--pubkey",
                   str(session_keys.public_key_json), "--json")
    assert proc.returncode == 1
    assert "Traceback" not in proc.stderr
    assert json.loads(proc.stdout)["failed_step"] == 1


def test_strict_json_depth_and_integer_limits_are_exact() -> None:
    from starkpel_pipeline.contracts import MAX_JSON_DEPTH, StrictJsonError, strict_json_loads

    ok = b"[" * MAX_JSON_DEPTH + b"]" * MAX_JSON_DEPTH
    assert strict_json_loads(ok) is not None
    with pytest.raises(StrictJsonError, match="nesting"):
        strict_json_loads(b"[" * (MAX_JSON_DEPTH + 1) + b"]" * (MAX_JSON_DEPTH + 1))
    # Brackets inside strings do not count.
    assert strict_json_loads(b'{"a": "' + b"[" * 500 + b'"}') == {"a": "[" * 500}
    assert strict_json_loads(b"-" + b"9" * 40) == -int("9" * 40)
    with pytest.raises(StrictJsonError, match="integer"):
        strict_json_loads(b"9" * 41)
    # A properly escaped pair (U+1F600) is a valid scalar value and is accepted.
    assert strict_json_loads(b'"\\ud83d\\ude00"') == "\U0001f600"


def test_signed_manifest_with_a_lone_surrogate_fails_step_1(bundle_copy: pathlib.Path,
                                                            session_keys: KeyPairPaths) -> None:
    """Even validly signed: the Rust loader refuses it, so verify must too."""
    data = (bundle_copy / "manifest.json").read_bytes()
    original = json.loads(data)["title"]
    data = data.replace(json.dumps(original).encode(), b'"x\\ud800"', 1)
    key, _ = load_private_key(session_keys.private_key)
    (bundle_copy / "manifest.json").write_bytes(data)
    (bundle_copy / "manifest.sig").write_bytes(key.sign(data))
    report = _verify(bundle_copy, session_keys)
    assert (report.failed_step, report.code) == (1, "manifest_invalid")


def test_expected_manifest_hash_is_case_insensitive(signed_bundle: pathlib.Path,
                                                    session_keys: KeyPairPaths) -> None:
    digest = hashlib.sha256((signed_bundle / "manifest.json").read_bytes()).hexdigest()
    report = _verify(signed_bundle, session_keys, expected_manifest_sha256=digest.upper())
    assert report.ok, report.details
    assert 5 in report.passed_steps


@pytest.mark.parametrize(("value", "ok"), [("2026-01-15T14:30:00.123456Z", True),
                                      ("2026-01-15T14:30:00.1234567Z", False),
                                      ("2026-01-15T14:30:00.123456789Z", False)])
def test_created_at_has_at_most_six_fractional_digits(default_draft: pathlib.Path,
                                                      session_keys: KeyPairPaths,
                                                      tmp_path: pathlib.Path, value: str,
                                                      ok: bool) -> None:
    if ok:
        build_bundle(default_draft, session_keys.private_key, tmp_path / "out", created_at=value)
        assert _manifest(tmp_path / "out")["created_at"] == value
    else:
        with pytest.raises(BundleBuildError, match="fractional digits"):
            build_bundle(default_draft, session_keys.private_key, tmp_path / "out",
                         created_at=value)
        assert not (tmp_path / "out").exists()


def test_only_listed_blobs_are_copied_into_the_bundle(default_draft: pathlib.Path,
                                                      session_keys: KeyPairPaths,
                                                      tmp_path: pathlib.Path) -> None:
    draft = copy_tree(default_draft, tmp_path / "draft")
    (draft / "blobs" / "extra.bin").write_bytes(b"IDENT")
    (draft / "notes.txt").write_text("IDENT notes")
    build_bundle(draft, session_keys.private_key, tmp_path / "out",
                 created_at="2026-01-15T14:30:00Z")
    manifest = _manifest(tmp_path / "out")
    files = sorted(str(p.relative_to(tmp_path / "out"))
                   for p in (tmp_path / "out").rglob("*") if p.is_file())
    assert files == sorted(["manifest.json", "manifest.sig",
                            *[entry["path"] for entry in manifest["blobs"].values()]])
