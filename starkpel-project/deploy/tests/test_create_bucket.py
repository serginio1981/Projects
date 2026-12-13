"""``compose/scripts/create_bucket.py`` against the in-process S3 emulator of moto (no network).

The fake credentials below are set so that no credential of the machine running the tests is ever
used by the SDK.
"""

from __future__ import annotations

import importlib.util
import os
import socket
import subprocess
import sys
from pathlib import Path
from types import ModuleType

import pytest

boto3 = pytest.importorskip("boto3")
moto = pytest.importorskip("moto")

SCRIPT = Path(__file__).resolve().parents[1] / "compose" / "scripts" / "create_bucket.py"


def _load() -> ModuleType:
    spec = importlib.util.spec_from_file_location("create_bucket", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


create_bucket = _load()


@pytest.fixture(autouse=True)
def fake_credentials(monkeypatch: pytest.MonkeyPatch) -> None:
    for name in ("AWS_PROFILE", "AWS_SESSION_TOKEN", "AWS_DEFAULT_REGION"):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setenv("AWS_ACCESS_KEY_ID", "test-only")
    monkeypatch.setenv("AWS_SECRET_ACCESS_KEY", "test-only")
    monkeypatch.setenv("AWS_CONFIG_FILE", os.devnull)
    monkeypatch.setenv("AWS_SHARED_CREDENTIALS_FILE", os.devnull)


@pytest.mark.parametrize("region", ["us-east-1", "eu-west-1"])
def test_creates_then_finds_the_bucket(region: str) -> None:
    with moto.mock_aws():
        client = boto3.client("s3", region_name=region)
        assert create_bucket.ensure_bucket(client, "starkpel-dev", region, timeout_s=1) is True
        assert create_bucket.ensure_bucket(client, "starkpel-dev", region, timeout_s=1) is False
        names = [b["Name"] for b in client.list_buckets()["Buckets"]]
        assert names == ["starkpel-dev"]
        if region != "us-east-1":
            assert client.get_bucket_location(Bucket="starkpel-dev")["LocationConstraint"] == region


def _closed_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def test_unreachable_endpoint_is_retried_until_the_deadline() -> None:
    from botocore.config import Config

    client = boto3.client("s3", region_name="us-east-1", endpoint_url=f"http://127.0.0.1:{_closed_port()}",
                          config=Config(retries={"max_attempts": 1}, connect_timeout=0.2, read_timeout=0.2))
    now = [0.0]
    sleeps: list[float] = []

    def fake_sleep(seconds: float) -> None:
        sleeps.append(seconds)
        now[0] += seconds

    with pytest.raises(create_bucket.BucketError, match="did not answer"):
        create_bucket.ensure_bucket(client, "starkpel-dev", "us-east-1", timeout_s=3,
                                    sleep=fake_sleep, clock=lambda: now[0])
    assert sleeps == [1.0, 1.0, 1.0]


def test_refusal_other_than_missing_fails_at_once() -> None:
    from botocore.exceptions import ClientError

    class Refusing:
        def head_bucket(self, **_kwargs: object) -> None:
            raise ClientError({"Error": {"Code": "403", "Message": "Forbidden"}}, "HeadBucket")

    with pytest.raises(create_bucket.BucketError, match="'403'"):
        create_bucket.ensure_bucket(Refusing(), "starkpel-dev", None, timeout_s=60, sleep=pytest.fail)


def test_main_without_bucket_name_fails() -> None:
    env = {k: v for k, v in os.environ.items() if not k.startswith("STARKPEL_CP_")}
    result = subprocess.run([sys.executable, str(SCRIPT)], env=env, capture_output=True, text=True, timeout=60,
                            check=False)
    assert result.returncode == 1
    assert "STARKPEL_CP_S3_BUCKET is not set" in result.stderr
