"""Create the control-plane bucket on the development S3 endpoint if it does not exist.

Runs once in the ``s3-init`` service of ``docker-compose.yml`` with the control-plane image (which
already contains boto3). Reads the same variables as the control plane:

- ``STARKPEL_CP_S3_BUCKET`` (required), ``STARKPEL_CP_S3_ENDPOINT_URL``, ``STARKPEL_CP_S3_REGION``;
- credentials through the standard chain of the AWS SDK (``AWS_ACCESS_KEY_ID``,
  ``AWS_SECRET_ACCESS_KEY``);
- ``CREATE_BUCKET_TIMEOUT_S`` (default 60): how long to wait for the endpoint to answer.

Exit status 0 when the bucket exists at the end, 1 otherwise. The control plane itself never
creates its bucket (``storage/s3.py`` only checks it in ``/readyz``).
"""

from __future__ import annotations

import logging
import os
import sys
import time
from collections.abc import Callable
from typing import Any

import boto3
from botocore.exceptions import BotoCoreError, ClientError

log = logging.getLogger("create_bucket")

_MISSING = {"404", "NoSuchBucket", "NotFound"}
_ALREADY_OURS = {"BucketAlreadyOwnedByYou"}
#: The only region where CreateBucket must not carry a LocationConstraint (S3 API rule).
_DEFAULT_REGION = "us-east-1"


class BucketError(RuntimeError):
    """The bucket could not be confirmed or created."""


def _code(exc: ClientError) -> str:
    return str(exc.response.get("Error", {}).get("Code", ""))


def ensure_bucket(
    client: Any,
    bucket: str,
    region: str | None,
    timeout_s: float,
    sleep: Callable[[float], None] = time.sleep,
    clock: Callable[[], float] = time.monotonic,
) -> bool:
    """Make sure ``bucket`` exists. Returns True if it was created, False if it already existed.

    Connection errors are retried until ``timeout_s`` elapses; any other refusal (for example
    ``403``) fails at once, because waiting would not change it.
    """
    deadline = clock() + timeout_s
    while True:
        try:
            client.head_bucket(Bucket=bucket)
            return False
        except ClientError as exc:
            if _code(exc) not in _MISSING:
                raise BucketError(f"the endpoint refused to check the bucket (code {_code(exc)!r})") from exc
            break
        except BotoCoreError as exc:
            if clock() >= deadline:
                raise BucketError("the S3 endpoint did not answer in time") from exc
            log.info("S3 endpoint not reachable yet; retrying")
            sleep(1.0)
    kwargs: dict[str, Any] = {"Bucket": bucket}
    if region and region != _DEFAULT_REGION:
        kwargs["CreateBucketConfiguration"] = {"LocationConstraint": region}
    try:
        client.create_bucket(**kwargs)
    except ClientError as exc:
        if _code(exc) in _ALREADY_OURS:
            return False
        raise BucketError(f"the endpoint refused to create the bucket (code {_code(exc)!r})") from exc
    return True


def main() -> int:
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s %(message)s")
    bucket = os.environ.get("STARKPEL_CP_S3_BUCKET", "")
    if not bucket:
        log.error("STARKPEL_CP_S3_BUCKET is not set")
        return 1
    region = os.environ.get("STARKPEL_CP_S3_REGION") or None
    endpoint = os.environ.get("STARKPEL_CP_S3_ENDPOINT_URL") or None
    timeout_s = float(os.environ.get("CREATE_BUCKET_TIMEOUT_S", "60"))
    client = boto3.client("s3", endpoint_url=endpoint, region_name=region)
    try:
        created = ensure_bucket(client, bucket, region, timeout_s)
    except BucketError as exc:
        log.error("%s", exc)
        return 1
    log.info("bucket %s %s", bucket, "created" if created else "already exists")
    return 0


if __name__ == "__main__":
    sys.exit(main())
