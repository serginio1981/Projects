"""The processes of the deployment, started with their real commands outside any container.

Reproduces the layout of the image in a temporary directory (``/app/alembic.ini``,
``/app/migrations``, ``/app/contracts/jsonschema``, ``/app/uvicorn-logging.json``, with
``STARKPEL_CP_CONTRACTS_DIR`` as the Dockerfile sets it) and runs, in the order of
``docker-compose.yml``: the moto S3 server (the ``s3`` service), ``create_bucket.py``
(``s3-init``), ``alembic upgrade head`` (``migrate``), the API with the image's uvicorn command,
and, when a Mosquitto binary is available, the broker with the development profile and the bridge.

Differences with the Compose stack, on purpose: SQLite instead of PostgreSQL (no PostgreSQL server
in the build environment), host processes instead of containers, ports chosen at run time.
Requires the control plane installed in the test environment and ``moto[server]``.
"""

from __future__ import annotations

import json
import os
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

import pytest

pytest.importorskip("starkpel_cp.main")
pytest.importorskip("uvicorn")
pytest.importorskip("flask", reason="moto[server] is needed for the S3 emulator process")

DEPLOY = Path(__file__).resolve().parents[1]
ROOT = DEPLOY.parent
CONTROL_PLANE = ROOT / "cloud" / "control-plane"
BIN = Path(sys.executable).parent
TIMEOUT_S = 30.0


def _free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def _wait_http(url: str, proc: subprocess.Popen[bytes], log: Path) -> None:
    deadline = time.monotonic() + TIMEOUT_S
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"process exited ({proc.returncode}):\n{log.read_text(errors='replace')}")
        try:
            with _open(url):
                return
        except (urllib.error.URLError, OSError):
            time.sleep(0.2)
    raise RuntimeError(f"{url} did not answer:\n{log.read_text(errors='replace')}")


def _open(url: str, token: str | None = None) -> object:
    if not url.startswith("http://127.0.0.1:"):
        raise ValueError("only loopback HTTP URLs built by this module")
    headers = {"Authorization": f"Bearer {token}"} if token else {}
    request = urllib.request.Request(url, headers=headers)  # noqa: S310 - scheme and host checked above
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))  # loopback only, never a proxy
    return opener.open(request, timeout=5)


def _get_json(url: str, token: str | None = None) -> tuple[int, dict]:
    try:
        with _open(url, token) as response:  # type: ignore[attr-defined]
            return response.status, json.loads(response.read())
    except urllib.error.HTTPError as exc:
        return exc.code, json.loads(exc.read() or b"{}")


class Processes:
    def __init__(self, root: Path) -> None:
        self.root = root
        self.running: list[subprocess.Popen[bytes]] = []

    def start(self, name: str, command: list[str], env: dict[str, str],
              cwd: Path) -> tuple[subprocess.Popen[bytes], Path]:
        log = self.root / f"{name}.log"
        with log.open("wb") as out:
            proc = subprocess.Popen(command, env=env, cwd=cwd, stdout=out, stderr=subprocess.STDOUT)
        self.running.append(proc)
        return proc, log

    def stop_all(self) -> None:
        for proc in reversed(self.running):
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    proc.kill()


def _image_layout(root: Path) -> Path:
    """The files the Dockerfile copies to /app, at the same relative places."""
    app = root / "app"
    app.mkdir()
    shutil.copy(CONTROL_PLANE / "alembic.ini", app / "alembic.ini")
    shutil.copytree(CONTROL_PLANE / "migrations", app / "migrations", ignore=shutil.ignore_patterns("__pycache__"))
    shutil.copytree(ROOT / "contracts" / "jsonschema", app / "contracts" / "jsonschema")
    shutil.copy(DEPLOY / "image" / "uvicorn-logging.json", app / "uvicorn-logging.json")
    return app


