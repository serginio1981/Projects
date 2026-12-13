"""Part B: devices and enrollment, shadow, outbox, commands, tickets, sessions, telemetry, alerts, OTA.

Revision ID: 0002
Revises: 0001
Create Date: 2026-12-12 21:22:11.751095
"""

from __future__ import annotations

from collections.abc import Sequence

import sqlalchemy as sa
from alembic import op

revision: str = "0002"
down_revision: str | None = "0001"
branch_labels: str | Sequence[str] | None = None
depends_on: str | Sequence[str] | None = None


def upgrade() -> None:
    op.create_table(
        "alerts",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("alert_id", sa.String(length=36), nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("kind", sa.String(length=40), nullable=False),
        sa.Column("state", sa.String(length=8), nullable=False),
        sa.Column("opened_at", sa.DateTime(), nullable=False),
        sa.Column("closed_at", sa.DateTime(), nullable=True),
        sa.Column("detail", sa.JSON(), nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_alerts")),
        sa.UniqueConstraint("tenant_id", "alert_id", name=op.f("uq_alerts_tenant_id_alert_id")),
    )
    with op.batch_alter_table("alerts", schema=None) as batch_op:
        batch_op.create_index("ix_alerts_open", ["tenant_id", "device_id", "kind", "state"], unique=False)
        batch_op.create_index(batch_op.f("ix_alerts_tenant_id"), ["tenant_id"], unique=False)

    op.create_table(
        "case_assignments",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("case_id", sa.String(length=36), nullable=False),
        sa.Column("case_version", sa.Integer(), nullable=False),
        sa.Column("manifest_sha256", sa.String(length=64), nullable=False),
        sa.Column("active", sa.Boolean(), nullable=False),
        sa.Column("assigned_at", sa.DateTime(), nullable=False),
        sa.Column("assigned_by", sa.String(length=128), nullable=False),
        sa.Column("ended_at", sa.DateTime(), nullable=True),
        sa.Column("ended_by", sa.String(length=128), nullable=True),
        sa.Column("end_reason", sa.String(length=32), nullable=True),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_case_assignments")),
    )
    with op.batch_alter_table("case_assignments", schema=None) as batch_op:
        batch_op.create_index("ix_case_assignments_case", ["tenant_id", "case_id", "active"], unique=False)
        batch_op.create_index("ix_case_assignments_device", ["tenant_id", "device_id", "active"], unique=False)
        batch_op.create_index(batch_op.f("ix_case_assignments_tenant_id"), ["tenant_id"], unique=False)

    op.create_table(
        "commands",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("cmd_id", sa.String(length=36), nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("name", sa.String(length=32), nullable=False),
        sa.Column("params", sa.JSON(), nullable=False),
        sa.Column("issued_at", sa.DateTime(), nullable=False),
        sa.Column("expires_at", sa.DateTime(), nullable=False),
        sa.Column("issued_by", sa.String(length=128), nullable=False),
        sa.Column("status", sa.String(length=16), nullable=False),
        sa.Column("detail", sa.JSON(), nullable=True),
        sa.Column("accepted_at", sa.DateTime(), nullable=True),
        sa.Column("finished_at", sa.DateTime(), nullable=True),
        sa.Column("updated_at", sa.DateTime(), nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_commands")),
        sa.UniqueConstraint("tenant_id", "cmd_id", name=op.f("uq_commands_tenant_id_cmd_id")),
    )
    with op.batch_alter_table("commands", schema=None) as batch_op:
        batch_op.create_index("ix_commands_device", ["tenant_id", "device_id"], unique=False)
        batch_op.create_index("ix_commands_status", ["status", "expires_at"], unique=False)
        batch_op.create_index(batch_op.f("ix_commands_tenant_id"), ["tenant_id"], unique=False)

    op.create_table(
        "device_assertions",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("jti", sa.String(length=128), nullable=False),
        sa.Column("expires_at", sa.DateTime(), nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_device_assertions")),
        sa.UniqueConstraint("tenant_id", "device_id", "jti", name=op.f("uq_device_assertions_tenant_id_device_id_jti")),
    )
    with op.batch_alter_table("device_assertions", schema=None) as batch_op:
        batch_op.create_index(batch_op.f("ix_device_assertions_tenant_id"), ["tenant_id"], unique=False)

    op.create_table(
        "device_cas",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("key_ref", sa.String(length=160), nullable=False),
        sa.Column("certificate_pem", sa.Text(), nullable=False),
        sa.Column("fingerprint_sha256", sa.String(length=64), nullable=False),
        sa.Column("created_at", sa.DateTime(), nullable=False),
        sa.Column("not_after", sa.DateTime(), nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_device_cas")),
        sa.UniqueConstraint("tenant_id", name=op.f("uq_device_cas_tenant_id")),
    )
    with op.batch_alter_table("device_cas", schema=None) as batch_op:
        batch_op.create_index(batch_op.f("ix_device_cas_tenant_id"), ["tenant_id"], unique=False)

    op.create_table(
        "device_certificates",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("serial_hex", sa.String(length=40), nullable=False),
        sa.Column("fingerprint_sha256", sa.String(length=64), nullable=False),
        sa.Column("key_algorithm", sa.String(length=16), nullable=False),
        sa.Column("certificate_pem", sa.Text(), nullable=False),
        sa.Column("not_before", sa.DateTime(), nullable=False),
        sa.Column("not_after", sa.DateTime(), nullable=False),
        sa.Column("status", sa.String(length=16), nullable=False),
        sa.Column("issued_at", sa.DateTime(), nullable=False),
        sa.Column("revoked_at", sa.DateTime(), nullable=True),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_device_certificates")),
        sa.UniqueConstraint(
            "tenant_id", "fingerprint_sha256", name=op.f("uq_device_certificates_tenant_id_fingerprint_sha256")
        ),
    )
    with op.batch_alter_table("device_certificates", schema=None) as batch_op:
        batch_op.create_index(batch_op.f("ix_device_certificates_device_id"), ["device_id"], unique=False)
        batch_op.create_index(batch_op.f("ix_device_certificates_tenant_id"), ["tenant_id"], unique=False)

    op.create_table(
        "device_events",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("event_id", sa.String(length=36), nullable=False),
        sa.Column("event", sa.String(length=24), nullable=False),
        sa.Column("occurred_at", sa.DateTime(), nullable=False),
        sa.Column("received_at", sa.DateTime(), nullable=False),
        sa.Column("session_id", sa.String(length=36), nullable=True),
        sa.Column("data", sa.JSON(), nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_device_events")),
        sa.UniqueConstraint(
            "tenant_id", "device_id", "event_id", name=op.f("uq_device_events_tenant_id_device_id_event_id")
        ),
    )
    with op.batch_alter_table("device_events", schema=None) as batch_op:
        batch_op.create_index(batch_op.f("ix_device_events_tenant_id"), ["tenant_id"], unique=False)
        batch_op.create_index("ix_device_events_time", ["tenant_id", "device_id", "occurred_at"], unique=False)

    op.create_table(
        "device_health",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("presence_status", sa.String(length=8), nullable=True),
        sa.Column("presence_reason", sa.String(length=24), nullable=True),
        sa.Column("presence_connected_at", sa.DateTime(), nullable=True),
        sa.Column("presence_boot_id", sa.String(length=36), nullable=True),
        sa.Column("presence_since", sa.DateTime(), nullable=True),
        sa.Column("agent_version", sa.String(length=64), nullable=True),
        sa.Column("peripheral_connected", sa.Boolean(), nullable=True),
        sa.Column("peripheral_alarm_raised", sa.Boolean(), nullable=False),
        sa.Column("peripheral_down_since", sa.DateTime(), nullable=True),
        sa.Column("latency_exceed_streak", sa.Integer(), nullable=False),
        sa.Column("latency_ok_streak", sa.Integer(), nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_device_health")),
        sa.UniqueConstraint("tenant_id", "device_id", name=op.f("uq_device_health_tenant_id_device_id")),
    )
    with op.batch_alter_table("device_health", schema=None) as batch_op:
        batch_op.create_index(batch_op.f("ix_device_health_tenant_id"), ["tenant_id"], unique=False)

    op.create_table(
        "device_shadows",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("sim_quality", sa.String(length=8), nullable=False),
        sa.Column("telemetry_period_s", sa.Integer(), nullable=False),
        sa.Column("software_channel", sa.String(length=8), nullable=False),
        sa.Column("software_target_version", sa.String(length=64), nullable=True),
        sa.Column("desired_version", sa.Integer(), nullable=False),
        sa.Column("desired_doc", sa.JSON(), nullable=True),
        sa.Column("desired_updated_at", sa.DateTime(), nullable=True),
        sa.Column("reported_doc", sa.JSON(), nullable=True),
        sa.Column("reported_version", sa.Integer(), nullable=True),
        sa.Column("reported_at", sa.DateTime(), nullable=True),
        sa.Column("row_version", sa.Integer(), nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_device_shadows")),
        sa.UniqueConstraint("tenant_id", "device_id", name=op.f("uq_device_shadows_tenant_id_device_id")),
    )
    with op.batch_alter_table("device_shadows", schema=None) as batch_op:
        batch_op.create_index(batch_op.f("ix_device_shadows_tenant_id"), ["tenant_id"], unique=False)

    op.create_table(
        "devices",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("display_name", sa.String(length=120), nullable=True),
        sa.Column("status", sa.String(length=16), nullable=False),
        sa.Column("created_at", sa.DateTime(), nullable=False),
        sa.Column("created_by", sa.String(length=128), nullable=False),
        sa.Column("enrolled_at", sa.DateTime(), nullable=True),
        sa.Column("revoked_at", sa.DateTime(), nullable=True),
        sa.Column("revoked_by", sa.String(length=128), nullable=True),
        sa.Column("revoke_reason", sa.String(length=500), nullable=True),
        sa.Column("row_version", sa.Integer(), nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_devices")),
        sa.UniqueConstraint("tenant_id", "device_id", name=op.f("uq_devices_tenant_id_device_id")),
    )
    with op.batch_alter_table("devices", schema=None) as batch_op:
        batch_op.create_index(batch_op.f("ix_devices_tenant_id"), ["tenant_id"], unique=False)

    op.create_table(
        "enrollment_tokens",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("token_id", sa.String(length=32), nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("secret_sha256", sa.String(length=64), nullable=False),
        sa.Column("status", sa.String(length=16), nullable=False),
        sa.Column("expires_at", sa.DateTime(), nullable=False),
        sa.Column("created_at", sa.DateTime(), nullable=False),
        sa.Column("created_by", sa.String(length=128), nullable=False),
        sa.Column("used_at", sa.DateTime(), nullable=True),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_enrollment_tokens")),
        sa.UniqueConstraint("tenant_id", "token_id", name=op.f("uq_enrollment_tokens_tenant_id_token_id")),
    )
    with op.batch_alter_table("enrollment_tokens", schema=None) as batch_op:
        batch_op.create_index(batch_op.f("ix_enrollment_tokens_device_id"), ["device_id"], unique=False)
        batch_op.create_index(batch_op.f("ix_enrollment_tokens_tenant_id"), ["tenant_id"], unique=False)

    op.create_table(
        "ota_releases",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("release_id", sa.String(length=36), nullable=False),
        sa.Column("channel", sa.String(length=16), nullable=False),
        sa.Column("version", sa.String(length=64), nullable=False),
        sa.Column("target", sa.String(length=64), nullable=False),
        sa.Column("key_id", sa.String(length=64), nullable=False),
        sa.Column("envelope", sa.Text(), nullable=False),
        sa.Column("not_after", sa.DateTime(), nullable=False),
        sa.Column("created_at", sa.DateTime(), nullable=False),
        sa.Column("created_by", sa.String(length=128), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_ota_releases")),
        sa.UniqueConstraint("channel", "version", name=op.f("uq_ota_releases_channel_version")),
        sa.UniqueConstraint("release_id", name=op.f("uq_ota_releases_release_id")),
    )
    op.create_table(
        "outbox_messages",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("kind", sa.String(length=16), nullable=False),
        sa.Column("topic", sa.String(length=256), nullable=False),
        sa.Column("schema", sa.String(length=40), nullable=False),
        sa.Column("data", sa.Text(), nullable=False),
        sa.Column("retain", sa.Boolean(), nullable=False),
        sa.Column("desired_version", sa.Integer(), nullable=True),
        sa.Column("cmd_id", sa.String(length=36), nullable=True),
        sa.Column("expires_at", sa.DateTime(), nullable=True),
        sa.Column("status", sa.String(length=16), nullable=False),
        sa.Column("created_at", sa.DateTime(), nullable=False),
        sa.Column("published_at", sa.DateTime(), nullable=True),
        sa.Column("attempts", sa.Integer(), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_outbox_messages")),
    )
    with op.batch_alter_table("outbox_messages", schema=None) as batch_op:
        batch_op.create_index("ix_outbox_messages_device", ["tenant_id", "device_id", "kind"], unique=False)
        batch_op.create_index("ix_outbox_messages_pending", ["status", "id"], unique=False)

    op.create_table(
        "sessions",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("session_id", sa.String(length=36), nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("status", sa.String(length=24), nullable=False),
        sa.Column("anchor_event_id", sa.String(length=36), nullable=True),
        sa.Column("anchor_record_count", sa.BigInteger(), nullable=True),
        sa.Column("anchor_last_record_sha256", sa.String(length=64), nullable=True),
        sa.Column("anchor_status", sa.String(length=16), nullable=False),
        sa.Column("log_sha256", sa.String(length=64), nullable=True),
        sa.Column("log_bytes", sa.BigInteger(), nullable=True),
        sa.Column("storage_key", sa.String(length=256), nullable=True),
        sa.Column("verdict", sa.String(length=16), nullable=True),
        sa.Column("records", sa.BigInteger(), nullable=True),
        sa.Column("last_record_sha256", sa.String(length=64), nullable=True),
        sa.Column("truncated_tail_bytes", sa.BigInteger(), nullable=True),
        sa.Column("schema_errors", sa.JSON(), nullable=True),
        sa.Column("interpreted", sa.Boolean(), nullable=False),
        sa.Column("development", sa.Boolean(), nullable=False),
        sa.Column("flags", sa.JSON(), nullable=False),
        sa.Column("case_id", sa.String(length=36), nullable=True),
        sa.Column("case_version", sa.Integer(), nullable=True),
        sa.Column("manifest_sha256", sa.String(length=64), nullable=True),
        sa.Column("ticket_id", sa.String(length=36), nullable=True),
        sa.Column("operator", sa.String(length=128), nullable=True),
        sa.Column("users", sa.JSON(), nullable=True),
        sa.Column("started_at", sa.DateTime(), nullable=True),
        sa.Column("ended_at", sa.DateTime(), nullable=True),
        sa.Column("duration_s", sa.Float(), nullable=True),
        sa.Column("end_reason", sa.String(length=16), nullable=True),
        sa.Column("tools_used", sa.JSON(), nullable=True),
        sa.Column("removed_tet_count", sa.BigInteger(), nullable=True),
        sa.Column("removed_volume_mm3", sa.Float(), nullable=True),
        sa.Column("measurement_count", sa.Integer(), nullable=True),
        sa.Column("warnings", sa.JSON(), nullable=True),
        sa.Column("summary", sa.JSON(), nullable=True),
        sa.Column("uploaded_at", sa.DateTime(), nullable=True),
        sa.Column("created_at", sa.DateTime(), nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_sessions")),
        sa.UniqueConstraint("tenant_id", "session_id", name=op.f("uq_sessions_tenant_id_session_id")),
    )
    with op.batch_alter_table("sessions", schema=None) as batch_op:
        batch_op.create_index("ix_sessions_case", ["tenant_id", "case_id"], unique=False)
        batch_op.create_index("ix_sessions_device", ["tenant_id", "device_id"], unique=False)
        batch_op.create_index(batch_op.f("ix_sessions_tenant_id"), ["tenant_id"], unique=False)

    op.create_table(
        "telemetry_latency",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("boot_id", sa.String(length=36), nullable=False),
        sa.Column("seq", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), nullable=False),
        sa.Column("window_start", sa.DateTime(), nullable=False),
        sa.Column("window_s", sa.Integer(), nullable=False),
        sa.Column("session_id", sa.String(length=36), nullable=True),
        sa.Column("runtime_p95_us", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), nullable=True),
        sa.Column("device_target_met", sa.Boolean(), nullable=True),
        sa.Column("exceeds_target", sa.Boolean(), nullable=True),
        sa.Column("received_at", sa.DateTime(), nullable=False),
        sa.Column("data", sa.JSON(), nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_telemetry_latency")),
        sa.UniqueConstraint(
            "tenant_id",
            "device_id",
            "boot_id",
            "seq",
            name=op.f("uq_telemetry_latency_tenant_id_device_id_boot_id_seq"),
        ),
    )
    with op.batch_alter_table("telemetry_latency", schema=None) as batch_op:
        batch_op.create_index(batch_op.f("ix_telemetry_latency_tenant_id"), ["tenant_id"], unique=False)
        batch_op.create_index("ix_telemetry_latency_time", ["tenant_id", "device_id", "window_start"], unique=False)

    op.create_table(
        "telemetry_metrics",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("boot_id", sa.String(length=36), nullable=False),
        sa.Column("seq", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), nullable=False),
        sa.Column("ts", sa.DateTime(), nullable=False),
        sa.Column("received_at", sa.DateTime(), nullable=False),
        sa.Column("data", sa.JSON(), nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_telemetry_metrics")),
        sa.UniqueConstraint(
            "tenant_id",
            "device_id",
            "boot_id",
            "seq",
            name=op.f("uq_telemetry_metrics_tenant_id_device_id_boot_id_seq"),
        ),
    )
    with op.batch_alter_table("telemetry_metrics", schema=None) as batch_op:
        batch_op.create_index(batch_op.f("ix_telemetry_metrics_tenant_id"), ["tenant_id"], unique=False)
        batch_op.create_index("ix_telemetry_metrics_time", ["tenant_id", "device_id", "ts"], unique=False)

    op.create_table(
        "ticket_signing_keys",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("key_id", sa.String(length=64), nullable=False),
        sa.Column("key_ref", sa.String(length=160), nullable=False),
        sa.Column("public_key_hex", sa.String(length=64), nullable=False),
        sa.Column("status", sa.String(length=16), nullable=False),
        sa.Column("created_at", sa.DateTime(), nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_ticket_signing_keys")),
        sa.UniqueConstraint("tenant_id", "key_id", name=op.f("uq_ticket_signing_keys_tenant_id_key_id")),
    )
    with op.batch_alter_table("ticket_signing_keys", schema=None) as batch_op:
        batch_op.create_index(batch_op.f("ix_ticket_signing_keys_tenant_id"), ["tenant_id"], unique=False)

    op.create_table(
        "tickets",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("ticket_id", sa.String(length=36), nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("case_id", sa.String(length=36), nullable=False),
        sa.Column("case_version", sa.Integer(), nullable=False),
        sa.Column("manifest_sha256", sa.String(length=64), nullable=False),
        sa.Column("authorized_users", sa.JSON(), nullable=False),
        sa.Column("key_id", sa.String(length=64), nullable=False),
        sa.Column("envelope", sa.Text(), nullable=False),
        sa.Column("not_before", sa.DateTime(), nullable=False),
        sa.Column("not_after", sa.DateTime(), nullable=False),
        sa.Column("issued_at", sa.DateTime(), nullable=False),
        sa.Column("issued_by", sa.String(length=128), nullable=False),
        sa.Column("revoked_at", sa.DateTime(), nullable=True),
        sa.Column("revoked_by", sa.String(length=128), nullable=True),
        sa.Column("revoke_reason", sa.String(length=32), nullable=True),
        sa.Column("row_version", sa.Integer(), nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_tickets")),
        sa.UniqueConstraint("tenant_id", "ticket_id", name=op.f("uq_tickets_tenant_id_ticket_id")),
    )
    with op.batch_alter_table("tickets", schema=None) as batch_op:
        batch_op.create_index("ix_tickets_case", ["tenant_id", "case_id"], unique=False)
        batch_op.create_index("ix_tickets_device", ["tenant_id", "device_id"], unique=False)
        batch_op.create_index(batch_op.f("ix_tickets_tenant_id"), ["tenant_id"], unique=False)

    op.create_table(
        "withdrawn_case_versions",
        sa.Column("id", sa.BigInteger().with_variant(sa.Integer(), "sqlite"), autoincrement=True, nullable=False),
        sa.Column("device_id", sa.String(length=64), nullable=False),
        sa.Column("case_id", sa.String(length=36), nullable=False),
        sa.Column("case_version", sa.Integer(), nullable=False),
        sa.Column("withdrawn_at", sa.DateTime(), nullable=False),
        sa.Column("tenant_id", sa.String(length=64), nullable=False),
        sa.PrimaryKeyConstraint("id", name=op.f("pk_withdrawn_case_versions")),
        sa.UniqueConstraint(
            "tenant_id",
            "device_id",
            "case_id",
            "case_version",
            name=op.f("uq_withdrawn_case_versions_tenant_id_device_id_case_id_case_version"),
        ),
    )
    with op.batch_alter_table("withdrawn_case_versions", schema=None) as batch_op:
        batch_op.create_index(batch_op.f("ix_withdrawn_case_versions_tenant_id"), ["tenant_id"], unique=False)


def downgrade() -> None:
    with op.batch_alter_table("withdrawn_case_versions", schema=None) as batch_op:
        batch_op.drop_index(batch_op.f("ix_withdrawn_case_versions_tenant_id"))

    op.drop_table("withdrawn_case_versions")
    with op.batch_alter_table("tickets", schema=None) as batch_op:
        batch_op.drop_index(batch_op.f("ix_tickets_tenant_id"))
        batch_op.drop_index("ix_tickets_device")
        batch_op.drop_index("ix_tickets_case")

    op.drop_table("tickets")
    with op.batch_alter_table("ticket_signing_keys", schema=None) as batch_op:
        batch_op.drop_index(batch_op.f("ix_ticket_signing_keys_tenant_id"))

    op.drop_table("ticket_signing_keys")
    with op.batch_alter_table("telemetry_metrics", schema=None) as batch_op:
        batch_op.drop_index("ix_telemetry_metrics_time")
        batch_op.drop_index(batch_op.f("ix_telemetry_metrics_tenant_id"))

    op.drop_table("telemetry_metrics")
    with op.batch_alter_table("telemetry_latency", schema=None) as batch_op:
        batch_op.drop_index("ix_telemetry_latency_time")
        batch_op.drop_index(batch_op.f("ix_telemetry_latency_tenant_id"))

    op.drop_table("telemetry_latency")
    with op.batch_alter_table("sessions", schema=None) as batch_op:
        batch_op.drop_index(batch_op.f("ix_sessions_tenant_id"))
        batch_op.drop_index("ix_sessions_device")
        batch_op.drop_index("ix_sessions_case")

    op.drop_table("sessions")
    with op.batch_alter_table("outbox_messages", schema=None) as batch_op:
        batch_op.drop_index("ix_outbox_messages_pending")
        batch_op.drop_index("ix_outbox_messages_device")

    op.drop_table("outbox_messages")
    op.drop_table("ota_releases")
    with op.batch_alter_table("enrollment_tokens", schema=None) as batch_op:
        batch_op.drop_index(batch_op.f("ix_enrollment_tokens_tenant_id"))
        batch_op.drop_index(batch_op.f("ix_enrollment_tokens_device_id"))

    op.drop_table("enrollment_tokens")
    with op.batch_alter_table("devices", schema=None) as batch_op:
        batch_op.drop_index(batch_op.f("ix_devices_tenant_id"))

    op.drop_table("devices")
    with op.batch_alter_table("device_shadows", schema=None) as batch_op:
        batch_op.drop_index(batch_op.f("ix_device_shadows_tenant_id"))

    op.drop_table("device_shadows")
    with op.batch_alter_table("device_health", schema=None) as batch_op:
        batch_op.drop_index(batch_op.f("ix_device_health_tenant_id"))

    op.drop_table("device_health")
    with op.batch_alter_table("device_events", schema=None) as batch_op:
        batch_op.drop_index("ix_device_events_time")
        batch_op.drop_index(batch_op.f("ix_device_events_tenant_id"))

    op.drop_table("device_events")
    with op.batch_alter_table("device_certificates", schema=None) as batch_op:
        batch_op.drop_index(batch_op.f("ix_device_certificates_tenant_id"))
        batch_op.drop_index(batch_op.f("ix_device_certificates_device_id"))

    op.drop_table("device_certificates")
    with op.batch_alter_table("device_cas", schema=None) as batch_op:
        batch_op.drop_index(batch_op.f("ix_device_cas_tenant_id"))

    op.drop_table("device_cas")
    with op.batch_alter_table("device_assertions", schema=None) as batch_op:
        batch_op.drop_index(batch_op.f("ix_device_assertions_tenant_id"))

    op.drop_table("device_assertions")
    with op.batch_alter_table("commands", schema=None) as batch_op:
        batch_op.drop_index(batch_op.f("ix_commands_tenant_id"))
        batch_op.drop_index("ix_commands_status")
        batch_op.drop_index("ix_commands_device")

    op.drop_table("commands")
    with op.batch_alter_table("case_assignments", schema=None) as batch_op:
        batch_op.drop_index(batch_op.f("ix_case_assignments_tenant_id"))
        batch_op.drop_index("ix_case_assignments_device")
        batch_op.drop_index("ix_case_assignments_case")

    op.drop_table("case_assignments")
    with op.batch_alter_table("alerts", schema=None) as batch_op:
        batch_op.drop_index(batch_op.f("ix_alerts_tenant_id"))
        batch_op.drop_index("ix_alerts_open")

    op.drop_table("alerts")
