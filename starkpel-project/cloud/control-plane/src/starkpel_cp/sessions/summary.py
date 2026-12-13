"""Plan summary and index fields, derived **only** from the records of a session log
(``docs/09-nube.md`` section 4.3). The summary states what was logged; it contains no assessment
of the plan (RC-30). It is built while the log is verified (one pass, records in order) and can be
rebuilt from the stored file at any time.

``removed_volume_mm3``: the session log of contract v1 has no removed-volume field (it exists only
in the WebSocket ``scene_state``). The summary therefore reports ``removed_tet_count`` of the last
``state_hash`` record and, only when the log contains it, the last metric sample named
``rehearsal.removed_volume`` (the name the edge runtime writes) or ``sim.removed_volume`` (the name
first proposed here) with unit ``mm3``. Neither name is defined by the contract.

Only records that validate against ``session-log-record`` are interpreted (``add(..., valid=True)``).
Of a record that does not validate the builder keeps only its ``t_ns`` and, for ``session_start``,
the raw header, which the service reads for the identity checks; nothing in it is trusted to have
the types of the schema. A log with any such record is stored but never summarised.
"""

from __future__ import annotations

from datetime import datetime
from typing import Any

from ..clock import parse_rfc3339_utc

SUMMARY_FORMAT = 1
#: Metric names read as the removed volume: the edge runtime writes ``rehearsal.removed_volume``.
REMOVED_VOLUME_METRICS = frozenset({"rehearsal.removed_volume", "sim.removed_volume"})


def _instant(value: Any) -> datetime | None:
    """A timestamp of the log as an instant; None when absent or not a date of the calendar (the
    schema check reports those, so an interpreted log never reaches the None branch with a value)."""
    if not isinstance(value, str):
        return None
    try:
        return parse_rfc3339_utc(value)
    except ValueError:
        return None


