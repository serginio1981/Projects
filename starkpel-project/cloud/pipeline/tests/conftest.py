"""Shared fixtures. Keys, bundles and DICOM files are generated in temporary directories at
test time; nothing is read from or written to the repository except the contracts."""

from __future__ import annotations

import pathlib

import pytest

from starkpel_pipeline.bundle import build_bundle
from starkpel_pipeline.keys import KeyPairPaths, generate_keypair
from starkpel_pipeline.phantom import PhantomParams, build_phantom, write_phantom_draft


@pytest.fixture(scope="session")
def default_draft(tmp_path_factory: pytest.TempPathFactory) -> pathlib.Path:
    """Unsigned draft of the phantom with default parameters."""
    out = tmp_path_factory.mktemp("default") / "draft"
    write_phantom_draft(build_phantom(PhantomParams()), out)
    return out


@pytest.fixture(scope="session")
def session_keys(tmp_path_factory: pytest.TempPathFactory) -> KeyPairPaths:
    return generate_keypair(tmp_path_factory.mktemp("keys"))


@pytest.fixture(scope="session")
def other_keys(tmp_path_factory: pytest.TempPathFactory) -> KeyPairPaths:
    return generate_keypair(tmp_path_factory.mktemp("other-keys"))


@pytest.fixture(scope="session")
def signed_bundle(
    tmp_path_factory: pytest.TempPathFactory, default_draft: pathlib.Path,
    session_keys: KeyPairPaths,
) -> pathlib.Path:
    """Signed bundle of the default phantom (do not modify: copy it first)."""
    out = tmp_path_factory.mktemp("bundle") / "bundle"
    build_bundle(default_draft, session_keys.private_key, out,
                 created_at="2026-01-15T14:30:00Z")
    return out