def _base_env(root: Path) -> dict[str, str]:
    """A clean environment: nothing of the machine's own credentials or proxies leaks in."""
    env = {"PATH": f"{BIN}{os.pathsep}{os.environ.get('PATH', '')}", "PYTHONDONTWRITEBYTECODE": "1",
           "PYTHONUNBUFFERED": "1", "HOME": str(root), "LANG": "C.UTF-8",
           "AWS_ACCESS_KEY_ID": "test-only", "AWS_SECRET_ACCESS_KEY": "test-only",
           "AWS_CONFIG_FILE": os.devnull, "AWS_SHARED_CREDENTIALS_FILE": os.devnull}
    return env


@dataclass
class Stack:
    root: Path
    app: Path
    env: dict[str, str]
    cp_env: dict[str, str]
    api_base: str
    api_log: Path
    identity: Path
    procs: Processes


ISSUER, AUDIENCE = "https://idp.example.invalid/realms/dev", "starkpel-control-plane"
IDENTITY_TOOL = DEPLOY / "compose" / "scripts" / "dev_identity.py"


@pytest.fixture(scope="module")
def stack(tmp_path_factory: pytest.TempPathFactory) -> Iterator[Stack]:
    """s3, s3-init, migrate and api, in the order and with the commands of docker-compose.yml."""
    root = tmp_path_factory.mktemp("stack")
    procs = Processes(root)
    try:
        app = _image_layout(root)
        env = _base_env(root)
        # s3: the moto server (the image's entry point is "moto_server -H 0.0.0.0", port 5000).
        s3_port = _free_port()
        s3, s3_log = procs.start("s3", [str(BIN / "moto_server"), "-H", "127.0.0.1", "-p", str(s3_port)], env, root)
        _wait_http(f"http://127.0.0.1:{s3_port}/moto-api/", s3, s3_log)  # the Compose health check URL
        # s3-init: the bucket script with the service's variables.
        s3_env = {"STARKPEL_CP_S3_BUCKET": "starkpel-dev", "STARKPEL_CP_S3_REGION": "us-east-1",
                  "STARKPEL_CP_S3_ENDPOINT_URL": f"http://127.0.0.1:{s3_port}"}
        init = subprocess.run([sys.executable, str(DEPLOY / "compose" / "scripts" / "create_bucket.py")],
                              env={**env, **s3_env, "CREATE_BUCKET_TIMEOUT_S": "10"},
                              capture_output=True, text=True, timeout=60, check=False)
        assert init.returncode == 0, init.stderr
        assert "bucket starkpel-dev created" in init.stderr
        # migrate: alembic with the image's command, from the image's working directory.
        database_url = f"sqlite:///{root / 'cp.db'}"
        migrate = subprocess.run(["alembic", "-c", str(app / "alembic.ini"), "upgrade", "head"],
                                 env={**env, "STARKPEL_CP_DATABASE_URL": database_url}, cwd=app,
                                 capture_output=True, text=True, timeout=120, check=False)
        assert migrate.returncode == 0, migrate.stderr
        # api: the development identity of compose/scripts/dev_identity.py, then the image's command.
        identity = root / "local"
        assert subprocess.run([sys.executable, str(IDENTITY_TOOL), "--dir", str(identity), "init"], env=env,
                              capture_output=True, timeout=60, check=False).returncode == 0
        cp_env = {**env, **s3_env, "STARKPEL_CP_DATABASE_URL": database_url, "STARKPEL_CP_JWT_ISSUER": ISSUER,
                  "STARKPEL_CP_JWT_AUDIENCE": AUDIENCE, "STARKPEL_CP_JWT_JWKS_FILE": str(identity / "jwks.json"),
                  "STARKPEL_CP_STORAGE_BACKEND": "s3", "STARKPEL_CP_CONTRACTS_DIR": str(app / "contracts")}
        api_port = _free_port()
        api_command = ["uvicorn", "--factory", "starkpel_cp.main:create_app", "--host", "127.0.0.1", "--port",
                       str(api_port), "--no-access-log", "--no-server-header", "--log-config",
                       str(app / "uvicorn-logging.json")]
        api, api_log = procs.start("api", api_command,
                                   {**cp_env, "STARKPEL_CP_KEY_PROVIDER_LOCAL_DIR": str(root / "keys" / "provider")},
                                   app)
        api_base = f"http://127.0.0.1:{api_port}"
        _wait_http(f"{api_base}/healthz", api, api_log)
        yield Stack(root, app, env, cp_env, api_base, api_log, identity, procs)
    finally:
        procs.stop_all()


