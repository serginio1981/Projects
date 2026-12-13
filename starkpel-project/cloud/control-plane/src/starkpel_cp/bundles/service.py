"""Upload (verify, store, register) and download of bundles."""

from __future__ import annotations

import logging
from collections.abc import Callable, Iterator
from dataclasses import dataclass

from sqlalchemy import func, select

from ..api.http import UploadedArchive
from ..cases import service as cases
from ..cases import state as sm
from ..cases.models import Case
from ..context import TenantContext
from ..errors import ApiProblem, conflict, not_found
from ..keys import service as keys
from ..storage import bundle_prefix
from ..storage.base import ObjectNotFoundError, StorageError
from ..tenancy.repository import TenantRepository
from .archive import ArchiveLimits, rejected, stage
from .models import Bundle, BundleBlob
from .schemas import BlobOut, BundleOut, BundleSummary
from .verify import KeyRecord, VerifiedBundle, verify_bundle

log = logging.getLogger(__name__)


@dataclass(frozen=True)
class UploadResult:
    bundle: Bundle
    #: Removes the stored objects if the transaction does not commit (only objects this upload created).
    discard: Callable[[], None]


def _key_lookup(repo: TenantRepository) -> Callable[[str], KeyRecord | None]:
    def lookup(key_id: str) -> KeyRecord | None:
        key = keys.lookup(repo, key_id)
        if key is None:
            return None
        return KeyRecord(key.key_id, bytes.fromhex(key.public_key_hex), key.status == "active")

    return lookup


def _check_against_case(ctx: TenantContext, case: Case, verified: VerifiedBundle) -> None:
    manifest = verified.manifest
    if manifest["case_id"] != case.case_id:
        raise rejected("case_mismatch", "the manifest belongs to another case")
    if manifest["source"]["kind"] != case.source_kind:
        raise rejected("source_mismatch", "source.kind differs from the registered origin of the case")
    if case.source_kind == "deidentified_study" and manifest["deid_attestation"] != case.deid_attestation:
        raise rejected("attestation_mismatch", "the attestation differs from the one registered for the case")
    if ctx.repo.one_or_none(Bundle, Bundle.manifest_sha256 == verified.manifest_sha256) is not None:
        raise conflict("bundle_exists", "this bundle is already stored")
    latest = ctx.session.scalar(select(func.max(Bundle.case_version)).where(
        Bundle.tenant_id == ctx.tenant_id, Bundle.case_id == case.case_id))
    if latest is not None and manifest["case_version"] <= latest:
        raise conflict("case_version_not_increasing", "case_version must exceed every earlier bundle of the case",
                       latest_case_version=latest)


def upload(ctx: TenantContext, case: Case, archive: UploadedArchive) -> UploadResult:
    """Verify the archive, store its objects and make it the current bundle (not committed)."""
    sm.check("upload_bundle", case.state)
    settings = ctx.container.settings
    limits = ArchiveLimits(settings.bundle_max_entries, settings.bundle_max_manifest_bytes,
                           settings.bundle_max_upload_bytes)
    staged = stage(archive.path, archive.workdir / "staging", limits)
    verified = verify_bundle(staged, _key_lookup(ctx.repo), ctx.container.schemas)
    _check_against_case(ctx, case, verified)

    storage = ctx.container.storage
    prefix = bundle_prefix(ctx.tenant_id, verified.manifest_sha256)
    created_here = not storage.list_keys(prefix)
    storage.put_bytes(prefix + "manifest.json", verified.manifest_bytes)
    storage.put_bytes(prefix + "manifest.sig", verified.signature)
    for name in sorted(verified.blobs):
        storage.put_file(f"{prefix}blobs/{name}.bin", verified.blobs[name].path)

    def discard() -> None:
        if not created_here:
            return  # the same bytes were already stored (an earlier attempt): leave them
        try:
            storage.delete_prefix(prefix)
        except StorageError:
            log.warning("could not remove the objects of a failed upload under %s", prefix)

    try:
        manifest = verified.manifest
        bundle = Bundle(case_id=case.case_id, manifest_sha256=verified.manifest_sha256,
                        case_version=manifest["case_version"], key_id=verified.key_id,
                        source_kind=manifest["source"]["kind"], synthetic=manifest["synthetic"],
                        manifest_bytes=len(verified.manifest_bytes),
                        total_bytes=len(verified.manifest_bytes) + 64 + sum(b.size for b in verified.blobs.values()),
                        storage_prefix=prefix, uploaded_by=ctx.principal.subject, uploaded_at=ctx.now())
        ctx.repo.add(bundle)
        for name in sorted(manifest["blobs"]):
            descriptor = manifest["blobs"][name]
            ctx.repo.add(BundleBlob(manifest_sha256=verified.manifest_sha256, name=name, dtype=descriptor["dtype"],
                                    shape=list(descriptor["shape"]), byte_length=descriptor["byte_length"],
                                    sha256=descriptor["sha256"]))
        ctx.session.flush()
        cases.apply_new_bundle(ctx, case, bundle)
        ctx.audit("bundle.upload", "case", case.case_id)
    except BaseException:
        discard()
        raise
    return UploadResult(bundle, discard)


