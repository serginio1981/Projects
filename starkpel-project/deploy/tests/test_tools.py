"""Checks that need external command-line tools; each test is skipped, with the reason, without them.

- ``kustomize build`` of the base and of every overlay, then strict schema validation of the
  rendered manifests with ``kubernetes-validate`` (offline schemas; unknown fields are errors).
  ``kustomize`` comes from ``STARKPEL_KUSTOMIZE`` or PATH.
- ``docker compose config`` of the development stack and of the hardened profile, with an
  environment file of dummy values (it parses, merges and validates without a Docker daemon).
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

DEPLOY = Path(__file__).resolve().parents[1]
K8S = DEPLOY / "k8s"
COMPOSE = DEPLOY / "compose"
KUBERNETES_VERSIONS = ["1.30.0", "1.33.0", "1.37.0"]

KUSTOMIZE = os.environ.get("STARKPEL_KUSTOMIZE") or shutil.which("kustomize")
VALIDATE = shutil.which("kubernetes-validate") or (
    str(Path(sys.executable).parent / "kubernetes-validate")
    if (Path(sys.executable).parent / "kubernetes-validate").exists() else None)
DOCKER = shutil.which("docker")


def _compose_available() -> bool:
    if DOCKER is None:
        return False
    return subprocess.run([DOCKER, "compose", "version"], capture_output=True, timeout=60, check=False).returncode == 0


KUSTOMIZATIONS = [K8S / "base", *sorted(p for p in (K8S / "overlays").iterdir() if p.is_dir())]


@pytest.mark.skipif(KUSTOMIZE is None, reason="kustomize not found (STARKPEL_KUSTOMIZE or PATH)")
@pytest.mark.skipif(VALIDATE is None, reason="kubernetes-validate not installed")
@pytest.mark.parametrize("directory", KUSTOMIZATIONS, ids=lambda p: str(p.relative_to(K8S)))
def test_kustomize_build_validates_strictly(directory: Path, tmp_path: Path) -> None:
    built = subprocess.run([KUSTOMIZE, "build", str(directory)], capture_output=True, text=True, timeout=120,
                           check=False)
    assert built.returncode == 0, built.stderr
    rendered = tmp_path / "rendered.yaml"
    rendered.write_text(built.stdout, encoding="utf-8")
    documents = built.stdout.count("\nkind: ") + built.stdout.startswith("kind: ")
    assert documents >= 15
    for version in KUBERNETES_VERSIONS:
        result = subprocess.run([VALIDATE, "--strict", "-k", version, str(rendered)], capture_output=True,
                                text=True, timeout=300, check=False)
        assert result.returncode == 0, result.stdout + result.stderr
        assert result.stdout.count(" passed for resource ") == documents


@pytest.mark.skipif(VALIDATE is None, reason="kubernetes-validate not installed")
def test_strict_validation_rejects_an_unknown_field(tmp_path: Path) -> None:
    """Negative control: the validator used above does reject a misspelt field."""
    bad = tmp_path / "bad.yaml"
    bad.write_text("apiVersion: v1\nkind: Service\nmetadata:\n  name: x\nspec:\n  selectr: {}\n", encoding="utf-8")
    result = subprocess.run([VALIDATE, "--strict", "-k", KUBERNETES_VERSIONS[-1], str(bad)], capture_output=True,
                            text=True, timeout=120, check=False)
    assert result.returncode != 0


def _dummy_env(path: Path) -> None:
    lines = []
    for line in (COMPOSE / ".env.example").read_text(encoding="utf-8").splitlines():
        if line.endswith("=") and not line.startswith("#"):
            line += "dummy-value-for-validation"
        lines.append(line)
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


@pytest.mark.skipif(not _compose_available(), reason="docker compose plugin not available")
@pytest.mark.parametrize("files", [["docker-compose.yml"], ["docker-compose.yml", "docker-compose.hardened.yml"]],
                         ids=["dev", "hardened"])
def test_docker_compose_config(files: list[str], tmp_path: Path) -> None:
    env_file = tmp_path / "validation.env"
    _dummy_env(env_file)
    command = [DOCKER, "compose", "--env-file", str(env_file)]
    for name in files:
        command += ["-f", name]
    clean_env = {"PATH": os.environ.get("PATH", ""), "HOME": str(tmp_path)}  # no variable of the machine leaks in
    result = subprocess.run([*command, "config", "-q"], cwd=COMPOSE, env=clean_env, capture_output=True, text=True,
                            timeout=120, check=False)
    assert result.returncode == 0, result.stderr


@pytest.mark.skipif(not _compose_available(), reason="docker compose plugin not available")
def test_docker_compose_refuses_empty_required_values(tmp_path: Path) -> None:
    """With the example file as is (empty secrets), Compose must refuse to render the stack."""
    clean_env = {"PATH": os.environ.get("PATH", ""), "HOME": str(tmp_path)}
    result = subprocess.run([DOCKER, "compose", "--env-file", str(COMPOSE / ".env.example"), "-f",
                             "docker-compose.yml", "config", "-q"], cwd=COMPOSE, env=clean_env,
                            capture_output=True, text=True, timeout=120, check=False)
    assert result.returncode != 0
    assert "POSTGRES_PASSWORD" in result.stderr
