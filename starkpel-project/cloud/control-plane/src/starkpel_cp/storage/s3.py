"""Object store on an S3-compatible service (boto3). Tested with ``moto``; no real service was used.

Limit: the create-only check (``head_object`` then ``put``) is not atomic. Two concurrent writers
of the same key write the same bytes in this application (keys are content-addressed), so the
race cannot store different content through the control plane; a third party with write access
to the bucket is outside this guarantee.
"""

from __future__ import annotations

import hashlib
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import boto3
from botocore.exceptions import BotoCoreError, ClientError

from .base import (
    CHUNK_SIZE,
    ObjectExistsError,
    ObjectNotFoundError,
    ObjectStore,
    StorageError,
    check_key,
    check_prefix,
)

_NOT_FOUND = {"404", "NoSuchKey", "NotFound"}


def _sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(CHUNK_SIZE), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _code(exc: ClientError) -> str:
    return str(exc.response.get("Error", {}).get("Code", ""))


class S3ObjectStore(ObjectStore):
    """Objects under ``prefix`` in ``bucket``. The SHA-256 of each object is kept in its metadata."""

    def __init__(self, bucket: str, prefix: str = "", client: Any = None, *, endpoint_url: str | None = None,
                 region: str | None = None) -> None:
        if prefix:
            check_prefix(prefix)
        self.bucket = bucket
        self.prefix = prefix
        self.client = client or boto3.client("s3", endpoint_url=endpoint_url, region_name=region)

    def _key(self, key: str) -> str:
        return self.prefix + check_key(key)

    def _head(self, full_key: str) -> dict[str, Any] | None:
        try:
            return self.client.head_object(Bucket=self.bucket, Key=full_key)
        except ClientError as exc:
            if _code(exc) in _NOT_FOUND:
                return None
            raise StorageError("object store error") from exc
        except BotoCoreError as exc:
            raise StorageError("object store unreachable") from exc

    def _stored_digest(self, full_key: str, head: dict[str, Any]) -> str:
        digest = head.get("Metadata", {}).get("sha256")
        if digest:
            return digest
        hasher = hashlib.sha256()
        for chunk in self._chunks(full_key):
            hasher.update(chunk)
        return hasher.hexdigest()

    def put_file(self, key: str, source: Path) -> None:
        full_key = self._key(key)
        digest = _sha256_file(source)
        head = self._head(full_key)
        if head is not None:
            if self._stored_digest(full_key, head) != digest:
                raise ObjectExistsError("different content already stored under this key")
            return
        try:
            self.client.upload_file(str(source), self.bucket, full_key, ExtraArgs={"Metadata": {"sha256": digest}})
        except (ClientError, BotoCoreError) as exc:
            raise StorageError("object store write failed") from exc

    def _put_bytes(self, key: str, data: bytes) -> None:
        full_key = self._key(key)
        digest = hashlib.sha256(data).hexdigest()
        head = self._head(full_key)
        if head is not None:
            if self._stored_digest(full_key, head) != digest:
                raise ObjectExistsError("different content already stored under this key")
            return
        try:
            self.client.put_object(Bucket=self.bucket, Key=full_key, Body=data, Metadata={"sha256": digest})
        except (ClientError, BotoCoreError) as exc:
            raise StorageError("object store write failed") from exc

    def _chunks(self, full_key: str) -> Iterator[bytes]:
        try:
            body = self.client.get_object(Bucket=self.bucket, Key=full_key)["Body"]
        except ClientError as exc:
            if _code(exc) in _NOT_FOUND:
                raise ObjectNotFoundError(full_key) from exc
            raise StorageError("object store read failed") from exc
        except BotoCoreError as exc:
            raise StorageError("object store unreachable") from exc

        def chunks() -> Iterator[bytes]:
            try:
                yield from body.iter_chunks(CHUNK_SIZE)
            finally:
                body.close()

        return chunks()

    def get_bytes(self, key: str) -> bytes:
        return b"".join(self._chunks(self._key(key)))

    def iter_chunks(self, key: str) -> Iterator[bytes]:
        return self._chunks(self._key(key))

    def size(self, key: str) -> int:
        head = self._head(self._key(key))
        if head is None:
            raise ObjectNotFoundError(key)
        return int(head["ContentLength"])

    def exists(self, key: str) -> bool:
        return self._head(self._key(key)) is not None

    def delete(self, key: str) -> None:
        try:
            self.client.delete_object(Bucket=self.bucket, Key=self._key(key))
        except (ClientError, BotoCoreError) as exc:
            raise StorageError("object store delete failed") from exc

    def list_keys(self, prefix: str) -> list[str]:
        full_prefix = self.prefix + check_prefix(prefix)
        keys: list[str] = []
        try:
            paginator = self.client.get_paginator("list_objects_v2")
            for page in paginator.paginate(Bucket=self.bucket, Prefix=full_prefix):
                keys.extend(item["Key"][len(self.prefix):] for item in page.get("Contents", []))
        except (ClientError, BotoCoreError) as exc:
            raise StorageError("object store list failed") from exc
        return sorted(keys)

    def ping(self) -> None:
        try:
            self.client.head_bucket(Bucket=self.bucket)
        except (ClientError, BotoCoreError) as exc:
            raise StorageError("object store unreachable") from exc
