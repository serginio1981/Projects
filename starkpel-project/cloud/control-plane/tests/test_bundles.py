"""Bundle upload: a valid bundle is stored under its manifest hash; every refusal has its own code,
stores nothing, leaves the case as it was and is audited. Downloads for people and devices."""

from __future__ import annotations

import gzip
import hashlib
import json
import tarfile
from pathlib import Path
from typing import Any

import numpy as np
import pytest
from fastapi.testclient import TestClient

from conftest import ADM, ENG, SUR, World, make_settings
from helpers import BundleKey, build_bundle, make_tar, special_entry
from starkpel_cp.main import create_app
from starkpel_cp.models import metadata


@pytest.fixture
def ready(world: World) -> str:
    return world.case_in_state("deidentified")


def _stored(world: World, tenant: str = "t1") -> list[str]:
    return world.container.storage.list_keys(f"tenants/{tenant}/")


def _refused(world: World, case_id: str, data: bytes, code: str, status: int = 422,
             content_type: str = "application/x-tar") -> None:
    before = world.get_case(case_id)
    headers = world.headers(ENG, **{"Content-Type": content_type, "If-Match": f'"{before["row_version"]}"'})
    r = world.client.post(f"/api/v1/cases/{case_id}/bundles", content=data, headers=headers)
    assert r.status_code == status, r.text
    assert r.json()["code"] == code, r.json()
    after = world.get_case(case_id)
    assert (after["state"], after["row_version"]) == (before["state"], before["row_version"])
    assert after["current_bundle"] == before["current_bundle"]


def test_valid_upload_is_stored_by_manifest_hash(world: World, ready: str) -> None:
    bundle = world.bundle_for(ready)
    r = world.upload(ready, bundle.tar())
    assert r.status_code == 201, r.text
    body = r.json()
    assert body["manifest_sha256"] == bundle.sha256 == hashlib.sha256(bundle.manifest_bytes).hexdigest()
    assert body["current"] and body["key_id"] == world.bundle_keys["t1"].key_id
    assert r.headers["location"] == f"/api/v1/bundles/{bundle.sha256}"
    stored = _stored(world)
    prefix = f"tenants/t1/bundles/{bundle.sha256}/"
    assert prefix + "manifest.json" in stored and prefix + "manifest.sig" in stored
    assert len(stored) == 2 + len(bundle.blobs)
    case = world.get_case(ready)
    assert case["state"] == "modeled" and case["current_bundle"]["uploaded_by"] == "eng-1"
    listed = world.client.get(f"/api/v1/cases/{ready}/bundles", headers=world.headers(SUR)).json()["items"]
    assert [b["manifest_sha256"] for b in listed] == [bundle.sha256]


def test_downloads_return_the_exact_bytes(world: World, ready: str) -> None:
    bundle = world.bundle_for(ready)
    assert world.upload(ready, bundle.tar()).status_code == 201
    base = f"/api/v1/bundles/{bundle.sha256}"
    h = world.headers(SUR)
    r = world.client.get(base + "/manifest.json", headers=h)
    assert r.status_code == 200 and r.content == bundle.manifest_bytes
    assert r.headers["content-length"] == str(len(bundle.manifest_bytes))
    assert world.client.get(base + "/manifest.sig", headers=h).content == bundle.signature
    name = sorted(bundle.blobs)[0]
    assert world.client.get(f"{base}/blobs/{name}.bin", headers=h).content == bundle.blobs[name]
    assert world.client.get(f"{base}/blobs/nothing.bin", headers=h).status_code == 404
    assert world.client.get(f"{base}/blobs/{name}", headers=h).status_code == 404
    assert world.client.get("/api/v1/bundles/" + "A" * 64, headers=h).status_code == 404
    meta = world.client.get(base, headers=h).json()
    assert {b["name"] for b in meta["blobs"]} == set(bundle.blobs)


def test_device_downloads_only_published_current_bundles(world: World) -> None:
    case_id = world.case_in_state("clinically_approved")
    sha = world.get_case(case_id)["current_bundle"]["manifest_sha256"]
    url = f"/api/v1/device/bundles/{sha}/manifest.sig"
    assert world.client.get(url, headers=world.device()).status_code == 404
    world.publish(case_id)
    assert world.client.get(url, headers=world.device()).status_code == 200
    assert world.withdraw(case_id).status_code == 200
    assert world.client.get(url, headers=world.device()).status_code == 404


def test_device_access_hook_replaces_the_interim_rule(world: World) -> None:
    case_id = world.case_in_state("modeled")
    sha = world.get_case(case_id)["current_bundle"]["manifest_sha256"]
    world.container.hooks.device_bundle_access = lambda ctx, case, bundle: ctx.principal.subject == "table-07"
    world.enroll("t1", "table-07")  # part B: only enrolled, active devices reach the device API
    world.enroll("t1", "table-08")
    url = f"/api/v1/device/bundles/{sha}/manifest.json"
    assert world.client.get(url, headers=world.device(device_id="table-07")).status_code == 200
    assert world.client.get(url, headers=world.device(device_id="table-08")).status_code == 404


