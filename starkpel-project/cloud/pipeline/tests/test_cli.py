"""Command-line smoke tests: every subcommand once, through a separate process."""

from __future__ import annotations

import json
import os
import pathlib
import subprocess
import sys

import pytest

from starkpel_pipeline import __version__
from starkpel_pipeline.segment import NOT_IMPLEMENTED_MESSAGE
from support import PIPELINE_DIR, SMALL, run_cli


def _small_args() -> list[str]:
    args = []
    for key, value in SMALL.items():
        args += ["--" + key.replace("_", "-"), str(value)]
    return args


def test_version_and_help() -> None:
    proc = run_cli("--version", check=True)
    assert __version__ in proc.stdout
    proc = run_cli("--help", check=True)
    for sub in ("keys", "phantom", "deidentify", "segment", "bundle", "verify"):
        assert sub in proc.stdout


def test_keys_phantom_bundle_verify_chain(tmp_path: pathlib.Path) -> None:
    keys = tmp_path / "keys"
    proc = run_cli("keys", "generate", "--out", str(keys), check=True)
    assert "ed25519-" in proc.stdout
    assert "PRIVATE" not in proc.stdout  # never prints key material
    assert oct((keys / "bundle_signing.key").stat().st_mode & 0o777) == "0o600"

    run_cli("phantom", "--out", str(tmp_path / "draft"), *_small_args(), check=True)
    proc = run_cli("bundle", "--in", str(tmp_path / "draft"), "--key",
                   str(keys / "bundle_signing.key"), "--out", str(tmp_path / "bundle"),
                   check=True)
    sha_line = next(line for line in proc.stdout.splitlines()
                    if line.startswith("manifest_sha256:"))
    sha = sha_line.split()[-1]
    proc = run_cli("verify", "--bundle", str(tmp_path / "bundle"), "--pubkey",
                   str(keys / "bundle_signing.pub.json"), "--expect-manifest-sha256", sha,
                   check=True)
    assert proc.stdout.startswith("OK")
    proc = run_cli("verify", "--bundle", str(tmp_path / "bundle"), "--pubkey",
                   str(keys / "bundle_signing.pub.hex"), "--json", check=True)
    report = json.loads(proc.stdout)
    assert report["ok"] is True
    assert report["passed_steps"] == [1, 2, 3, 4, 6, 7, 8, 9]


def test_phantom_lists_its_illustrative_parameters() -> None:
    proc = run_cli("phantom", "--list-parameters", check=True)
    assert "ilustrativo" in proc.stdout
    assert "`--ejection-fraction`" in proc.stdout


def test_deidentify_lists_its_rules() -> None:
    proc = run_cli("deidentify", "--list-rules", check=True)
    assert "`PatientName`" in proc.stdout
    assert "(0010,0010)" in proc.stdout


def test_deidentify_requires_its_arguments(tmp_path: pathlib.Path) -> None:
    proc = run_cli("deidentify", "--in", str(tmp_path))
    assert proc.returncode == 2
    assert "--out" in proc.stderr


def test_segment_fails_with_the_expected_message(tmp_path: pathlib.Path) -> None:
    (tmp_path / "series").mkdir()
    proc = run_cli("segment", "--in", str(tmp_path / "series"), "--out",
                   str(tmp_path / "out"))
    assert proc.returncode == 3
    assert "segment is not implemented" in proc.stderr
    assert NOT_IMPLEMENTED_MESSAGE in proc.stderr
    assert not (tmp_path / "out").exists()


def test_errors_are_reported_without_traceback(tmp_path: pathlib.Path) -> None:
    proc = run_cli("bundle", "--in", str(tmp_path / "missing"), "--key",
                   str(tmp_path / "missing.key"), "--out", str(tmp_path / "out"))
    assert proc.returncode == 1
    assert proc.stderr.startswith("error:")
    assert "Traceback" not in proc.stderr


def test_console_script_is_installed() -> None:
    exe = pathlib.Path(sys.executable).parent / "starkpel-pipeline"
    if not exe.exists():
        pytest.skip("console script not installed in this environment")
    proc = subprocess.run([str(exe), "--version"], capture_output=True, text=True,
                          check=True, timeout=60)
    assert __version__ in proc.stdout


def test_reference_bundle_script(tmp_path: pathlib.Path) -> None:
    script = PIPELINE_DIR / "scripts" / "make_reference_bundle.sh"
    env = dict(os.environ, PYTHON=sys.executable, TMPDIR=str(tmp_path))
    proc = subprocess.run(["bash", str(script), str(tmp_path / "ref")], capture_output=True,
                          text=True, env=env, timeout=300)
    assert proc.returncode == 0, proc.stderr
    ref = tmp_path / "ref"
    assert sorted(p.name for p in ref.iterdir()) == ["bundle", "public_key.hex",
                                                     "public_key.json"]
    assert "STARKPEL_PIPELINE_BUNDLE=" in proc.stdout
    # The ephemeral key directory is gone and no private key was left anywhere.
    assert not list(tmp_path.glob("starkpel-refbundle.*"))
    assert not list(tmp_path.rglob("*.key"))
    proc = run_cli("verify", "--bundle", str(ref / "bundle"), "--pubkey",
                   str(ref / "public_key.hex"), check=True)
    assert proc.stdout.startswith("OK")
