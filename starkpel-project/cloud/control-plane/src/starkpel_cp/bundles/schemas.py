"""Response models of the bundles module."""

from __future__ import annotations

from datetime import datetime

from pydantic import BaseModel


class BlobOut(BaseModel):
    name: str
    file: str
    dtype: str
    shape: list[int]
    byte_length: int
    sha256: str


class BundleOut(BaseModel):
    manifest_sha256: str
    case_id: str
    case_version: int
    key_id: str
    source_kind: str
    synthetic: bool
    manifest_bytes: int
    total_bytes: int
    uploaded_by: str
    uploaded_at: datetime
    current: bool
    blobs: list[BlobOut]


class BundleSummary(BaseModel):
    manifest_sha256: str
    case_version: int
    uploaded_by: str
    uploaded_at: datetime
    total_bytes: int
    current: bool


class BundlePage(BaseModel):
    items: list[BundleSummary]
    next_cursor: str | None