def test_refusal_is_audited_and_stores_nothing(world: World, ready: str) -> None:
    bundle = world.bundle_for(ready)
    bundle.signature = bytes(64)
    _refused(world, ready, bundle.tar(), "signature_invalid")
    assert _stored(world) == []
    events = world.client.get("/api/v1/audit/events", params={"action": "bundle.upload"},
                              headers=world.headers(ADM)).json()["items"]
    assert events[-1]["outcome"] == "rejected" and events[-1]["code"] == "signature_invalid"
    assert events[-1]["resource_id"] == ready


def test_signature_refusals(world: World, ready: str) -> None:
    bundle = world.bundle_for(ready)
    bundle.signature = BundleKey.generate().private.sign(bundle.manifest_bytes)
    _refused(world, ready, bundle.tar(), "signature_invalid")
    bundle = world.bundle_for(ready)
    bundle.signature = bundle.signature[:63]
    _refused(world, ready, bundle.tar(), "signature_invalid")
    bundle = world.bundle_for(ready)
    _refused(world, ready, bundle.tar(skip={"manifest.sig"}), "signature_invalid")
    # manifest edited after signing
    bundle = world.bundle_for(ready)
    bundle.manifest_bytes = bundle.manifest_bytes.replace(b"Synthetic", b"Synthetiq", 1)
    _refused(world, ready, bundle.tar(), "signature_invalid")


def test_unknown_revoked_and_foreign_keys(world: World, ready: str) -> None:
    _refused(world, ready, world.bundle_for(ready, key=BundleKey.generate()).tar(), "unknown_key")
    _refused(world, ready, world.bundle_for(ready, key=world.bundle_keys["t2"]).tar(), "unknown_key")
    key = world.bundle_keys["t1"]
    etag = world.client.get(f"/api/v1/signing-keys/{key.key_id}", headers=world.headers(ADM)).headers["etag"]
    r = world.client.post(f"/api/v1/signing-keys/{key.key_id}/revoke", json={"reason": "rotated"},
                          headers=world.headers(ADM, **{"If-Match": etag}))
    assert r.status_code == 200 and r.json()["status"] == "revoked"
    _refused(world, ready, world.bundle_for(ready).tar(), "key_revoked")


def test_blob_refusals(world: World, ready: str) -> None:
    bundle = world.bundle_for(ready)
    name = sorted(bundle.blobs)[0]
    bundle.blobs[name] = bytes([bundle.blobs[name][0] ^ 1]) + bundle.blobs[name][1:]
    _refused(world, ready, bundle.tar(), "hash_mismatch")
    bundle = world.bundle_for(ready)
    _refused(world, ready, bundle.tar(skip={f"blobs/{name}.bin"}), "hash_mismatch")
    bundle = world.bundle_for(ready)
    bundle.blobs[name] = bundle.blobs[name] + b"\0\0\0\0"
    _refused(world, ready, bundle.tar(), "hash_mismatch")


def _resealed(world: World, case_id: str, change: Any, kind: str = "synthetic_phantom") -> bytes:
    bundle = world.bundle_for(case_id, kind=kind)
    change(bundle)
    return bundle.seal().tar()


def test_manifest_refusals(world: World, ready: str) -> None:
    _refused(world, ready, _resealed(world, ready, lambda b: b.manifest.update(units="mm")), "manifest_invalid")
    _refused(world, ready, _resealed(world, ready, lambda b: b.manifest.update(bundle_format=2)),
             "unsupported_format")
    _refused(world, ready, _resealed(world, ready, lambda b: b.manifest["procedure_template"].update(
        default_view="no_such_view")), "manifest_invalid")
    # duplicate JSON keys, signed
    bundle = world.bundle_for(ready)
    bundle.manifest_bytes = b'{"bundle_format": 1, "bundle_format": 1}'
    bundle.signature = bundle.key.private.sign(bundle.manifest_bytes)
    _refused(world, ready, bundle.tar(), "manifest_invalid")
    _refused(world, ready, make_tar([("blobs/a.bin", b"")]), "manifest_invalid")


def test_missing_attestation(world: World) -> None:
    case_id = world.case_in_state("deidentified")
    data = _resealed(world, case_id, lambda b: b.manifest.update(deid_attestation=None), kind="deidentified_study")
    _refused(world, case_id, data, "deid_attestation_missing")


def test_blob_content_refusals(world: World, ready: str) -> None:
    def flip_tetra(b: Any) -> None:
        b.blobs[b.manifest["sim_region"]["tetrahedra"]] = np.array([[0, 2, 1, 3]], dtype="<u4").tobytes()

    def nan_position(b: Any) -> None:
        name = b.manifest["anatomy"]["surfaces"][0]["positions"]
        data = np.frombuffer(b.blobs[name], dtype="<f4").copy()
        data[0] = np.nan
        b.blobs[name] = data.tobytes()

    def triangle_out_of_range(b: Any) -> None:
        name = b.manifest["anatomy"]["surfaces"][0]["indices"]
        b.blobs[name] = np.array([[0, 1, 9]] * 4, dtype="<u4").tobytes()

    for change in (flip_tetra, nan_position, triangle_out_of_range):
        _refused(world, ready, _resealed(world, ready, change), "manifest_invalid")


