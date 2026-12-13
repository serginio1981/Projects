"""Configuration from environment variables (prefix ``STARKPEL_CP_``).

No secret has a default value. Every numeric limit is a provisional design target, not a measured
or validated value.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Literal

from pydantic import Field, field_validator, model_validator
from pydantic_settings import BaseSettings, SettingsConfigDict

#: Asymmetric JWS algorithms the verifier may be configured with. ``none`` and the HMAC family are
#: never accepted: a symmetric algorithm would let anyone holding the (public) verification key
#: forge tokens.
ASYMMETRIC_JWT_ALGORITHMS: frozenset[str] = frozenset(
    {"RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256", "ES384", "ES512", "EdDSA"}
)


def _default_contracts_dir() -> Path:
    # src/starkpel_cp/config.py -> control-plane/src/starkpel_cp -> ... -> starkpel-project/contracts
    return Path(__file__).resolve().parents[4] / "contracts"


class Settings(BaseSettings):
    """Runtime settings. Instances are immutable."""

    model_config = SettingsConfigDict(env_prefix="STARKPEL_CP_", extra="forbid", frozen=True)

    # --- database -------------------------------------------------------------------------
    database_url: str = Field(description="SQLAlchemy URL. SQLite for tests and development, PostgreSQL in production.")
    database_echo: bool = False

    # --- authentication of people (identity provider) -------------------------------------
    jwt_issuer: str = Field(min_length=1)
    jwt_audience: str = Field(min_length=1)
    jwt_jwks: str | None = Field(
        default=None, description="JWKS (JSON text) with the public keys of the identity provider."
    )
    jwt_jwks_file: Path | None = None
    jwt_algorithms: tuple[str, ...] = ("ES256", "RS256", "EdDSA")
    jwt_leeway_s: int = Field(default=30, ge=0, le=300)

    # --- authentication of tables (device tokens; issued by part B of the control plane) --
    device_token_issuer: str | None = None
    device_token_audience: str | None = None
    device_token_jwks: str | None = None
    device_token_jwks_file: Path | None = None

    # --- object storage -------------------------------------------------------------------
    storage_backend: Literal["local", "s3"] = "local"
    storage_local_root: Path | None = None
    s3_bucket: str | None = None
    s3_prefix: str = ""
    s3_endpoint_url: str | None = None
    s3_region: str | None = None

    # --- contracts ------------------------------------------------------------------------
    contracts_dir: Path = Field(default_factory=_default_contracts_dir)

    # --- bundle upload limits (provisional design targets) ---------------------------------
    bundle_max_upload_bytes: int = Field(default=256 * 1024 * 1024, ge=1024)
    bundle_max_entries: int = Field(default=300, ge=3, le=10_000)
    bundle_max_manifest_bytes: int = Field(default=4 * 1024 * 1024, ge=1024)
    temp_dir: Path | None = Field(default=None, description="Directory for upload staging; system default if unset.")

    # --- JSON request bodies --------------------------------------------------------------
    json_body_max_bytes: int = Field(default=256 * 1024, ge=1024)

    # --- user directory -------------------------------------------------------------------
    user_ref_refresh_s: int = Field(
        default=300, ge=0, description="Minimum seconds between two refreshes of a user reference."
    )

    # --- part B: key provider (tenant device CAs, ticket keys, device-token key, OTA key) -----
    key_provider_backend: Literal["local"] = "local"
    key_provider_local_dir: Path | None = Field(
        default=None, description="Development key provider: directory of private keys (mode 0600). Unset: the "
                                  "features that sign (enrollment, tickets, device tokens, OTA) answer 503.")

    # --- part B: devices (all durations are provisional design targets) ------------------------
    device_access_token_issuer: str = "urn:starkpel:control-plane:device-token"  # noqa: S105 - an issuer URN
    device_access_token_audience: str = "urn:starkpel:control-plane:device-api"  # noqa: S105 - an audience URN
    device_access_token_ttl_s: int = Field(default=600, ge=60, le=3600)
    device_assertion_audience: str = "urn:starkpel:control-plane:device-token-endpoint"
    device_assertion_max_lifetime_s: int = Field(default=120, ge=10, le=600)
    device_certificate_validity_days: int = Field(default=180, ge=1, le=825)
    device_ca_validity_days: int = Field(default=3650, ge=30, le=7300)
    enrollment_token_ttl_s: int = Field(default=24 * 3600, ge=60, le=7 * 24 * 3600)

    # --- part B: commands, sessions, telemetry and alerts (provisional design targets) ---------
    command_default_ttl_s: int = Field(default=300, ge=10, le=86400)
    command_max_ttl_s: int = Field(default=86400, ge=10, le=7 * 86400)
    command_no_response_grace_s: int = Field(default=60, ge=0, le=3600)
    session_log_max_bytes: int = Field(default=64 * 1024 * 1024, ge=1024)
    latency_target_p95_us: int = Field(default=10_000, ge=1, description="Provisional design target of the "
                                       "ingress_to_frame_emit p95 used by the latency alert.")
    latency_alert_windows: int = Field(default=3, ge=1, le=100)
    presence_alert_after_s: int = Field(default=15 * 60, ge=1)
    peripheral_alert_after_s: int = Field(default=60, ge=1)

    # --- part B: MQTT bridge -------------------------------------------------------------------
    mqtt_host: str = "127.0.0.1"
    mqtt_port: int = Field(default=1883, ge=1, le=65535)
    mqtt_client_id: str = "starkpel-cp-bridge"
    mqtt_keepalive_s: int = Field(default=30, ge=5, le=3600)
    mqtt_tls_ca_file: Path | None = None
    mqtt_tls_cert_file: Path | None = None
    mqtt_tls_key_file: Path | None = None
    bridge_tick_s: float = Field(default=1.0, gt=0, le=60)
    bridge_maintenance_s: float = Field(default=5.0, gt=0, description="Period of the command expiry sweep, the "
                                        "alert evaluation and the pruning of desired (provisional).")

    @field_validator("jwt_algorithms")
    @classmethod
    def _only_asymmetric(cls, value: tuple[str, ...]) -> tuple[str, ...]:
        if not value:
            raise ValueError("at least one JWT algorithm is required")
        bad = [alg for alg in value if alg not in ASYMMETRIC_JWT_ALGORITHMS]
        if bad:
            raise ValueError(f"only asymmetric JWT algorithms are allowed; rejected: {bad}")
        return value

    @model_validator(mode="after")
    def _check_consistency(self) -> Settings:
        if (self.jwt_jwks is None) == (self.jwt_jwks_file is None):
            raise ValueError("exactly one of jwt_jwks and jwt_jwks_file must be set")
        device_fields = (self.device_token_issuer, self.device_token_audience)
        device_keys = (self.device_token_jwks, self.device_token_jwks_file)
        if any(device_fields) or any(k is not None for k in device_keys):
            if not all(device_fields):
                raise ValueError("device_token_issuer and device_token_audience must be set together")
            if (self.device_token_jwks is None) == (self.device_token_jwks_file is None):
                raise ValueError("exactly one of device_token_jwks and device_token_jwks_file must be set")
        if self.storage_backend == "local" and self.storage_local_root is None:
            raise ValueError("storage_local_root is required with the local storage backend")
        if self.storage_backend == "s3" and not self.s3_bucket:
            raise ValueError("s3_bucket is required with the s3 storage backend")
        return self

    def load_jwks(self) -> dict:
        """The identity provider JWKS as a JSON object."""
        return _load_jwks(self.jwt_jwks, self.jwt_jwks_file)

    def load_device_jwks(self) -> dict | None:
        """The device-token JWKS, or None when device tokens are not configured."""
        if self.device_token_issuer is None:
            return None
        return _load_jwks(self.device_token_jwks, self.device_token_jwks_file)


def _load_jwks(text: str | None, path: Path | None) -> dict:
    raw = text if text is not None else Path(path).read_text(encoding="utf-8")  # type: ignore[arg-type]
    value = json.loads(raw)
    if not isinstance(value, dict) or not isinstance(value.get("keys"), list):
        raise ValueError("a JWKS must be a JSON object with a 'keys' array")
    return value
