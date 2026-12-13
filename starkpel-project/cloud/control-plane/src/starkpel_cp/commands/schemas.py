"""Request and response models of device commands."""

from __future__ import annotations

from datetime import datetime
from typing import Any, Literal

from pydantic import BaseModel, ConfigDict, Field

CommandName = Literal["ping", "sync_cases", "run_self_test", "collect_diagnostics", "start_ota"]
CommandStatus = Literal["pending", "accepted", "rejected", "succeeded", "failed", "expired", "no_response",
                        "cancelled"]


class CommandCreate(BaseModel):
    model_config = ConfigDict(extra="forbid")

    name: CommandName
    params: dict[str, Any] = Field(default_factory=dict, description=(
        "Parameters of the contract (command-request), except start_ota, which takes "
        "{\"release_id\": <uuid>}: the control plane replaces it with the signed manifest."))
    ttl_s: int | None = Field(default=None, ge=10, description="Time to expiry; default and maximum come from "
                              "the configuration (provisional: 300 s and 86400 s).")


class CommandOut(BaseModel):
    cmd_id: str
    device_id: str
    name: CommandName
    params: dict[str, Any]
    issued_at: datetime
    expires_at: datetime
    issued_by: str
    status: CommandStatus
    detail: dict[str, Any] | None
    accepted_at: datetime | None
    finished_at: datetime | None


class CommandPage(BaseModel):
    items: list[CommandOut]
    next_cursor: str | None