@pytest.mark.parametrize("entry,code", [
    (("../evil.bin", b"x"), "archive_path_rejected"),
    (("/etc/evil", b"x"), "archive_path_rejected"),
    (("blobs/../../evil.bin", b"x"), "archive_path_rejected"),
    (("blobs\\evil.bin", b"x"), "archive_path_rejected"),
    (special_entry("blobs/link.bin", tarfile.SYMTYPE, "/etc/passwd"), "archive_link_rejected"),
    (special_entry("blobs/hard.bin", tarfile.LNKTYPE, "manifest.json"), "archive_link_rejected"),
    (special_entry("blobs/fifo.bin", tarfile.FIFOTYPE), "archive_entry_type_rejected"),
    (special_entry("blobs/dev.bin", tarfile.CHRTYPE), "archive_entry_type_rejected"),
    (special_entry("other", tarfile.DIRTYPE), "archive_unexpected_entry"),
    (("README.txt", b"x"), "archive_unexpected_entry"),
    (("blobs/extra.bin", b"x"), "archive_unexpected_entry"),
    (("manifest.json", b"{}"), "archive_duplicate_entry"),
])
def test_hostile_archives(world: World, ready: str, entry: Any, code: str) -> None:
    bundle = world.bundle_for(ready)
    _refused(world, ready, bundle.tar(extra=[entry]), code)
    assert _stored(world) == []


def test_archive_format_refusals(world: World, ready: str) -> None:
    good = world.bundle_for(ready).tar()
    _refused(world, ready, b"definitely not a tar archive" * 40, "archive_invalid")
    _refused(world, ready, gzip.compress(good), "archive_invalid")
    _refused(world, ready, good[: len(good) // 2], "archive_invalid")
    _refused(world, ready, good, "unsupported_media_type", status=415, content_type="application/gzip")
    # a leading ./ and an explicit blobs/ directory are fine
    bundle = world.bundle_for(ready)
    entries = [special_entry("./blobs", tarfile.DIRTYPE)] + [(f"./{n}", d) for n, d in bundle.entries()]
    assert world.upload(ready, make_tar(entries)).status_code == 201


def test_case_consistency_refusals(world: World, ready: str) -> None:
    other = world.case_in_state("deidentified")
    _refused(world, ready, world.bundle_for(other).tar(), "case_mismatch")
    _refused(world, ready, world.bundle_for(ready, kind="deidentified_study").tar(), "source_mismatch")
    assert world.upload(ready, world.bundle_for(ready, 3).tar()).status_code == 201
    _refused(world, ready, world.bundle_for(ready, 3).tar(), "bundle_exists", status=409)
    _refused(world, ready, _resealed(world, ready, lambda b: b.manifest.update(case_version=2, title="Other")),
             "case_version_not_increasing", status=409)
    deid = world.case_in_state("deidentified")
    etag = world.etag(deid)
    r = world.client.post(f"/api/v1/cases/{deid}/source", json={"kind": "synthetic_phantom"},
                          headers=world.headers(ENG, **{"If-Match": etag}))
    assert r.status_code == 409  # the origin is registered once


def test_attestation_must_match_the_registered_one(world: World) -> None:
    case_id = world.create_case()
    assert world.register_source(case_id, kind="deidentified_study").status_code == 200

    def other_attestation(b: Any) -> None:
        b.manifest["deid_attestation"]["attestation_id"] = "00000000-0000-4000-8000-000000000000"

    data = _resealed(world, case_id, other_attestation, kind="deidentified_study")
    _refused(world, case_id, data, "attestation_mismatch")


def test_size_and_entry_limits(tmp_path: Path, token_keys: Any) -> None:
    for overrides, code, status in (({"bundle_max_upload_bytes": 4096}, "archive_too_large", 413),
                                    ({"bundle_max_entries": 3}, "archive_too_many_entries", 422)):
        root = tmp_path / code
        root.mkdir()
        app = create_app(make_settings(root, token_keys, **overrides))
        metadata.create_all(app.state.container.engine)
        with TestClient(app) as client:
            world = World(client, token_keys)
            world.create_tenant("t1")
            world.register_key("t1")
            case_id = world.case_in_state("deidentified")
            _refused(world, case_id, world.bundle_for(case_id).tar(), code, status=status)
            assert _stored(world) == []
        app.state.container.engine.dispose()


def test_manifest_json_is_signed_bytes_exactly(world: World, ready: str) -> None:
    bundle = world.bundle_for(ready)
    assert json.loads(bundle.manifest_bytes)["case_id"] == ready
    bundle2 = build_bundle(ready, 1, world.bundle_keys["t1"])
    assert bundle2.sha256 == bundle.sha256  # deterministic builder