# --- reading -----------------------------------------------------------------------------------


def get_bundle(repo: TenantRepository, manifest_sha256: str) -> tuple[Bundle, Case]:
    """A bundle of a case that is not deleted, or 404."""
    bundle = repo.one_or_none(Bundle, Bundle.manifest_sha256 == manifest_sha256)
    case = None if bundle is None else repo.one_or_none(Case, Case.case_id == bundle.case_id,
                                                        Case.deleted_at.is_(None))
    if bundle is None or case is None:
        raise not_found("bundle")
    return bundle, case


def bundle_out(repo: TenantRepository, bundle: Bundle, case: Case) -> BundleOut:
    blobs = repo.all(BundleBlob, BundleBlob.manifest_sha256 == bundle.manifest_sha256, order_by=BundleBlob.name)
    return BundleOut(
        manifest_sha256=bundle.manifest_sha256, case_id=bundle.case_id, case_version=bundle.case_version,
        key_id=bundle.key_id, source_kind=bundle.source_kind, synthetic=bundle.synthetic,
        manifest_bytes=bundle.manifest_bytes, total_bytes=bundle.total_bytes, uploaded_by=bundle.uploaded_by,
        uploaded_at=bundle.uploaded_at, current=case.current_manifest_sha256 == bundle.manifest_sha256,
        blobs=[BlobOut(name=b.name, file=f"{b.name}.bin", dtype=b.dtype, shape=list(b.shape),
                       byte_length=b.byte_length, sha256=b.sha256) for b in blobs],
    )


def bundle_summary(bundle: Bundle, case: Case) -> BundleSummary:
    return BundleSummary(manifest_sha256=bundle.manifest_sha256, case_version=bundle.case_version,
                         uploaded_by=bundle.uploaded_by, uploaded_at=bundle.uploaded_at,
                         total_bytes=bundle.total_bytes,
                         current=case.current_manifest_sha256 == bundle.manifest_sha256)


@dataclass(frozen=True)
class Download:
    key: str
    size: int
    media_type: str
    etag: str


def object_for(repo: TenantRepository, bundle: Bundle, part: str) -> Download:
    """The stored object of ``part``: ``manifest.json``, ``manifest.sig`` or ``blobs/<name>.bin``."""
    if part == "manifest.json":
        return Download(bundle.storage_prefix + part, bundle.manifest_bytes, "application/json",
                        bundle.manifest_sha256)
    if part == "manifest.sig":
        return Download(bundle.storage_prefix + part, 64, "application/octet-stream", bundle.manifest_sha256 + ".sig")
    if not part.startswith("blobs/") or not part.endswith(".bin"):
        raise not_found("blob")
    blob = repo.one_or_none(BundleBlob, BundleBlob.manifest_sha256 == bundle.manifest_sha256,
                            BundleBlob.name == part[len("blobs/"):-len(".bin")])
    if blob is None:
        raise not_found("blob")
    # the key is built from the stored name, never from the request path
    return Download(f"{bundle.storage_prefix}blobs/{blob.name}.bin", blob.byte_length, "application/octet-stream",
                    blob.sha256)


def open_stream(ctx: TenantContext, download: Download) -> Iterator[bytes]:
    try:
        size = ctx.container.storage.size(download.key)
    except ObjectNotFoundError as exc:
        raise ApiProblem(500, "object_missing", "Internal Server Error", "a stored object is missing") from exc
    if size != download.size:
        raise ApiProblem(500, "object_corrupt", "Internal Server Error", "a stored object has the wrong size")
    return ctx.container.storage.iter_chunks(download.key)


def device_may_download(ctx: TenantContext, bundle: Bundle, case: Case) -> bool:
    """Interim rule of part A unless part B installed ``Hooks.device_bundle_access``."""
    hook = ctx.container.hooks.device_bundle_access
    if hook is not None:
        return hook(ctx, case, bundle)
    return (case.state == sm.PUBLISHED and case.current_manifest_sha256 == bundle.manifest_sha256
            and cases.current_approval(ctx.repo, case) is not None)