class PlanSummaryBuilder:
    def __init__(self) -> None:
        self.start: dict[str, Any] | None = None
        self.end: dict[str, Any] | None = None
        self.end_seq: int | None = None
        self.first_t_ns: int | None = None
        self.last_t_ns: int | None = None
        self.operator_changes: list[dict[str, Any]] = []
        self.tools: list[str] = []
        self.armed_tools: list[str] = []
        self.commands_applied = 0
        self.commands_rejected = 0
        self.undo_count = 0
        self.plan_baseline: dict[str, Any] | None = None
        self.plan_final: dict[str, Any] | None = None
        self.measurements: dict[int, dict[str, Any]] = {}
        self.annotations: dict[int, dict[str, Any]] = {}
        self.warnings: dict[str, int] = {}
        self._active_reasons: set[str] = set()
        self.risks: dict[int, dict[str, Any]] = {}
        self.removed_tet_count: int | None = None
        self.removed_volume_mm3: float | None = None
        self.structure_flags: list[str] = []

    def _tool(self, tool: Any) -> None:
        if isinstance(tool, str) and tool not in self.tools:
            self.tools.append(tool)

    def add(self, seq: int, record: dict[str, Any], *, valid: bool = True) -> None:
        """Take the next verified record. ``valid``: the record validates against its schema;
        when False only ``t_ns`` and a ``session_start`` header are kept, uninterpreted."""
        kind = record.get("kind")
        data = record.get("data")
        if not isinstance(data, dict):
            return
        t_ns = record["t_ns"]  # an integer: the chain verifier checked it
        if self.first_t_ns is None:
            self.first_t_ns = t_ns
        self.last_t_ns = t_ns
        if not valid:
            if kind == "session_start" and self.start is None:
                self.start = data
            return
        if kind == "session_start":
            if self.start is not None:
                self._flag("duplicate_session_start")
                return
            self.start = data
            self._tool(data.get("tool"))
        elif kind == "command":
            command = data.get("command") or {}
            if data.get("status") == "applied":
                self.commands_applied += 1
                if command.get("name") == "undo":
                    self.undo_count += 1
                if command.get("name") == "set_tool":
                    self._tool((command.get("params") or {}).get("tool"))
            else:
                self.commands_rejected += 1
        elif kind == "tool_arming":
            if data.get("armed") and data.get("tool") not in self.armed_tools:
                self.armed_tools.append(data["tool"])
        elif kind == "operator_change":
            self.operator_changes.append({"tick": data.get("tick"), "from": data.get("from"), "to": data.get("to")})
        elif kind == "metric":
            name = data.get("name")
            if name in ("plan_baseline", "plan_final"):
                entry = {"tick": data.get("tick"), "operator": data.get("operator"), "plan": data.get("plan")}
                if name == "plan_baseline":
                    self.plan_baseline = entry
                else:
                    self.plan_final = entry
            elif name in REMOVED_VOLUME_METRICS and data.get("unit") == "mm3":
                self.removed_volume_mm3 = float(data["value"])
        elif kind == "measurement":
            self._track(self.measurements, data.get("action"), data.get("measurement"))
        elif kind == "annotation":
            self._track(self.annotations, data.get("action"), data.get("annotation"))
        elif kind == "supervisor":
            reasons = {r for r in data.get("reasons", []) if isinstance(r, str)}
            for reason in sorted(reasons - self._active_reasons):
                self.warnings[reason] = self.warnings.get(reason, 0) + 1
            self._active_reasons = reasons
        elif kind == "risk_event":
            risk = data.get("risk") or {}
            if isinstance(risk.get("risk_id"), int):
                self.risks[risk["risk_id"]] = {"risk": risk, "acknowledged": None}
        elif kind == "risk_ack":
            entry = self.risks.get(data.get("risk_id"))  # type: ignore[arg-type]
            if entry is not None:
                entry["acknowledged"] = {"tick": data.get("tick"), "by": data.get("acknowledged_by")}
        elif kind == "state_hash":
            self.removed_tet_count = data.get("removed_tet_count")
        elif kind == "session_end":
            self.end = data
            self.end_seq = seq
            if data.get("record_count") != seq + 1:
                self._flag("record_count_mismatch")

    def _flag(self, flag: str) -> None:
        if flag not in self.structure_flags:
            self.structure_flags.append(flag)

    @staticmethod
    def _track(store: dict[int, dict[str, Any]], action: Any, item: Any) -> None:
        if not isinstance(item, dict) or not isinstance(item.get("id"), int):
            return
        if action == "deleted":
            store.pop(item["id"], None)
        else:
            store[item["id"]] = item

    # --- results ------------------------------------------------------------------------------

    @property
    def duration_s(self) -> float | None:
        if self.first_t_ns is None or self.last_t_ns is None:
            return None
        return round((self.last_t_ns - self.first_t_ns) / 1e9, 6)

    def users(self) -> list[str]:
        if self.start is None:
            return []
        users = [u.get("user_id") for u in self.start.get("authorized_users", []) if isinstance(u, dict)]
        return sorted({u for u in users if isinstance(u, str)})

    def index_fields(self) -> dict[str, Any]:
        start = self.start or {}
        case = start.get("case") or {}
        return {
            "case_id": case.get("case_id"), "case_version": case.get("case_version"),
            "manifest_sha256": case.get("manifest_sha256"), "ticket_id": start.get("ticket_id"),
            "operator": start.get("operator"), "users": self.users(),
            "started_at": _instant(start.get("started_at")),
            "ended_at": _instant((self.end or {}).get("ended_at")),
            "duration_s": self.duration_s, "end_reason": (self.end or {}).get("reason"),
            "tools_used": list(self.tools), "removed_tet_count": self.removed_tet_count,
            "removed_volume_mm3": self.removed_volume_mm3, "measurement_count": len(self.measurements),
            "warnings": dict(sorted(self.warnings.items())),
        }

    def summary(self, session_id: str, verdict: str, *, development: bool | None = None) -> dict[str, Any]:
        """``development``: the service's decision (it also checks the ticket against the cloud's
        records); by default, what the log itself says."""
        start = self.start or {}
        if development is None:
            development = start.get("ticket_id") is None or start.get("case_signature_verified") is not True
        operators = [start.get("operator")] + [c["to"] for c in self.operator_changes]
        return {
            "summary_format": SUMMARY_FORMAT,
            "session_id": session_id,
            "log_verdict": verdict,
            "case": start.get("case"),
            "ticket_id": start.get("ticket_id"),
            "scope_note": start.get("scope_note"),
            "development_session": development,
            "operators": {"initial": start.get("operator"), "changes": self.operator_changes,
                          "all": sorted({o for o in operators if isinstance(o, str)})},
            "authorized_users": self.users(),
            "started_at": start.get("started_at"),
            "ended_at": (self.end or {}).get("ended_at"),
            "end_reason": (self.end or {}).get("reason"),
            "duration_s": self.duration_s,
            "plan": {"baseline": self.plan_baseline, "final": self.plan_final},
            "tools_used": list(self.tools),
            "destructive_tools_armed": list(self.armed_tools),
            "actions": {"applied": self.commands_applied, "rejected": self.commands_rejected,
                        "undo": self.undo_count},
            "removed": {"tet_count": self.removed_tet_count, "volume_mm3": self.removed_volume_mm3},
            "final_measurements": [self.measurements[k] for k in sorted(self.measurements)],
            "final_annotations": [self.annotations[k] for k in sorted(self.annotations)],
            "warnings_by_code": dict(sorted(self.warnings.items())),
            "risk_events": [self.risks[k] for k in sorted(self.risks)],
            "structure_flags": list(self.structure_flags),
        }
