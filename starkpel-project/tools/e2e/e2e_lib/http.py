"""Minimal HTTP client on ``urllib`` for the control-plane API."""

from __future__ import annotations

import json
import urllib.error
import urllib.request
from dataclasses import dataclass
from typing import Any


@dataclass
class Response:
    status: int
    headers: dict[str, str]
    body: bytes

    def json(self) -> Any:
        return json.loads(self.body) if self.body else None

    @property
    def etag(self) -> str | None:
        return self.headers.get("etag")

    def short(self) -> str:
        return self.body[:600].decode("utf-8", errors="replace")


class ApiError(RuntimeError):
    def __init__(self, method: str, path: str, response: Response, expected: tuple[int, ...]) -> None:
        super().__init__(f"{method} {path}: HTTP {response.status} (expected {expected}): {response.short()}")
        self.response = response


#: Loopback only: never route the demonstration's requests through a proxy from the environment
#: (``HTTP_PROXY`` without a matching ``NO_PROXY`` would send them elsewhere).
_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


class Api:
    """JSON client bound to one base URL (``http://127.0.0.1:<port>``)."""

    def __init__(self, base_url: str, timeout_s: float = 30.0) -> None:
        self.base_url = base_url.rstrip("/")
        self.timeout_s = timeout_s

    def request(self, method: str, path: str, *, token: str | None = None, json_body: Any = None,
                body: bytes | None = None, content_type: str | None = None, headers: dict[str, str] | None = None,
                expect: tuple[int, ...] | None = (200, 201, 202, 204)) -> Response:
        data = body
        all_headers = {"accept": "application/json"}
        if json_body is not None:
            data = json.dumps(json_body).encode("utf-8")
            all_headers["content-type"] = "application/json"
        if content_type:
            all_headers["content-type"] = content_type
        if token:
            all_headers["authorization"] = f"Bearer {token}"
        if headers:
            all_headers.update(headers)
        req = urllib.request.Request(self.base_url + path, data=data, method=method, headers=all_headers)
        try:
            with _OPENER.open(req, timeout=self.timeout_s) as resp:
                response = Response(resp.status, {k.lower(): v for k, v in resp.headers.items()}, resp.read())
        except urllib.error.HTTPError as err:
            response = Response(err.code, {k.lower(): v for k, v in err.headers.items()}, err.read())
        if expect is not None and response.status not in expect:
            raise ApiError(method, path, response, expect)
        return response

    def get(self, path: str, token: str, **kw: Any) -> Any:
        return self.request("GET", path, token=token, **kw).json()

    def post(self, path: str, token: str, payload: Any, **kw: Any) -> Response:
        return self.request("POST", path, token=token, json_body=payload, **kw)
