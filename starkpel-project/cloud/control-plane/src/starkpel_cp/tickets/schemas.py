"""Request and response models of rehearsal tickets."""

from __future__ import annotations

from datetime import datetime
from typing import Literal

from pydantic import BaseModel, ConfigDict, Field

UUID = r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"
USER_ID = r"^[A-Za-z0-9][A-Za-z0-9._:|-]{0,127}$"


class SessionUser(BaseModel):
    model_config = ConfigDict(extra="forbid")

    user_id: str = Field(pattern=USER_ID)
    role: Literal["surgeon", "imaging_specialist", "case_engineer", "tenant_admin"]


class TicketCreate(BaseModel):
    model_config = ConfigDict(extra="forbid")

    device_id: str = Field(pattern=r"^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$")
    case_id: str = Field(pattern=UUID)
    authorized_users: list[SessionUser] = Field(min_length=1, max_length=16)
    not_before: datetime | None = Field(default=None, description="Start of validity; now when absent. "
                                        "Timezone-aware.")
    validity_s: int | None = Field(default=None, ge=60, description="Defaults to the tenant policy; at most "
                                   "the tenant maximum (RNF-45, provisional: 72 h and 7 days).")

    def model_post_init(self, _context: object) -> None:
        if self.not_before is not None and self.not_before.tzinfo is None:
            raise ValueError("not_before must carry a time zone")


class TicketRevoke(BaseModel):
    model_config = ConfigDict(extra="forbid")

    reason: Literal["issued_in_error", "user_change", "security", "other"] = "other"


class TicketOut(BaseModel):
    ticket_id: str
    device_id: str
    case_id: str
    case_version: int
    manifest_sha256: str
    authorized_users: list[dict[str, str]]
    not_before: datetime
    not_after: datetime
    issued_at: datetime
    issued_by: str
    status: Literal["pending", "valid", "expired", "revoked"]
    revoked_at: datetime | None
    revoke_reason: str | None
    key_id: str
    envelope: dict[str, str] = Field(description="Signed envelope exactly as sent to the device.")
    row_version: int


class TicketPage(BaseModel):
    items: list[TicketOut]
    next_cursor: str | None
