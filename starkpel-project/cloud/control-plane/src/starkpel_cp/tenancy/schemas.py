"""Request and response models of the tenancy module."""

from __future__ import annotations

from datetime import datetime
from typing import Literal

from pydantic import BaseModel, ConfigDict, Field, model_validator

from .models import MAX_TICKET_VALIDITY_S, Tenant

TOPIC_ID = r"^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$"


class TenantCreate(BaseModel):
    model_config = ConfigDict(extra="forbid")
    tenant_id: str = Field(pattern=TOPIC_ID, description="Safe MQTT topic level and path segment; immutable.")
    display_name: str = Field(min_length=1, max_length=120, description="Visible name; fictitious in test data.")


class TenantUpdate(BaseModel):
    model_config = ConfigDict(extra="forbid")
    display_name: str | None = Field(default=None, min_length=1, max_length=120)
    status: Literal["active", "suspended"] | None = None


class TenantPolicyUpdate(BaseModel):
    """Rehearsal-ticket validity (RNF-45; provisional design targets). Used by part B."""

    model_config = ConfigDict(extra="forbid")
    ticket_validity_default_s: int | None = Field(default=None, ge=60, le=MAX_TICKET_VALIDITY_S)
    ticket_validity_max_s: int | None = Field(default=None, ge=60, le=MAX_TICKET_VALIDITY_S)

    @model_validator(mode="after")
    def _not_empty(self) -> TenantPolicyUpdate:
        if self.ticket_validity_default_s is None and self.ticket_validity_max_s is None:
            raise ValueError("nothing to update")
        return self


class TenantOut(BaseModel):
    tenant_id: str
    display_name: str
    status: str
    ticket_validity_default_s: int
    ticket_validity_max_s: int
    created_at: datetime
    updated_at: datetime
    row_version: int

    @classmethod
    def of(cls, tenant: Tenant) -> TenantOut:
        return cls(tenant_id=tenant.tenant_id, display_name=tenant.display_name, status=tenant.status,
                   ticket_validity_default_s=tenant.ticket_validity_default_s,
                   ticket_validity_max_s=tenant.ticket_validity_max_s, created_at=tenant.created_at,
                   updated_at=tenant.updated_at, row_version=tenant.row_version)