def test_api_serves_with_the_image_command_and_logging(stack: Stack) -> None:
    assert oct((stack.identity / "dev-idp-key.pem").stat().st_mode & 0o777) == "0o600"
    assert _get_json(f"{stack.api_base}/readyz") == (200, {"status": "ready"})  # database and S3 bucket answer
    token = subprocess.run([sys.executable, str(IDENTITY_TOOL), "--dir", str(stack.identity), "token", "--issuer",
                            ISSUER, "--audience", AUDIENCE, "--sub", "dev-platform-admin", "--roles", "platform_admin"],
                           env=stack.env, capture_output=True, text=True, timeout=60, check=True).stdout.strip()
    status, body = _get_json(f"{stack.api_base}/api/v1/tenants", token)
    assert status == 200, body
    assert _get_json(f"{stack.api_base}/api/v1/tenants")[0] == 401
    keys_dir = stack.root / "keys" / "provider"
    assert oct(keys_dir.stat().st_mode & 0o777) == "0o700"  # the platform key is created at start
    log_text = stack.api_log.read_text(errors="replace")
    assert "INFO starkpel_cp.access GET /readyz 200" in log_text  # the log configuration of the image works
    assert "uvicorn.access" not in log_text


def test_bridge_runs_without_key_provider_on_the_dev_broker(stack: Stack) -> None:
    raw = os.environ.get("STARKPEL_MOSQUITTO_CMD")
    if not raw:
        pytest.skip("no Mosquitto binary: set STARKPEL_MOSQUITTO_CMD")
    mqtt_port = _free_port()
    conf_text = (DEPLOY / "compose" / "mosquitto" / "dev" / "mosquitto.conf").read_text()
    # Directly under the system temporary directory: the broker, started as root, reads its files
    # after dropping to an unprivileged user (as in test_broker_acl.py).
    mqtt_dir = Path(tempfile.mkdtemp(prefix="starkpel-dev-mqtt-"))
    try:
        (mqtt_dir / "data").mkdir()
        conf = mqtt_dir / "mosquitto.conf"
        conf.write_text(conf_text.replace("listener 1883", f"listener {mqtt_port} 127.0.0.1")
                        .replace("/mosquitto/data/", f"{mqtt_dir}/data/"))
        if os.geteuid() == 0:
            for path in (mqtt_dir, mqtt_dir / "data", conf):
                os.chown(path, 65534, 65534)
        broker, broker_log = stack.procs.start("mqtt", [*shlex.split(raw), "-c", str(conf)], stack.env, stack.root)
        deadline = time.monotonic() + TIMEOUT_S
        while True:
            with socket.socket() as probe:
                if probe.connect_ex(("127.0.0.1", mqtt_port)) == 0:
                    break
            assert broker.poll() is None and time.monotonic() < deadline, broker_log.read_text(errors="replace")
            time.sleep(0.1)
        bridge_env = {**stack.cp_env, "STARKPEL_CP_MQTT_HOST": "127.0.0.1", "STARKPEL_CP_MQTT_PORT": str(mqtt_port),
                      "STARKPEL_CP_BRIDGE_MAINTENANCE_S": "0.5"}
        bridge, bridge_log = stack.procs.start("bridge", ["python", "-m", "starkpel_cp.bridge"], bridge_env, stack.app)
        deadline = time.monotonic() + TIMEOUT_S
        while "MQTT bridge connected" not in bridge_log.read_text(errors="replace"):
            assert bridge.poll() is None and time.monotonic() < deadline, bridge_log.read_text(errors="replace")
            time.sleep(0.2)
        time.sleep(2.0)  # a few maintenance cycles without a key provider
        bridge.send_signal(signal.SIGTERM)
        assert bridge.wait(timeout=45) == 0
        text = bridge_log.read_text(errors="replace")
        assert "Traceback" not in text and "refused" not in text and " ERROR " not in text, text
    finally:
        shutil.rmtree(mqtt_dir, ignore_errors=True)
