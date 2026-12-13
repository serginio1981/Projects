"""Uniform errors: RFC 9457 problem details (``application/problem+json``).

Every error response has ``type`` (``urn:starkpel:problem:<code>``), ``title``, ``status``,
``code`` (stable, machine readable), optionally ``detail`` and extension members. Error bodies
never echo request values: they may contain free text written by a person.
"""

from __future__ import annotations

from typing import Any

from fastapi.responses import JSONResponse

PROBLEM_MEDIA_TYPE = "application/problem+json"


class ApiProblem(Exception):  # noqa: N818 - a problem+json answer, not only an error
    """An error that maps to one problem-details response."""

    def __init__(
        self,
        status: int,
        code: str,
        title: str,
        detail: str | None = None,
        *,
        headers: dict[str, str] | None = None,
        **extensions: Any,
    ) -> None:
        super().__init__(f"{status} {code}: {detail or title}")
        self.status = status
        self.code = code
        self.title = title
        self.detail = detail
        self.headers = headers or {}
        self.extensions = extensions

    def body(self) -> dict[str, Any]:
        doc: dict[str, Any] = {
            "type": f"urn:starkpel:problem:{self.code}",
            "title": self.title,
            "status": self.status,
            "code": self.code,
        }
        if self.detail:
            doc["detail"] = self.detail
        doc.update(self.extensions)
        return doc

    def response(self, request_id: str | None = None) -> JSONResponse:
        body = self.body()
        if request_id:
            body["request_id"] = request_id
        return JSONResponse(body, status_code=self.status, headers=self.headers, media_type=PROBLEM_MEDIA_TYPE)


# --- constructors used across modules --------------------------------------------------------


def unauthorized(code: str, detail: str) -> ApiProblem:
    return ApiProblem(401, code, "Unauthorized", detail, headers={"WWW-Authenticate": "Bearer"})


def forbidden(detail: str = "the roles of the caller do not allow this operation") -> ApiProblem:
    return ApiProblem(403, "forbidden", "Forbidden", detail)


def not_found(resource: str) -> ApiProblem:
    # Same answer whether the resource does not exist or belongs to another tenant.
    return ApiProblem(404, "not_found", "Not Found", f"{resource} not found")


def conflict(code: str, detail: str, **extensions: Any) -> ApiProblem:
    return ApiProblem(409, code, "Conflict", detail, **extensions)


def invalid_transition(action: str, current_state: str) -> ApiProblem:
    return ApiProblem(
        409,
        "invalid_transition",
        "Conflict",
        f"'{action}' is not allowed while the case is '{current_state}'",
        current_state=current_state,
    )


def unprocessable(code: str, detail: str, **extensions: Any) -> ApiProblem:
    return ApiProblem(422, code, "Unprocessable Content", detail, **extensions)


def bad_request(code: str, detail: str) -> ApiProblem:
    return ApiProblem(400, code, "Bad Request", detail)


def precondition_required() -> ApiProblem:
    return ApiProblem(428, "precondition_required", "Precondition Required", "this write needs an If-Match header")


def precondition_failed() -> ApiProblem:
    return ApiProblem(
        412,
        "precondition_failed",
        "Precondition Failed",
        "the resource changed since it was read; read it again and decide again",
    )


def payload_too_large(code: str, detail: str) -> ApiProblem:
    return ApiProblem(413, code, "Content Too Large", detail)
