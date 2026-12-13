"""The same battery for both object stores: local file system and S3 (moto, no network)."""

from __future__ import annotations

import os
from collections.abc import Iterator
from pathlib import Path

import boto3
import pytest
from moto import mock_aws

from starkpel_cp.storage.base import InvalidKeyError, ObjectExistsError, ObjectNotFoundError, ObjectStore, StorageError
from starkpel_cp.storage.local import LocalObjectStore
from starkpel_cp.storage.s3 import S3ObjectStore


@pytest.fixture(params=["local", "s3"])
def store(request: pytest.FixtureRequest, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[ObjectStore]:
    if request.param == "local":
        yield LocalObjectStore(tmp_path / "objects")
        return
    for name, value in {"AWS_ACCESS_KEY_ID": "testing", "AWS_SECRET_ACCESS_KEY": "testing",
                        "AWS_SESSION_TOKEN": "testing", "AWS_DEFAULT_REGION": "us-east-1"}.items():
        monkeypatch.setenv(name, value)
    with mock_aws():
        client = boto3.client("s3", region_name="us-east-1")
        client.create_bucket(Bucket="starkpel-test")
        yield S3ObjectStore("starkpel-test", "cp/", client=client)


def test_put_get_size_exists_list(store: ObjectStore, tmp_path: Path) -> None:
    store.put_bytes("tenants/t1/bundles/a/manifest.json", b"{}")
    source = tmp_path / "blob.bin"
    source.write_bytes(os.urandom(3 * 1024 * 1024 + 7))
    store.put_file("tenants/t1/bundles/a/blobs/x.bin", source)
    assert store.get_bytes("tenants/t1/bundles/a/manifest.json") == b"{}"
    assert store.size("tenants/t1/bundles/a/blobs/x.bin") == source.stat().st_size
    assert b"".join(store.iter_chunks("tenants/t1/bundles/a/blobs/x.bin")) == source.read_bytes()
    assert store.exists("tenants/t1/bundles/a/manifest.json")
    assert not store.exists("tenants/t1/bundles/a/missing")
    assert store.list_keys("tenants/t1/") == ["tenants/t1/bundles/a/blobs/x.bin", "tenants/t1/bundles/a/manifest.json"]
    assert store.list_keys("tenants/t2/") == []
    store.ping()


def test_create_only_and_idempotent(store: ObjectStore) -> None:
    store.put_bytes("k/a.bin", b"same")
    store.put_bytes("k/a.bin", b"same")  # equal bytes: no error
    with pytest.raises(ObjectExistsError):
        store.put_bytes("k/a.bin", b"different")
    assert store.get_bytes("k/a.bin") == b"same"


def test_missing_objects(store: ObjectStore) -> None:
    with pytest.raises(ObjectNotFoundError):
        store.get_bytes("k/none")
    with pytest.raises(ObjectNotFoundError):
        store.size("k/none")
    with pytest.raises(ObjectNotFoundError):
        list(store.iter_chunks("k/none"))
    store.delete("k/none")  # deleting a missing key is not an error


def test_delete_and_delete_prefix(store: ObjectStore) -> None:
    for name in ("a", "b", "c"):
        store.put_bytes(f"tenants/t1/bundles/s/{name}", name.encode())
    store.put_bytes("tenants/t1/bundles/other/a", b"a")
    store.delete("tenants/t1/bundles/s/a")
    assert store.delete_prefix("tenants/t1/bundles/s/") == 2
    assert store.list_keys("tenants/t1/") == ["tenants/t1/bundles/other/a"]
    with pytest.raises(InvalidKeyError):
        store.delete_prefix("tenants/t1/bundles/other")  # a prefix ends with '/'
    with pytest.raises(InvalidKeyError):
        store.delete_prefix("")


@pytest.mark.parametrize("key", ["../escape", "/abs/key", "a/../b", "a//b", "a/./b", "a\\b", ".hidden", "a/",
                                 "", "x" * 1025, "a/\x00b"])
def test_hostile_keys_are_refused(store: ObjectStore, key: str) -> None:
    with pytest.raises(InvalidKeyError):
        store.put_bytes(key, b"x")
    with pytest.raises(InvalidKeyError):
        store.get_bytes(key)


def test_local_store_stays_under_its_root(tmp_path: Path) -> None:
    store = LocalObjectStore(tmp_path / "objects")
    outside = tmp_path / "outside"
    outside.mkdir()
    (tmp_path / "objects" / "evil").symlink_to(outside)
    with pytest.raises(StorageError):
        store.put_bytes("evil/x.bin", b"x")
    assert list(outside.iterdir()) == []


def test_ping_reports_unreachable_stores(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    for name in ("AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY"):
        monkeypatch.setenv(name, "testing")
    with mock_aws():
        store = S3ObjectStore("no-such-bucket", client=boto3.client("s3", region_name="us-east-1"))
        with pytest.raises(StorageError):
            store.ping()
