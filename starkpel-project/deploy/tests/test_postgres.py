"""The migration command and the API against a real PostgreSQL server (the Compose and Kubernetes
database), started from local binaries in a temporary directory.

``STARKPEL_POSTGRES_BIN`` names a directory with ``initdb`` and ``postgres``; without it the module
is skipped. ``STARKPEL_POSTGRES_LIB_PATH`` (optional) names extra shared-library directories the
binaries need. deploy/README.md says which binaries were used in the build environment. PostgreSQL
refuses to run as root: when the tests run as root, the server runs as ``nobody`` from a copy of
the binaries under the system temporary directory.
"""

from __future__ import annotations

import importlib.util
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from collections.abc import Iterator
from pathlib import Path

import pytest

BIN = os.environ.get("STARKPEL_POSTGRES_BIN")
pytestmark = pytest.mark.skipif(not BIN, reason="no PostgreSQL binaries: set STARKPEL_POSTGRES_BIN")
pytest.importorskip("psycopg")
pytest.importorskip("starkpel_cp.main")

DEPLOY = Path(__file__).resolve().parents[1]
CONTROL_PLANE = DEPLOY.parent / "cloud" / "control-plane"
IDENTITY_TOOL = DEPLOY / "compose" / "scripts" / "dev_identity.py"
NOBODY = 65534


def _free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


@pytest.fixture(scope="module")
def database_url() -> Iterator[str]:
    assert BIN is not None
    root = Path(tempfile.mkdtemp(prefix="starkpel-pg-"))
    server: subprocess.Popen[bytes] | None = None
    try:
        server, port = _start_server(Path(BIN).resolve().parent, root)
        yield f"postgresql+psycopg://starkpel@127.0.0.1:{port}/postgres"
    finally:
        if server is not None:
            server.send_signal(signal.SIGINT)  # "fast" shutdown: the app's pooled connections may still be open
            try:
                server.wait(timeout=30)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait(timeout=30)
        shutil.rmtree(root, ignore_errors=True)


def _start_server(install: Path, root: Path) -> tuple[subprocess.Popen[bytes], int]:
    """initdb and postgres from ``install`` (bin/, lib/, share/), data and log under ``root``."""
    import psycopg

    as_root = os.geteuid() == 0
    libs = [Path(p) for p in os.environ.get("STARKPEL_POSTGRES_LIB_PATH", "").split(os.pathsep) if p]
    if as_root:
        shutil.copytree(install, root / "pginstall", symlinks=True)
        install = root / "pginstall"
        for index, lib in enumerate(libs):
            shutil.copytree(lib, root / f"lib{index}", symlinks=True)
        libs = [root / f"lib{index}" for index in range(len(libs))]
        root.chmod(0o755)
    env = {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "LD_LIBRARY_PATH": os.pathsep.join(str(lib) for lib in libs)}
    data = root / "data"
    data.mkdir()
    if as_root:
        os.chown(data, NOBODY, NOBODY)
    user = {"user": NOBODY, "group": NOBODY} if as_root else {}
    port = _free_port()
    subprocess.run([str(install / "bin" / "initdb"), "-D", str(data), "-U", "starkpel", "--auth=trust",
                    "--encoding=UTF8", "--no-instructions"], check=True, capture_output=True, timeout=120, env=env,
                   **user)
    log_path = root / "postgres.log"
    with log_path.open("wb") as log:
        server = subprocess.Popen([str(install / "bin" / "postgres"), "-D", str(data), "-p", str(port),
                                   "-h", "127.0.0.1", "-k", str(data)],
                                  stdout=log, stderr=subprocess.STDOUT, env=env, **user)
    deadline = time.monotonic() + 30
    while True:
        try:
            psycopg.connect(f"host=127.0.0.1 port={port} user=starkpel dbname=postgres", connect_timeout=1).close()
            return server, port
        except psycopg.OperationalError:
            if server.poll() is not None or time.monotonic() > deadline:
                server.kill()
                server.wait(timeout=30)
                raise AssertionError(log_path.read_text()) from None
            time.sleep(0.2)


def _alembic(database_url: str, *args: str) -> subprocess.CompletedProcess[str]:
    env = {"PATH": f"{Path(sys.executable).parent}{os.pathsep}{os.environ.get('PATH', '')}",
           "STARKPEL_CP_DATABASE_URL": database_url, "PYTHONDONTWRITEBYTECODE": "1"}
    return subprocess.run(["alembic", "-c", str(CONTROL_PLANE / "alembic.ini"), *args], env=env, cwd=CONTROL_PLANE,
                          capture_output=True, text=True, timeout=300, check=False)


def test_migrations_upgrade_downgrade_upgrade(database_url: str) -> None:
    for args in (("upgrade", "head"), ("downgrade", "base"), ("upgrade", "head")):
        result = _alembic(database_url, *args)
        assert result.returncode == 0, result.stderr
    current = _alembic(database_url, "current")
    assert current.returncode == 0 and "(head)" in current.stdout, current.stdout + current.stderr


def test_schema_matches_the_models_after_migration(database_url: str) -> None:
    """``alembic check`` compares the migrated schema with the SQLAlchemy models."""
    assert _alembic(database_url, "upgrade", "head").returncode == 0
    result = _alembic(database_url, "check")
    assert result.returncode == 0, result.stdout + result.stderr
    assert "No new upgrade operations detected" in result.stdout + result.stderr


def test_api_reads_and_writes_on_the_migrated_database(database_url: str, tmp_path: Path) -> None:
    """The API on the migrated schema: readiness (``SELECT 1``), a create, a duplicate and a list."""
    from fastapi.testclient import TestClient
    from starkpel_cp.config import Settings
    from starkpel_cp.main import create_app

    assert _alembic(database_url, "upgrade", "head").returncode == 0
    spec = importlib.util.spec_from_file_location("dev_identity", IDENTITY_TOOL)
    assert spec is not None and spec.loader is not None
    identity = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(identity)
    identity.init(tmp_path / "identity")
    issuer, audience = "https://idp.test.invalid", "starkpel-control-plane"
    for name in ("store", "tmp"):
        (tmp_path / name).mkdir()
    settings = Settings(database_url=database_url, jwt_issuer=issuer, jwt_audience=audience,
                        jwt_jwks_file=tmp_path / "identity" / "jwks.json", storage_backend="local",
                        storage_local_root=tmp_path / "store", temp_dir=tmp_path / "tmp",
                        key_provider_local_dir=tmp_path / "keys")
    token = identity.token(tmp_path / "identity", issuer, audience, "ops-1", ["platform_admin"], None, 600)
    headers = {"Authorization": f"Bearer {token}"}
    with TestClient(create_app(settings)) as client:
        assert client.get("/readyz").status_code == 200
        body = {"tenant_id": "pg-demo", "display_name": "Fictitious hospital"}
        assert client.post("/api/v1/tenants", json=body, headers=headers).status_code == 201
        assert client.post("/api/v1/tenants", json=body, headers=headers).status_code == 409
        listed = client.get("/api/v1/tenants", headers=headers)
        assert listed.status_code == 200
        assert "pg-demo" in [item["tenant_id"] for item in listed.json()["items"]]
