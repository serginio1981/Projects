"""Cursor pagination. The cursor is opaque to clients (base64url of a small JSON object) and bound
to the list it came from; a malformed or foreign cursor is a 400."""

from __future__ import annotations

import json
from typing import Annotated

from fastapi import Query
from pydantic import BaseModel

from ..crypto import Base64UrlError, b64url_decode_strict, b64url_encode
from ..errors import bad_request

MAX_LIMIT = 200


class PageParams(BaseModel):
    limit: int
    cursor: str | None


def page_params(
    limit: Annotated[int, Query(ge=1, le=MAX_LIMIT, description="Maximum number of items.")] = 50,
    cursor: Annotated[str | None, Query(max_length=256, description="Opaque cursor of the previous page.")] = None,
) -> PageParams:
    return PageParams(limit=limit, cursor=cursor)


def encode_cursor(kind: str, after: int | None) -> str | None:
    if after is None:
        return None
    return b64url_encode(json.dumps({"k": kind, "a": after}, separators=(",", ":")).encode("ascii"))


def decode_cursor(kind: str, cursor: str | None) -> int | None:
    if cursor is None:
        return None
    try:
        value = json.loads(b64url_decode_strict(cursor))
    except (Base64UrlError, ValueError) as exc:
        raise bad_request("invalid_cursor", "malformed cursor") from exc
    after = value.get("a") if isinstance(value, dict) else None
    if not isinstance(value, dict) or value.get("k") != kind or type(after) is not int or after < 0:
        raise bad_request("invalid_cursor", "the cursor does not belong to this list")
    return after
