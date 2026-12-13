"""Trust store of bundle-signing public keys."""

from __future__ import annotations

from conftest import ADM, ENG, World
from helpers import BundleKey


def test_register_list_and_revoke(world: World) -> None:
    key = BundleKey.generate()
    r = world.client.post("/api/v1/signing-keys", json=key.pub_json(), headers=world.headers(ADM))
    assert r.status_code == 201 and r.json()["status"] == "active" and r.json()["usage"] == ["bundle"]
    listed = world.client.get("/api/v1/signing-keys", headers=world.headers(ENG)).json()["items"]
    assert key.key_id in [k["key_id"] for k in listed]
    url = f"/api/v1/signing-keys/{key.key_id}"
    etag = world.client.get(url, headers=world.headers(ENG)).headers["etag"]
    assert world.client.post(url + "/revoke", json={"reason": "x"}, headers=world.headers(ADM)).status_code == 428
    r = world.client.post(url + "/revoke", json={"reason": "compromised"},
                          headers=world.headers(ADM, **{"If-Match": etag}))
    assert r.status_code == 200 and r.json()["revoked_by"] == "adm-1"
    etag = r.headers["etag"]
    again = world.client.post(url + "/revoke", json={"reason": "again"},
                              headers=world.headers(ADM, **{"If-Match": etag}))
    assert again.status_code == 409 and again.json()["code"] == "key_already_revoked"


def test_registration_refusals(world: World) -> None:
    h = world.headers(ADM)
    key = BundleKey.generate()
    small_order = {**key.pub_json(), "key_id": "weak-key", "public_key_hex": "01" + "00" * 31}
    r = world.client.post("/api/v1/signing-keys", json=small_order, headers=h)
    assert r.status_code == 422 and r.json()["code"] == "weak_public_key"
    mismatch = {**key.pub_json(), "key_id": "ed25519-" + "0" * 32}
    assert world.client.post("/api/v1/signing-keys", json=mismatch, headers=h).json()["code"] == "key_id_mismatch"
    assert world.client.post("/api/v1/signing-keys", json={**key.pub_json(), "algorithm": "rsa"},
                             headers=h).status_code == 422
    existing = world.bundle_keys["t1"]
    assert world.client.post("/api/v1/signing-keys", json=existing.pub_json(), headers=h).json()["code"] == \
        "key_id_exists"
    renamed = {**existing.pub_json(), "key_id": "custom-name"}
    assert world.client.post("/api/v1/signing-keys", json=renamed, headers=h).json()["code"] == "public_key_exists"
    named = {**key.pub_json(), "key_id": "hospital-signing-2026"}
    assert world.client.post("/api/v1/signing-keys", json=named, headers=h).status_code == 201


def test_no_private_material_is_accepted(world: World) -> None:
    body = {**BundleKey.generate().pub_json(), "private_key_hex": "00" * 32}
    r = world.client.post("/api/v1/signing-keys", json=body, headers=world.headers(ADM))
    assert r.status_code == 422
