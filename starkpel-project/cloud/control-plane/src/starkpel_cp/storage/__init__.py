"""Object storage: interface, local file system and S3-compatible implementations."""

from __future__ import annotations

from ..config import Settings
from .base import ObjectStore


def store_from_settings(settings: Settings) -> ObjectStore:
    """Build the configured object store."""
    if settings.storage_backend == "local":
        from .local import LocalObjectStore

        assert settings.storage_local_root is not None  # enforced by Settings validation
        return LocalObjectStore(settings.storage_local_root)
    from .s3 import S3ObjectStore

    assert settings.s3_bucket is not None  # enforced by Settings validation
    return S3ObjectStore(settings.s3_bucket, settings.s3_prefix, endpoint_url=settings.s3_endpoint_url,
                         region=settings.s3_region)


def bundle_prefix(tenant_id: str, manifest_sha256: str) -> str:
    """Key prefix of a stored bundle (``docs/09-nube.md``, section 7)."""
    return f"tenants/{tenant_id}/bundles/{manifest_sha256}/"
