#!/usr/bin/env python3
"""Generate the STARKPEL contract examples (contracts/examples/).

Valid examples are built here from a small set of fixtures; where they need hand joints or
signed envelopes they take them from vectors/ (hand-poses.json, signed-envelope.json,
session-log-chain.jsonl) so that examples and vectors describe the same fictitious session.
Every invalid example is a valid one plus ONE change; the change, the JSON pointer where the
violation is reported and the JSON Schema keyword are written to expectations.json and README.md.

The three files under examples/valid/view-set-description/ are NOT produced here: they are the
output of the starkpel-lightfield crate (see contracts/README.md) and are read as inputs.

Usage:
    gen_examples.py           write the examples
    gen_examples.py --check   regenerate in memory and compare with the files on disk (exit 1 on any difference)

All identifiers, titles and notes are fictitious. No real person, institution or patient is involved.
"""
from __future__ import annotations

import argparse
import copy
import hashlib
import json
import math
import pathlib
import sys

from jsonschema import Draft202012Validator
from referencing import Registry, Resource

ROOT = pathlib.Path(__file__).resolve().parent.parent
EXAMPLES = ROOT / "examples"
VECTORS = ROOT / "vectors"
SCHEMAS = ROOT / "jsonschema"
URN = "urn:starkpel:contracts:v1:"
EXTERNAL_DIR = EXAMPLES / "valid" / "view-set-description"  # produced by the starkpel-lightfield crate


def load(path: pathlib.Path):
    return json.loads(path.read_text(encoding="utf-8"))


def sha(label: str) -> str:
    return hashlib.sha256(label.encode("utf-8")).hexdigest()


def edit(base, pointer: str, value="__DELETE__"):
    """Returns a deep copy of base with the member at the JSON pointer replaced (or deleted)."""
    out = copy.deepcopy(base)
    keys = [int(k) if k.isdigit() else k for k in pointer.split("/")[1:]]
    node = out
    for key in keys[:-1]:
        node = node[key]
    if value == "__DELETE__":
        del node[keys[-1]]
    else:
        node[keys[-1]] = value
    return out


# --------------------------------------------------------------------------------------
# Fixtures
# --------------------------------------------------------------------------------------
SIG = load(VECTORS / "signed-envelope.json")
HANDS = load(VECTORS / "hand-poses.json")
LOG_LINES = [json.loads(line) for line in (VECTORS / "session-log-chain.jsonl").read_text(encoding="utf-8").splitlines()]
TICKET_ENV = SIG["documents"][0]["envelope"]
OTA_ENV = SIG["documents"][1]["envelope"]
TICKET = json.loads(SIG["documents"][0]["payload_utf8"])
OTA = json.loads(SIG["documents"][1]["payload_utf8"])
VIEW_SETS = {p.stem: load(p) for p in sorted(EXTERNAL_DIR.glob("*.json"))}

TENANT, DEVICE = TICKET["tenant_id"], TICKET["device_id"]
CASE_ID, CASE_VERSION, MANIFEST_SHA = TICKET["case_id"], TICKET["case_version"], TICKET["manifest_sha256"]
CASE_REF = {"case_id": CASE_ID, "case_version": CASE_VERSION, "manifest_sha256": MANIFEST_SHA}
TICKET_ID = TICKET["ticket_id"]
USERS = TICKET["authorized_users"]
OPERATOR, SECOND_USER = USERS[0]["user_id"], USERS[1]["user_id"]
SCOPE_NOTE = TICKET["scope_note"]
SESSION_ID = LOG_LINES[0]["data"]["session_id"]
BOOT_ID = "9d2c7f4e-1a3b-4c5d-8e9f-0a1b2c3d4e5f"
CLOUD_BOOT_ID = "3c1f0b9a-6d2e-4f7a-9b8c-5d4e3f2a1b0c"
CMD_ID = "b4a7c2d1-0e5f-4a6b-8c9d-1e2f3a4b5c6d"
PREV = sha("example previous line")
ZERO_STATE = load(VECTORS / "state-hash.json")["vectors"][1]["sha256"]


def place(pose: str, hand: str, origin: list[float]) -> list[list[float]]:
    joints = HANDS["right"][pose]["joints"]
    if hand == "left":
        joints = [[-j[0], j[1], j[2]] for j in joints]
    return [[round(j[i] + origin[i], 6) + 0.0 for i in range(3)] for j in joints]


def hand(pose: str, side: str, origin: list[float], confidence: float = 0.98) -> dict:
    return {"handedness": side, "confidence": confidence, "joints": place(pose, side, origin)}


def midpoint(a, b):
    return [round((a[i] + b[i]) / 2, 6) for i in range(3)]


RIGHT_PINCH = hand("pinch", "right", [0.06, 0.19, 0.08])
LEFT_PINCH = hand("pinch", "left", [-0.07, 0.19, 0.08])
RIGHT_OPEN = hand("open", "right", [0.05, 0.2, 0.1])
RIGHT_FLAT = hand("flat", "right", [0.02, 0.22, 0.05], 0.93)
PINCH_POINT_R = midpoint(RIGHT_PINCH["joints"][5], RIGHT_PINCH["joints"][10])
PINCH_POINT_L = midpoint(LEFT_PINCH["joints"][5], LEFT_PINCH["joints"][10])
IDENTITY_T = {"translation": [0.0, 0.15, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": 1.0}
INPUTS_OK = {"connected": True, "clutch_pressed": True, "stop_asserted": False, "aux_pressed": False}
INPUTS_IDLE = {"connected": True, "clutch_pressed": False, "stop_asserted": False, "aux_pressed": False}
INPUTS_LOST = {"connected": False, "clutch_pressed": False, "stop_asserted": True, "aux_pressed": False}

VALID: dict[str, dict[str, object]] = {}
INVALID: dict[str, list[tuple[str, object, str, str, str]]] = {}


def valid(schema: str, name: str, doc) -> object:
    VALID.setdefault(schema, {})[name + ".json"] = doc
    return doc


def invalid(schema: str, name: str, doc, pointer: str, keyword: str, why: str) -> None:
    INVALID.setdefault(schema, []).append((name + ".json", doc, pointer, keyword, why))


# --------------------------------------------------------------------------------------
# common (file name = <definition>.<label>.json)
# --------------------------------------------------------------------------------------
P1, P2 = [0.012, 0.004, -0.021], [0.027, 0.006, -0.02]
MEAS_WALL = {"id": 1, "kind": "wall_thickness", "label": "Basal septum", "definition_id": "septal_thickness_basal", "landmark_id": None,
             "points": [P1, P2], "value": round(1000 * math.dist(P1, P2), 3), "unit": "mm", "mode": "rehearsal", "phase": 0.0,
             "topology_version": 0, "tick": 1500, "stale": False}
MEAS_VOLUME = {"id": 2, "kind": "volume", "label": "Resected volume", "definition_id": "resected_volume", "landmark_id": None, "points": [],
               "value": 2150.0, "unit": "mm3", "mode": "rehearsal", "phase": 0.0, "topology_version": 3, "tick": 2040, "stale": False}
# distance_to_landmark ends at the closest point of the landmark geometry (specs/case-bundle.md, section 4): for the
# sphere 'conduction_zone' that is the point of its surface on the segment towards the centre, not the centre.
CZ_CENTER, CZ_RADIUS = [0.024, 0.001, -0.026], 0.004
ML_FROM = [0.02, 0.005, -0.02]
ML_TO = [round(a + (c - a) * (1 - CZ_RADIUS / math.dist(ML_FROM, CZ_CENTER)), 6) for a, c in zip(ML_FROM, CZ_CENTER)]
MEAS_LANDMARK = {"id": 3, "kind": "distance_to_landmark", "label": None, "definition_id": None, "landmark_id": "conduction_zone",
                 "points": [ML_FROM, ML_TO], "value": round(1000 * math.dist(ML_FROM, ML_TO), 3), "unit": "mm", "mode": "rehearsal", "phase": 0.0,
                 "topology_version": 3, "tick": 2100, "stale": True}
ANNOT_MARKER = {"id": 1, "kind": "marker", "label": "planned_entry", "text": None, "position": [0.015, 0.004, -0.02], "points": [],
                "mode": "function", "phase": 3.25, "topology_version": 0, "tick": 900, "visible": True}
ANNOT_REGION = {"id": 2, "kind": "region", "label": "resection_area", "text": "Outline drawn before the first cut.",
                "position": [0.018, 0.005, -0.02], "points": [[0.012, 0.004, -0.024], [0.024, 0.005, -0.024], [0.024, 0.006, -0.016], [0.012, 0.005, -0.016]],
                "mode": "rehearsal", "phase": 0.0, "topology_version": 0, "tick": 1400, "visible": True}
RISK = {"risk_id": 1, "kind": "perforation", "severity": "high", "tick": 2040, "tool": "resect",
        "region": {"center": [0.021, 0.005, -0.02], "radius_m": 0.004}, "landmark_id": None}
RISK_LIMIT = {"risk_id": 2, "kind": "hard_limit_violated", "severity": "high", "tick": 2200, "tool": "incise",
              "region": {"center": [0.024, 0.001, -0.026], "radius_m": 0.003}, "landmark_id": "conduction_zone"}
WARNING = {"code": "residual_thickness_below_threshold", "severity": "warning", "message": "Residual wall thickness is below the configured threshold.",
           "subject": None, "since_tick": 2040}
WARNING_MARGIN = {"code": "landmark_margin_violated", "severity": "warning", "message": "Tool tip inside the margin of a marked structure.",
                  "subject": "conduction_zone", "since_tick": 2010}
PLAN_BASE = {"skipped": False, "approach": "transaortic", "depth_mm": 10.0, "length_mm": 35.0, "width_mm": 12.0, "changed": None}
PLAN_FINAL = {"skipped": False, "approach": "transaortic", "depth_mm": 8.0, "length_mm": 30.0, "width_mm": 12.0, "changed": True}
PLAN_SKIPPED = {"skipped": True, "approach": None, "depth_mm": None, "length_mm": None, "width_mm": None, "changed": None}
STAGES = [
    {"stage": "capture_to_ingress", "count": 60, "min_us": 900, "mean_us": 1400, "p50_us": 1300, "p95_us": 2100, "p99_us": 2600, "max_us": 3100},
    {"stage": "ingress_to_gesture", "count": 60, "min_us": 40, "mean_us": 75, "p50_us": 70, "p95_us": 120, "p99_us": 160, "max_us": 210},
    {"stage": "gesture_to_sim_step_end", "count": 60, "min_us": 1800, "mean_us": 3200, "p50_us": 3100, "p95_us": 4700, "p99_us": 5600, "max_us": 6900},
    {"stage": "sim_step_end_to_frame_emit", "count": 60, "min_us": 150, "mean_us": 420, "p50_us": 390, "p95_us": 800, "p99_us": 1100, "max_us": 1500},
    {"stage": "ingress_to_frame_emit", "count": 60, "min_us": 2100, "mean_us": 3700, "p50_us": 3600, "p95_us": 5500, "p99_us": 6600, "max_us": 8200},
    {"stage": "capture_to_frame_emit", "count": 60, "min_us": 3200, "mean_us": 5100, "p50_us": 4900, "p95_us": 7400, "p99_us": 8800, "max_us": 10900},
    {"stage": "sim_step", "count": 120, "min_us": 1500, "mean_us": 2600, "p50_us": 2500, "p95_us": 3900, "p99_us": 4600, "max_us": 5800},
]
TARGETS = {"runtime_p95_us": 10000, "end_to_end_p95_us": 80000}

for label, definition, doc in [
    ("canonical", "uuid", CASE_ID), ("with_fraction", "rfc3339_utc", "2026-01-15T14:30:00.250Z"), ("identity", "quaternion", [0.0, 0.0, 0.0, 1.0]),
    ("default_view", "transform", IDENTITY_T), ("wall_thickness", "measurement", MEAS_WALL), ("volume", "measurement", MEAS_VOLUME),
    ("distance_to_landmark", "measurement", MEAS_LANDMARK), ("marker", "annotation", ANNOT_MARKER), ("region", "annotation", ANNOT_REGION),
    ("perforation", "risk_event", RISK), ("hard_limit", "risk_event", RISK_LIMIT), ("margin", "warning", WARNING_MARGIN),
    ("baseline", "plan", PLAN_BASE), ("skipped", "plan", PLAN_SKIPPED), ("ticket_user", "session_user", USERS[0]),
    ("runtime_step", "latency_stage_summary", STAGES[4]), ("case", "case_ref", CASE_REF),
]:
    valid("common", f"{definition}.{label}", doc)
invalid("common", "uuid.uppercase", CASE_ID.upper(), "", "pattern", "El UUID está en mayúsculas; el contrato solo admite la forma canónica en minúsculas.")
invalid("common", "rfc3339_utc.numeric_offset", "2026-01-15T14:30:00+00:00", "", "pattern", "La hora usa el desplazamiento `+00:00` en lugar del sufijo `Z`.")
invalid("common", "quaternion.three_components", [0.0, 0.0, 1.0], "", "minItems", "Un cuaternión tiene cuatro componentes `[x, y, z, w]`.")
invalid("common", "uint53.two_to_the_53", 9007199254740992, "", "maximum", "2^53 ya no es exacto como número de JavaScript; el máximo es 2^53 − 1.")
invalid("common", "measurement.volume_with_points", edit(MEAS_VOLUME, "/points", [P1, P2]), "/points", "maxItems", "Una medida de volumen no lleva puntos.")
invalid("common", "measurement.length_in_mm3", edit(MEAS_WALL, "/unit", "mm3"), "/unit", "const", "Una medida de longitud se expresa en `mm`.")
invalid("common", "risk_event.perforation_with_landmark", edit(RISK, "/landmark_id", "conduction_zone"), "/landmark_id", "type", "`landmark_id` debe ser `null` en una perforación.")
invalid("common", "plan.skipped_with_values", edit(PLAN_SKIPPED, "/depth_mm", 10.0), "/depth_mm", "type", "Un formulario omitido (`skipped` = true) no lleva valores.")
invalid("common", "session_user.device_role", {"user_id": "user-0003", "role": "device"}, "/role", "enum", "El rol `device` no es una persona: no puede autorizarse para una sesión.")
invalid("common", "sha256_hex.trailing_newline", sha("trailing newline") + "\n", "", "pattern", "64 dígitos hexadecimales seguidos de un salto de línea: los patrones del contrato no admiten nada después del último carácter.")
invalid("common", "base64url.trailing_newline", "AAAA\n", "", "pattern", "Base64url seguido de un salto de línea; el decodificador estricto y el patrón lo rechazan.")

# --------------------------------------------------------------------------------------
# hand-frame
# --------------------------------------------------------------------------------------
HF_ONE = valid("hand-frame", "one-right-hand-open", {"frame_id": 740, "t_capture_ns": 12400000000, "source": "adapter.demo", "hands": [RIGHT_OPEN]})
HF_TWO = valid("hand-frame", "two-hands-pinch", {"frame_id": 741, "t_capture_ns": 12416666667, "source": "sim.ws", "hands": [LEFT_PINCH, RIGHT_PINCH]})
valid("hand-frame", "no-hands-tracked", {"frame_id": 742, "t_capture_ns": 12433333333, "source": "sim.script", "hands": []})
invalid("hand-frame", "25-joints", edit(HF_ONE, "/hands/0/joints", RIGHT_OPEN["joints"][:25]), "/hands/0/joints", "minItems", "Una mano tiene exactamente 26 articulaciones; aquí hay 25.")
invalid("hand-frame", "two-right-hands", edit(HF_TWO, "/hands/0/handedness", "right"), "/hands", "maxContains", "Como máximo una mano por lateralidad; aquí hay dos manos derechas.")
invalid("hand-frame", "confidence-above-one", edit(HF_ONE, "/hands/0/confidence", 1.5), "/hands/0/confidence", "maximum", "`confidence` está en el intervalo [0, 1].")
invalid("hand-frame", "missing-t-capture", edit(HF_ONE, "/t_capture_ns"), "", "required", "Falta `t_capture_ns`.")
invalid("hand-frame", "joint-with-two-coordinates", edit(HF_ONE, "/hands/0/joints/3", [0.01, 0.2]), "/hands/0/joints/3", "minItems", "Cada articulación es `[x, y, z]`.")

# --------------------------------------------------------------------------------------
# peripheral-state
# --------------------------------------------------------------------------------------
COUNTERS = {"frames_ok": 152340, "cobs_errors": 0, "length_errors": 0, "crc_errors": 2, "version_errors": 0, "type_errors": 0,
            "field_errors": 0, "frames_lost": 2, "seq_anomalies": 0, "link_losses": 0}
PS_SERIAL = valid("peripheral-state", "serial-clutch-pressed", {
    "t_ns": 3046800000000, "source": "serial", **INPUTS_OK, "flags": {"watchdog_reset": False, "host_timeout": False}, "led_state": "engaged",
    "last_seq": 21268, "last_uptime_ms": 3046790, "firmware": {"fw_major": 0, "fw_minor": 1, "fw_patch": 0, "hw_rev": 1, "device_serial": 1}, "counters": COUNTERS})
PS_LOST = valid("peripheral-state", "serial-link-lost", {
    "t_ns": 3050000000000, "source": "serial", **INPUTS_LOST, "flags": {"watchdog_reset": False, "host_timeout": False}, "led_state": "engaged",
    "last_seq": 21400, "last_uptime_ms": 3049430, "firmware": {"fw_major": 0, "fw_minor": 1, "fw_patch": 0, "hw_rev": 1, "device_serial": 1},
    "counters": {**COUNTERS, "frames_ok": 152472, "link_losses": 1}})
valid("peripheral-state", "simulated-over-websocket", {
    "t_ns": 8000000000, "source": "sim_ws", **INPUTS_IDLE, "flags": {"watchdog_reset": False, "host_timeout": False}, "led_state": None,
    "last_seq": None, "last_uptime_ms": None, "firmware": None, "counters": {k: 0 for k in COUNTERS}})
invalid("peripheral-state", "lost-but-stop-not-asserted", edit(PS_LOST, "/stop_asserted", False), "/stop_asserted", "const", "Con `connected` = false la parada debe estar activa (falla segura).")
invalid("peripheral-state", "lost-but-clutch-pressed", edit(PS_LOST, "/clutch_pressed", True), "/clutch_pressed", "const", "Con `connected` = false el embrague se trata como suelto.")
invalid("peripheral-state", "negative-counter", edit(PS_SERIAL, "/counters/crc_errors", -1), "/counters/crc_errors", "minimum", "Los contadores no son negativos.")
invalid("peripheral-state", "unknown-led-state", edit(PS_SERIAL, "/led_state", "blinking"), "/led_state", "enum", "`led_state` solo admite `off`, `idle`, `engaged`, `stopped_or_fault` o `null`.")
invalid("peripheral-state", "missing-counters", edit(PS_SERIAL, "/counters"), "", "required", "Falta `counters`.")

# --------------------------------------------------------------------------------------
# gesture-event
# --------------------------------------------------------------------------------------
G_PINCH = valid("gesture-event", "pinch-start", {
    "gesture_id": 7, "gesture": "pinch", "phase": "start", "hand": "right", "tick": 1490, "frame_id": 741, "t_capture_ns": 12416666667,
    "confidence": 0.98, "acting": True, "position": PINCH_POINT_R, "params": {"aperture_m": 0.006, "strength": 0.92}})
SEP = round(math.dist(PINCH_POINT_L, PINCH_POINT_R), 6)
G_TWO = valid("gesture-event", "two-hand-pinch-update", {
    "gesture_id": 9, "gesture": "two_hand_pinch", "phase": "update", "hand": "both", "tick": 1620, "frame_id": 806, "t_capture_ns": 13500000000,
    "confidence": 0.95, "acting": True, "position": midpoint(PINCH_POINT_L, PINCH_POINT_R),
    "params": {"left": PINCH_POINT_L, "right": PINCH_POINT_R, "separation_m": SEP, "scale": 1.18, "rotation": [0.0, 0.0871557, 0.0, 0.9961947],
               "translation": [0.0, 0.01, -0.005]}})
G_FLAT_END = valid("gesture-event", "flat-hand-end", {
    "gesture_id": 11, "gesture": "flat_hand", "phase": "end", "hand": "right", "tick": 1800, "frame_id": 896, "t_capture_ns": 15000000000,
    "confidence": 0.93, "acting": False, "position": RIGHT_FLAT["joints"][0], "params": {"normal": [0.0, -1.0, 0.0], "direction": [0.0, 0.0, -1.0]},
    "end_reason": "released"})
valid("gesture-event", "point-update-not-acting", {
    "gesture_id": 12, "gesture": "point", "phase": "update", "hand": "left", "tick": 1900, "frame_id": 946, "t_capture_ns": 15833333333,
    "confidence": 0.9, "acting": False, "position": [-0.05, 0.21, 0.02], "params": {"direction": [0.0, -0.1736482, -0.9848078]}})
valid("gesture-event", "open-palm-start", {
    "gesture_id": 13, "gesture": "open_palm", "phase": "start", "hand": "right", "tick": 2000, "frame_id": 996, "t_capture_ns": 16666666667,
    "confidence": 0.97, "acting": True, "position": RIGHT_OPEN["joints"][0], "params": {"normal": [0.0, 0.0, 1.0]}})
valid("gesture-event", "grab-end-tracking-lost", {
    "gesture_id": 14, "gesture": "grab", "phase": "end", "hand": "left", "tick": 2100, "frame_id": 1046, "t_capture_ns": 17500000000,
    "confidence": 0.2, "acting": False, "position": [-0.06, 0.18, 0.04], "params": {"strength": 0.8}, "end_reason": "tracking_lost"})
invalid("gesture-event", "end-without-reason", edit(G_FLAT_END, "/end_reason"), "", "required", "Un evento con `phase` = `end` debe llevar `end_reason`.")
invalid("gesture-event", "start-with-end-reason", {**G_PINCH, "end_reason": "released"}, "", "false", "`end_reason` solo puede aparecer con `phase` = `end` (el miembro prohibido es `/end_reason`).")
invalid("gesture-event", "two-hand-pinch-with-one-hand", edit(G_TWO, "/hand", "left"), "/hand", "const", "`two_hand_pinch` exige `hand` = `both`.")
invalid("gesture-event", "pinch-with-unknown-param", edit(G_PINCH, "/params", {"aperture_m": 0.006, "strength": 0.92, "velocity": 0.1}), "/params", "additionalProperties", "`params` de `pinch` es un objeto cerrado.")
invalid("gesture-event", "gesture-id-zero", edit(G_PINCH, "/gesture_id", 0), "/gesture_id", "minimum", "`gesture_id` empieza en 1.")

# --------------------------------------------------------------------------------------
# runtime-command
# --------------------------------------------------------------------------------------
COMMANDS = {
    "set-tool": {"name": "set_tool", "params": {"tool": "resect"}},
    "set-mode": {"name": "set_mode", "params": {"mode": "rehearsal"}},
    "playback-seek-and-pause": {"name": "playback", "params": {"playing": False, "phase": 7.5}},
    "playback-half-speed": {"name": "playback", "params": {"speed": 0.5}},
    "undo": {"name": "undo", "params": {}},
    "reset-rehearsal": {"name": "reset", "params": {"scope": "rehearsal"}},
    "snapshot-save-a": {"name": "snapshot", "params": {"action": "save", "slot": "a"}},
    "start-recording": {"name": "start_recording", "params": {"label": "alternative A"}},
    "stop-recording": {"name": "stop_recording", "params": {}},
    "arm-tool": {"name": "arm_tool", "params": {"tool": "resect"}},
    "disarm-tool": {"name": "disarm_tool", "params": {}},
    "acknowledge-risk": {"name": "acknowledge_risk", "params": {"risk_id": 1}},
    "set-operator": {"name": "set_operator", "params": {"user_id": SECOND_USER}},
    "submit-plan-baseline": {"name": "submit_plan", "params": {"stage": "baseline", "plan": PLAN_BASE}},
    "submit-plan-final": {"name": "submit_plan", "params": {"stage": "final", "plan": PLAN_FINAL}},
    "submit-plan-final-skipped": {"name": "submit_plan", "params": {"stage": "final", "plan": PLAN_SKIPPED}},
    "confirm-case-identity": {"name": "confirm_case_identity", "params": dict(CASE_REF)},
    "start-session": {"name": "start_session", "params": {}},
    "end-session": {"name": "end_session", "params": {}},
}
for name, doc in COMMANDS.items():
    valid("runtime-command", name, doc)
invalid("runtime-command", "unknown-command", {"name": "pause", "params": {}}, "/name", "const", "`pause` no es una orden del contrato.")
invalid("runtime-command", "playback-without-params", {"name": "playback", "params": {}}, "/params", "minProperties", "`playback` necesita al menos un parámetro.")
invalid("runtime-command", "arm-non-destructive-tool", {"name": "arm_tool", "params": {"tool": "navigate"}}, "/params/tool", "enum", "Solo `resect` e `incise` se pueden armar.")
invalid("runtime-command", "baseline-plan-with-changed", edit(COMMANDS["submit-plan-baseline"], "/params/plan/changed", True), "/params/plan/changed", "type", "En la etapa `baseline`, `plan.changed` es siempre `null`.")
invalid("runtime-command", "final-plan-without-changed", edit(COMMANDS["submit-plan-final"], "/params/plan/changed", None), "/params/plan/changed", "type", "En la etapa `final`, si el formulario no se omitió, `plan.changed` es booleano.")
invalid("runtime-command", "operator-as-email", {"name": "set_operator", "params": {"user_id": "someone@example.invalid"}}, "/params/user_id", "pattern", "`user_id` es un identificador opaco, nunca un correo.")
invalid("runtime-command", "acknowledge-risk-zero", {"name": "acknowledge_risk", "params": {"risk_id": 0}}, "/params/risk_id", "minimum", "`risk_id` empieza en 1.")
invalid("runtime-command", "start-session-with-params", {"name": "start_session", "params": {"force": True}}, "/params", "additionalProperties", "`start_session` no tiene parámetros.")

# --------------------------------------------------------------------------------------
# view-set-description (valid examples come from the crate)
# --------------------------------------------------------------------------------------
VS8 = VIEW_SETS["rig-8-views-quilt-4x2"]
invalid("view-set-description", "matrix-with-15-elements", edit(VS8, "/views/0/view", VS8["views"][0]["view"][:15]), "/views/0/view", "minItems", "Una matriz 4×4 son 16 números.")
invalid("view-set-description", "format-version-2", edit(VS8, "/format_version", 2), "/format_version", "const", "`format_version` debe ser 1.")
invalid("view-set-description", "unknown-clip-depth", edit(VS8, "/clip_depth", "reversed_z"), "/clip_depth", "enum", "`clip_depth` solo admite `negative_one_to_one` o `zero_to_one`.")
invalid("view-set-description", "zero-columns", edit(VS8, "/quilt/params/columns", 0), "/quilt/params/columns", "minimum", "Un mosaico tiene al menos una columna.")
invalid("view-set-description", "zero-view-cone", edit(VS8, "/params/view_cone_rad", 0), "/params/view_cone_rad", "exclusiveMinimum", "La apertura del cono de vistas es mayor que 0.")
invalid("view-set-description", "missing-quilt", edit(VS8, "/quilt"), "", "required", "`quilt` es obligatorio (puede ser `null`, pero no faltar).")

# --------------------------------------------------------------------------------------
# WebSocket messages
# --------------------------------------------------------------------------------------
CASE_INFO = {**CASE_REF, "title": "Synthetic left-ventricle phantom with septal hypertrophy", "synthetic": True, "signature_verified": True,
             "phase_count": 20, "cycle_duration_ms": 1000, "has_sim_region": True, "rest_phase_index": 0}
S_HELLO = {"type": "hello", "seq": 0, "t_ns": 4210000000, "data": {
    "protocol": "starkpel-ws", "protocol_version": 1, "server": {"name": "starkpel-edge", "version": "0.1.0"}, "runtime_boot_id": BOOT_ID,
    "granted_role": "controller", "tick_rate_hz": 120, "frame_rate_hz": 60,
    "inputs": {"hand_frames_accepted": True, "peripheral_state_accepted": True, "peripheral_timeout_ms": 500, "aux_long_press_ms": 600,
               "disarm_after_clutch_released_ms": 10000},
    "binary": {"particle_positions": True, "surface_topology": True}, "session": {"ticket_required": True}, "case": CASE_INFO,
    "display": {"view_set": VS8}}}
SESSION_ACTIVE = {"state": "active", "session_id": SESSION_ID, "ticket_id": TICKET_ID, "authorized_users": USERS, "scope_note": SCOPE_NOTE,
                  "case_identity_confirmed": True, "operator": OPERATOR, "plan_baseline_submitted": True, "plan_final_submitted": False}
SESSION_NONE = {"state": "none", "session_id": None, "ticket_id": None, "authorized_users": [], "scope_note": None,
                "case_identity_confirmed": False, "operator": None, "plan_baseline_submitted": False, "plan_final_submitted": False}
SESSION_AUTH = {**SESSION_NONE, "state": "authorized", "ticket_id": TICKET_ID, "authorized_users": USERS, "scope_note": SCOPE_NOTE}
SCENE = {"type": "scene_state", "seq": 2412, "t_ns": 17008333333, "data": {
    "tick": 2041, "frame": 1020, "mode": "rehearsal", "tool": "resect", "tool_armed": True,
    "playback": {"playing": False, "phase": 0.0, "speed": 1.0, "phase_count": 20},
    "supervisor": {"state": "active", "reasons": [], "quality": "high", "configured_quality": "high", "interaction_enabled": True},
    "session": SESSION_ACTIVE, "peripheral": INPUTS_OK, "hands": [LEFT_PINCH, RIGHT_PINCH],
    "gestures": [edit(G_PINCH, "/phase", "update")], "model_transform": IDENTITY_T,
    "clip_plane": {"point": [0.0, 0.0, 0.0], "normal": [0.0, 0.0, 1.0]},
    "measurements": [MEAS_WALL, MEAS_VOLUME], "annotations": [ANNOT_MARKER, ANNOT_REGION],
    "sim": {"active": True, "particle_count": 1800, "tet_count": 7200, "removed_tet_count": 86, "topology_version": 3, "removed_volume_mm3": 2150.0,
            "dt_ms": 8.333333, "step_time_ms": 2.6, "substeps": 8, "grab_count": 0},
    "warnings": [WARNING], "pending_risks": [RISK],
    "recording": {"active": True, "take_id": 1, "label": "alternative A"},
    "history": {"can_undo": True, "snapshots": [{"slot": "a", "tick": 1700, "removed_volume_mm3": 1200.0}]},
    "input_ref": {"frame_id": 741, "t_capture_ns": 12416666667}}}
SCENE_IDLE = {"type": "scene_state", "seq": 1, "t_ns": 4226666667, "data": {
    "tick": 507, "frame": 253, "mode": "function", "tool": "navigate", "tool_armed": False,
    "playback": {"playing": True, "phase": 4.5, "speed": 1.0, "phase_count": 20},
    "supervisor": {"state": "ready", "reasons": [], "quality": "high", "configured_quality": "high", "interaction_enabled": False},
    "session": SESSION_AUTH, "peripheral": INPUTS_IDLE, "hands": [], "gestures": [], "model_transform": IDENTITY_T, "clip_plane": None,
    "measurements": [], "annotations": [],
    "sim": {"active": False, "particle_count": 1800, "tet_count": 7200, "removed_tet_count": 0, "topology_version": 0, "removed_volume_mm3": 0.0,
            "dt_ms": 8.333333, "step_time_ms": 0.0, "substeps": 8, "grab_count": 0},
    "warnings": [], "pending_risks": [], "recording": {"active": False, "take_id": None, "label": None},
    "history": {"can_undo": False, "snapshots": []}, "input_ref": None}}
SCENE_STOPPED = copy.deepcopy(SCENE)
SCENE_STOPPED["seq"], SCENE_STOPPED["t_ns"] = 2470, 17508333333
SCENE_STOPPED["data"].update({
    "tick": 2101, "frame": 1050, "tool_armed": False, "gestures": [], "input_ref": {"frame_id": 771, "t_capture_ns": 12916666667},
    "supervisor": {"state": "stopped", "reasons": ["stop_asserted"], "quality": "high", "configured_quality": "high", "interaction_enabled": False},
    "peripheral": {"connected": True, "clutch_pressed": False, "stop_asserted": True, "aux_pressed": False},
    "warnings": [WARNING, {"code": "stop_asserted", "severity": "critical", "message": "Stop is asserted.", "subject": None, "since_tick": 2100}]})


def s_event(seq: int, data: dict) -> dict:
    return {"type": "event", "seq": seq, "t_ns": 17000000000 + seq * 1000000, "data": data}


SERVER = {
    "hello": S_HELLO,
    "hello-no-case-observer": edit(edit(edit(S_HELLO, "/data/case", None), "/data/granted_role", "observer"), "/data/display/view_set", VIEW_SETS["rig-5-views-quilt-3x2"]),
    "scene-state-rehearsal-armed": SCENE, "scene-state-ready-no-session": SCENE_IDLE, "scene-state-stopped": SCENE_STOPPED,
    "latency-report": {"type": "latency_report", "seq": 2500, "t_ns": 18000000000, "data": {
        "window_start_ns": 17000000000, "window_end_ns": 18000000000, "stages": STAGES, "targets": TARGETS, "runtime_target_met": True,
        "tick_overruns": 0, "frames_emitted": 60}},
    "event-gesture": s_event(2300, {"kind": "gesture", "gesture": G_PINCH}),
    "event-supervisor-transition": s_event(2471, {"kind": "supervisor_transition", "tick": 2100, "from": "active", "to": "stopped", "reasons": ["stop_asserted"]}),
    "event-warning-raised": s_event(2410, {"kind": "warning", "action": "raised", "warning": WARNING}),
    "event-risk-raised": s_event(2411, {"kind": "risk", "action": "raised", "tick": 2040, "risk": RISK, "acknowledged_by": None}),
    "event-risk-acknowledged": s_event(2480, {"kind": "risk", "action": "acknowledged", "tick": 2160, "risk": RISK, "acknowledged_by": OPERATOR}),
    "event-session-started": s_event(40, {"kind": "session", "action": "started", "tick": 600, "session_id": SESSION_ID, "reason": None}),
    "event-session-ended": s_event(9000, {"kind": "session", "action": "ended", "tick": 21600, "session_id": SESSION_ID, "reason": "completed"}),
    "event-operator-changed": s_event(3000, {"kind": "operator_changed", "tick": 3600, "from": OPERATOR, "to": SECOND_USER}),
    "event-tool-arming": s_event(2290, {"kind": "tool_arming", "tick": 1980, "tool": "resect", "armed": True, "cause": "aux_long_press"}),
    "event-command-result-applied": s_event(41, {"kind": "command_result", "tick": 600, "origin": "ws", "ref_seq": 12, "name": "start_session",
                                                 "status": "applied", "reason": None, "result": {"session_id": SESSION_ID}}),
    "event-command-result-rejected": s_event(2285, {"kind": "command_result", "tick": 1975, "origin": "ws", "ref_seq": 55, "name": "arm_tool",
                                                    "status": "rejected", "reason": "tool_mismatch", "result": None}),
    "event-command-result-pedal": s_event(2289, {"kind": "command_result", "tick": 1980, "origin": "pedal", "ref_seq": None, "name": "arm_tool",
                                                 "status": "applied", "reason": None, "result": None}),
    "error-not-permitted": {"type": "error", "seq": 7, "t_ns": 5000000000, "data": {"code": "not_permitted", "message": "command is only accepted from the controller connection", "ref_seq": 3, "fatal": False}},
    "pong": {"type": "pong", "seq": 8, "t_ns": 5100000000, "data": {"ping_seq": 4, "ping_t_ns": 987654321}},
}
for name, doc in SERVER.items():
    valid("ws-server-message", name, doc)
invalid("ws-server-message", "armed-navigate-tool", edit(SCENE, "/data/tool", "navigate"), "/data/tool", "enum", "`tool_armed` = true solo es posible con `resect` o `incise`.")
invalid("ws-server-message", "scene-state-without-pending-risks", edit(SCENE, "/data/pending_risks"), "/data", "required", "Falta `pending_risks` en `scene_state`.")
invalid("ws-server-message", "active-supervisor-with-reasons", edit(SCENE, "/data/supervisor/reasons", ["tracking_lost"]), "/data/supervisor/reasons", "maxItems", "Con el supervisor en `active`, `reasons` está vacío.")
invalid("ws-server-message", "stopped-with-interaction-enabled", edit(SCENE_STOPPED, "/data/supervisor/interaction_enabled", True), "/data/supervisor/interaction_enabled", "const", "En `stopped`, `interaction_enabled` es false.")
invalid("ws-server-message", "active-session-without-operator", edit(SCENE, "/data/session/operator", None), "/data/session/operator", "type", "Una sesión activa siempre tiene operador.")
invalid("ws-server-message", "hello-with-null-quilt", edit(S_HELLO, "/data/display/view_set/quilt", None), "/data/display/view_set/quilt", "type", "En `hello`, `display.view_set.quilt` siempre está presente.")
invalid("ws-server-message", "event-with-unknown-kind", s_event(5, {"kind": "tool_changed", "tick": 1, "tool": "clip"}), "/data/kind", "const", "`tool_changed` no es un tipo de evento del contrato.")
invalid("ws-server-message", "rejected-command-without-reason", edit(SERVER["event-command-result-rejected"], "/data/reason", None), "/data/reason", "type", "Una orden rechazada lleva `reason`.")
invalid("ws-server-message", "negative-seq", edit(SERVER["pong"], "/seq", -1), "/seq", "minimum", "`seq` no es negativo.")
invalid("ws-server-message", "risk-raised-with-acknowledger", edit(SERVER["event-risk-raised"], "/data/acknowledged_by", OPERATOR), "/data/acknowledged_by", "type", "Un riesgo recién emitido aún no tiene quien lo reconozca.")
SCENE_PAUSED_BAD = edit(edit(SCENE_STOPPED, "/data/supervisor/state", "paused"), "/data/supervisor/reasons", ["latency_budget_exceeded"])
invalid("ws-server-message", "paused-without-pausing-condition", SCENE_PAUSED_BAD, "/data/supervisor/reasons", "contains", "En `paused`, `reasons` contiene al menos una de `tracking_lost`, `user_request` u `operator_handover`.")
invalid("ws-server-message", "ready-with-no-case-loaded", edit(SCENE_IDLE, "/data/supervisor/reasons", ["no_case_loaded"]), "/data/supervisor/reasons", "not", "`ready` significa caso y permiso presentes: `reasons` no puede contener `no_case_loaded` ni `no_session_permit`.")
invalid("ws-server-message", "idle-without-missing-case-or-permit", edit(SCENE_IDLE, "/data/supervisor/state", "idle"), "/data/supervisor/reasons", "contains", "En `idle`, `reasons` contiene `no_case_loaded` o `no_session_permit`.")
invalid("ws-server-message", "scene-state-two-right-hands", edit(SCENE, "/data/hands/0/handedness", "right"), "/data/hands", "maxContains", "Como máximo una mano por lateralidad también en `scene_state.hands`.")
invalid("ws-server-message", "hello-sim-region-without-rest-phase", edit(edit(S_HELLO, "/data/case/has_sim_region", True), "/data/case/rest_phase_index", None), "/data/case/rest_phase_index", "type", "Con `has_sim_region` = true, `rest_phase_index` es un entero.")
invalid("ws-server-message", "hello-rest-phase-without-sim-region", edit(edit(S_HELLO, "/data/case/has_sim_region", False), "/data/case/rest_phase_index", 0), "/data/case/rest_phase_index", "type", "Sin región simulable, `rest_phase_index` es `null`.")

C_HELLO = {"type": "hello", "seq": 0, "t_ns": 1200000000, "data": {"protocol": "starkpel-ws", "protocol_versions": [1],
           "client": {"name": "starkpel-simulator", "version": "0.1.0"}, "role": "controller", "binary": {"particle_positions": True, "surface_topology": True}}}
CLIENT = {
    "hello-controller": C_HELLO,
    "hello-observer-text-only": edit(edit(C_HELLO, "/data/role", "observer"), "/data/binary", {"particle_positions": False, "surface_topology": False}),
    "hand-frame": {"type": "hand_frame", "seq": 412, "t_ns": 8125000000, "data": {"frame_id": 400, "t_capture_ns": 8124000000, "source": "sim.ws", "hands": [RIGHT_PINCH]}},
    "peripheral-state-clutch-pressed": {"type": "peripheral_state", "seq": 413, "t_ns": 8130000000, "data": INPUTS_OK},
    "command-set-tool": {"type": "command", "seq": 55, "t_ns": 6000000000, "data": COMMANDS["set-tool"]},
    "command-submit-plan": {"type": "command", "seq": 20, "t_ns": 3000000000, "data": COMMANDS["submit-plan-baseline"]},
    "command-acknowledge-risk": {"type": "command", "seq": 600, "t_ns": 9000000000, "data": COMMANDS["acknowledge-risk"]},
    "ping": {"type": "ping", "seq": 4, "t_ns": 987654321, "data": {}},
}
for name, doc in CLIENT.items():
    valid("ws-client-message", name, doc)
invalid("ws-client-message", "ping-with-payload", edit(CLIENT["ping"], "/data", {"note": "hi"}), "/data", "additionalProperties", "`ping` lleva `data` vacío.")
invalid("ws-client-message", "hello-without-versions", edit(C_HELLO, "/data/protocol_versions", []), "/data/protocol_versions", "minItems", "El cliente debe ofrecer al menos una versión.")
invalid("ws-client-message", "unknown-type", {"type": "subscribe", "seq": 1, "t_ns": 1, "data": {}}, "/type", "const", "`subscribe` no es un tipo de mensaje de cliente.")
invalid("ws-client-message", "peripheral-lost-with-clutch", edit(CLIENT["peripheral-state-clutch-pressed"], "/data", {**INPUTS_LOST, "clutch_pressed": True}), "/data/clutch_pressed", "const", "Con `connected` = false el embrague debe ser false.")
invalid("ws-client-message", "command-with-unknown-name", {"type": "command", "seq": 9, "t_ns": 9, "data": {"name": "shutdown", "params": {}}}, "/data/name", "const", "`shutdown` no es una orden del contrato.")
invalid("ws-client-message", "missing-seq", edit(CLIENT["ping"], "/seq"), "", "required", "Falta `seq` en el sobre.")

# --------------------------------------------------------------------------------------
# deid-attestation, procedure-template, case-manifest
# --------------------------------------------------------------------------------------
ATTEST = valid("deid-attestation", "study-with-rejected-instances", {
    "attestation_format": 1, "attestation_id": "6f1d2c3b-4a5e-4f60-8172-93a4b5c6d7e8", "performed_at": "2026-01-10T09:12:44Z", "performed_on_premises": True,
    "tool": {"name": "starkpel-pipeline", "version": "0.1.0"}, "profile": {"name": "starkpel-basic-subset", "version": "1", "validated": False},
    "input": {"series_count": 3, "instance_count": 642},
    "actions": {"attributes_removed": 18618, "attributes_replaced": 5136, "uids_remapped": 2568, "private_attributes_removed": True, "dates_shifted": True},
    "burned_in_annotations": {"check": "declared_attribute_only", "instances_rejected": 2}, "report_sha256": sha("example de-identification report"),
    "limitations": ["Only a declared subset of the basic confidentiality profile is applied.", "Pixel data is not analysed for burned-in text.",
                    "This attestation is not a guarantee of anonymity."]})
valid("deid-attestation", "single-series", edit(edit(edit(ATTEST, "/attestation_id", "0a9b8c7d-6e5f-4a3b-9c2d-1e0f9a8b7c6d"), "/input", {"series_count": 1, "instance_count": 20}),
                                                "/burned_in_annotations/instances_rejected", 0))
invalid("deid-attestation", "performed-off-premises", edit(ATTEST, "/performed_on_premises", False), "/performed_on_premises", "const", "La desidentificación debe haberse hecho dentro de la institución.")
invalid("deid-attestation", "profile-claims-validated", edit(ATTEST, "/profile/validated", True), "/profile/validated", "const", "El conjunto de reglas no está validado; no puede declararse como tal.")
invalid("deid-attestation", "no-limitations", edit(ATTEST, "/limitations", []), "/limitations", "minItems", "Hay que declarar al menos una limitación.")
invalid("deid-attestation", "with-patient-field", {**ATTEST, "patient_name": "REDACTED"}, "", "additionalProperties", "La constancia es cerrada y no admite campos sobre el paciente.")

TEMPLATE = valid("procedure-template", "septal-myectomy-demo", {
    "template_format": 1, "template_id": "septal_myectomy", "template_version": 1, "title": "Septal myectomy rehearsal (demonstration template)",
    "clinically_validated": False, "tools_enabled": ["navigate", "clip", "measure", "annotate", "retract", "resect", "incise"],
    "rehearsal": {"allowed": True, "recommended_phase_index": 0, "motion_scale": 0.5},
    "views": [{"id": "default", "label": "Default", "model_transform": IDENTITY_T},
              {"id": "outflow_tract", "label": "Outflow tract", "model_transform": {"translation": [0.0, 0.18, 0.02], "rotation": [0.0, 0.7071068, 0.0, 0.7071068], "scale": 1.5}}],
    "default_view": "default",
    "steps": [{"id": "review_motion", "title": "Review the motion", "mode": "function", "tool": "navigate", "instructions": "Play the cycle and look at the outflow tract narrowing."},
              {"id": "measure_septum", "title": "Measure the septum", "mode": "rehearsal", "tool": "measure", "instructions": "Take the basal septal thickness."},
              {"id": "resect", "title": "Rehearse the resection", "mode": "rehearsal", "tool": "resect", "instructions": "Arm the tool, then mark and remove the planned volume."}],
    "measurement_definitions": [{"id": "septal_thickness_basal", "label": "Basal septal thickness", "kind": "wall_thickness", "landmark_id": None, "required_for_plan": True},
                                {"id": "resected_volume", "label": "Resected volume", "kind": "volume", "landmark_id": None, "required_for_plan": True},
                                {"id": "distance_to_conduction_zone", "label": "Distance to the conduction zone", "kind": "distance_to_landmark", "landmark_id": "conduction_zone", "required_for_plan": False}],
    "annotation_vocabulary": [{"id": "planned_entry", "label": "Planned entry point", "kind": "marker"}, {"id": "resection_area", "label": "Resection area", "kind": "region"}],
    "plan_approaches": [{"id": "transaortic", "label": "Transaortic"}, {"id": "other", "label": "Other"}],
    "warning_thresholds": {"min_residual_thickness_mm": 8.0, "demo_values": True}})
TEMPLATE_VIEW = valid("procedure-template", "view-only", {
    "template_format": 1, "template_id": "anatomy_review", "template_version": 2, "title": "Anatomy review without rehearsal", "clinically_validated": False,
    "tools_enabled": ["navigate", "clip", "measure", "annotate"], "rehearsal": {"allowed": False, "recommended_phase_index": 0, "motion_scale": 1.0},
    "views": [], "default_view": None, "steps": [], "measurement_definitions": [], "annotation_vocabulary": [], "plan_approaches": [],
    "warning_thresholds": {"min_residual_thickness_mm": None, "demo_values": True}})
invalid("procedure-template", "without-navigate", edit(TEMPLATE, "/tools_enabled", ["clip", "measure"]), "/tools_enabled", "contains", "`tools_enabled` debe incluir `navigate`.")
invalid("procedure-template", "claims-clinical-validation", edit(TEMPLATE, "/clinically_validated", True), "/clinically_validated", "const", "Las plantillas del prototipo no están validadas clínicamente.")
invalid("procedure-template", "motion-scale-above-one", edit(TEMPLATE, "/rehearsal/motion_scale", 2.0), "/rehearsal/motion_scale", "maximum", "`motion_scale` está en [0.05, 1].")
invalid("procedure-template", "duplicate-tool", edit(TEMPLATE, "/tools_enabled", ["navigate", "clip", "clip"]), "/tools_enabled", "uniqueItems", "Las herramientas no se repiten.")
invalid("procedure-template", "step-with-unknown-tool", edit(TEMPLATE, "/steps/0/tool", "suture"), "/steps/0/tool", "enum", "`suture` no es una herramienta del contrato.")


def blob(name: str, dtype: str, shape: list[int]) -> dict:
    return {"path": f"blobs/{name}.bin", "dtype": dtype, "shape": shape, "byte_length": 4 * math.prod(shape), "sha256": sha(f"example blob {name}")}


MANIFEST = valid("case-manifest", "synthetic-phantom", {
    "bundle_format": 1, "case_id": CASE_ID, "case_version": CASE_VERSION, "title": CASE_INFO["title"], "created_at": "2026-01-12T10:00:00Z", "synthetic": True,
    "source": {"kind": "synthetic_phantom", "generator": "starkpel-pipeline phantom", "generator_version": "0.1.0"}, "deid_attestation": None, "units": "m",
    "anatomy": {"cycle": {"phase_count": 20, "cycle_duration_ms": 1000, "phase_labels": [{"phase_index": 0, "label": "end_diastole"}, {"phase_index": 7, "label": "end_systole"}]},
                "surfaces": [{"id": "lv_endocardium", "label": "Left ventricular endocardium", "positions": "lv_endo_positions", "indices": "lv_endo_indices",
                              "display": {"color": [0.8, 0.25, 0.25], "opacity": 1.0}},
                             {"id": "wall_outer", "label": "Outer wall surface", "positions": "wall_outer_positions", "indices": "wall_outer_indices",
                              "display": {"color": [0.85, 0.6, 0.55], "opacity": 0.35}}]},
    "sim_region": {"nodes": "sim_nodes", "tetrahedra": "sim_tets", "fixed_nodes": "sim_fixed", "rest_phase_index": 0, "replaces_surfaces": ["wall_outer"],
                   "material": {"model": "xpbd_isotropic", "density_kg_m3": 1060.0, "distance_compliance": 1e-07, "volume_compliance": 1e-09, "validated": False,
                                "note": "Placeholder values chosen for a stable demonstration; not measured on tissue."}},
    "landmarks": [
        {"id": "aortic_annulus_ref", "label": "Aortic annulus (reference)", "role": "reference", "kind": "advisory",
         "geometry": {"type": "polyline", "points": [[0.012, 0.03, 0.0], [0.0, 0.03, 0.012], [-0.012, 0.03, 0.0], [0.0, 0.03, -0.012]], "closed": True},
         "uncertainty_margin_m": 0.0, "origin": "synthetic", "demo_value": True},
        {"id": "conduction_zone", "label": "Conduction tissue risk zone", "role": "risk_structure", "kind": "hard_limit",
         "geometry": {"type": "sphere", "center": CZ_CENTER, "radius_m": CZ_RADIUS}, "uncertainty_margin_m": 0.003, "origin": "synthetic", "demo_value": True},
        {"id": "mitral_apparatus", "label": "Mitral apparatus region", "role": "risk_structure", "kind": "advisory",
         "geometry": {"type": "point", "position": [-0.01, -0.005, 0.015]}, "uncertainty_margin_m": 0.008, "origin": "synthetic", "demo_value": True}],
    "procedure_template": TEMPLATE,
    "blobs": {"lv_endo_positions": blob("lv_endo_positions", "f32", [20, 2562, 3]), "lv_endo_indices": blob("lv_endo_indices", "u32", [5120, 3]),
              "wall_outer_positions": blob("wall_outer_positions", "f32", [20, 2562, 3]), "wall_outer_indices": blob("wall_outer_indices", "u32", [5120, 3]),
              "sim_nodes": blob("sim_nodes", "f32", [1800, 3]), "sim_tets": blob("sim_tets", "u32", [7200, 4]), "sim_fixed": blob("sim_fixed", "u32", [240])},
    "signing": {"key_id": SIG["key_id"], "algorithm": "ed25519"}})
MANIFEST_STUDY = valid("case-manifest", "deidentified-study-view-only", {
    "bundle_format": 1, "case_id": "2b6c0d1e-7f80-4a91-b2c3-d4e5f6a7b8c9", "case_version": 3, "title": "Library case 0007 (de-identified, static)",
    "created_at": "2026-01-11T16:20:00Z", "synthetic": False,
    "source": {"kind": "deidentified_study", "generator": "starkpel-pipeline bundle", "generator_version": "0.1.0"}, "deid_attestation": ATTEST, "units": "m",
    "anatomy": {"cycle": {"phase_count": 1, "cycle_duration_ms": 1000, "phase_labels": []},
                "surfaces": [{"id": "surface_0", "label": "Surface", "positions": "surface_0_positions", "indices": "surface_0_indices",
                              "display": {"color": [0.7, 0.7, 0.7], "opacity": 1.0}}]},
    "sim_region": None, "landmarks": [], "procedure_template": TEMPLATE_VIEW,
    "blobs": {"surface_0_positions": blob("surface_0_positions", "f32", [1, 10242, 3]), "surface_0_indices": blob("surface_0_indices", "u32", [20480, 3])},
    "signing": {"key_id": SIG["key_id"], "algorithm": "ed25519"}})
invalid("case-manifest", "synthetic-with-attestation", edit(MANIFEST, "/deid_attestation", ATTEST), "/deid_attestation", "type", "Un fantoma sintético lleva `deid_attestation` = `null`.")
invalid("case-manifest", "study-without-attestation", edit(MANIFEST_STUDY, "/deid_attestation", None), "/deid_attestation", "type", "Un caso derivado de un estudio exige la constancia de desidentificación.")
invalid("case-manifest", "study-flagged-synthetic", edit(MANIFEST_STUDY, "/synthetic", True), "/synthetic", "const", "`synthetic` es true solo si `source.kind` = `synthetic_phantom`.")
invalid("case-manifest", "units-in-millimetres", edit(MANIFEST, "/units", "mm"), "/units", "const", "La unidad del paquete es siempre el metro.")
invalid("case-manifest", "blob-path-traversal", edit(MANIFEST, "/blobs/sim_nodes/path", "../sim_nodes.bin"), "/blobs/sim_nodes/path", "pattern", "`path` debe tener la forma `blobs/<name>.bin`.")
invalid("case-manifest", "bundle-format-2", edit(MANIFEST, "/bundle_format", 2), "/bundle_format", "const", "Formato de paquete desconocido.")
invalid("case-manifest", "material-claims-validated", edit(MANIFEST, "/sim_region/material/validated", True), "/sim_region/material/validated", "const", "Los parámetros de material no están validados.")
invalid("case-manifest", "blob-dtype-f64", edit(MANIFEST, "/blobs/sim_nodes/dtype", "f64"), "/blobs/sim_nodes/dtype", "enum", "Solo existen los tipos `f32` y `u32`.")
invalid("case-manifest", "hard-limit-landmark-not-a-sphere", edit(MANIFEST, "/landmarks/2/kind", "hard_limit"), "/landmarks/2/geometry/type", "const", "Una marca `hard_limit` necesita un volumen: su geometría es una esfera, no un punto ni una polilínea.")

# --------------------------------------------------------------------------------------
# session-log-record
# --------------------------------------------------------------------------------------


def rec(seq: int, t_ns: int, kind: str, data: dict) -> dict:
    return {"seq": seq, "t_ns": t_ns, "kind": kind, "data": data, "prev": PREV}


for i, line in enumerate(LOG_LINES):
    valid("session-log-record", f"vector-{i}-{line['kind'].replace('_', '-')}", line)
RECORDS = {
    "sim-config-latency-degrade": rec(410, 9100000000, "sim_config", {"tick": 1092, "quality": "medium", "substeps": 4, "cause": "latency_degrade"}),
    "gesture-event": rec(520, 12425000000, "gesture_event", {"event": G_PINCH}),
    "supervisor-transition": rec(700, 17500000000, "supervisor", {"tick": 2100, "from": "active", "to": "stopped", "reasons": ["stop_asserted"]}),
    "metric-pointing-error": rec(640, 15000000000, "metric", {"tick": 1800, "name": "pointing.error_norm", "value": 0.0031, "unit": "m",
                                                               "attrs": {"target": "septal_thickness_basal", "hand": "right", "motion_scale": 0.5}}),
    "metric-plan-baseline": rec(12, 5100000000, "metric", {"tick": 612, "name": "plan_baseline", "operator": OPERATOR, "plan": PLAN_BASE}),
    "metric-plan-final": rec(900, 179000000000, "metric", {"tick": 21480, "name": "plan_final", "operator": OPERATOR, "plan": PLAN_FINAL}),
    "annotation-created": rec(300, 7500000000, "annotation", {"tick": 900, "action": "created", "annotation": ANNOT_MARKER}),
    "measurement-created": rec(560, 12500000000, "measurement", {"tick": 1500, "action": "created", "measurement": MEAS_WALL}),
    "operator-change": rec(800, 30000000000, "operator_change", {"tick": 3600, "from": OPERATOR, "to": SECOND_USER}),
    "tool-arming-armed": rec(660, 16500000000, "tool_arming", {"tick": 1980, "tool": "resect", "armed": True, "cause": "aux_long_press"}),
    "tool-arming-disarmed": rec(701, 17500000000, "tool_arming", {"tick": 2100, "tool": "resect", "armed": False, "cause": "stop_asserted"}),
    "risk-event-perforation": rec(680, 17000000000, "risk_event", {"risk": RISK}),
    "risk-ack": rec(720, 18000000000, "risk_ack", {"tick": 2160, "risk_id": 1, "acknowledged_by": OPERATOR}),
    "command-from-pedal": rec(659, 16500000000, "command", {"tick": 1980, "origin": "pedal", "command": COMMANDS["arm-tool"], "status": "applied", "reason": None}),
    "command-rejected": rec(650, 16000000000, "command", {"tick": 1920, "origin": "ws", "command": COMMANDS["set-mode"], "status": "rejected", "reason": "supervisor_blocked"}),
}
for name, doc in RECORDS.items():
    valid("session-log-record", name, doc)
invalid("session-log-record", "prev-too-short", edit(RECORDS["risk-ack"], "/prev", "abc123"), "/prev", "pattern", "`prev` son 64 caracteres hexadecimales en minúsculas.")
invalid("session-log-record", "unknown-kind", rec(5, 1, "tool_changed", {"tick": 1, "tool": "clip"}), "/kind", "const", "`tool_changed` no es un tipo de registro del contrato.")
invalid("session-log-record", "applied-command-with-reason", edit(RECORDS["command-from-pedal"], "/data/reason", "no_session"), "/data/reason", "type", "Una orden aplicada lleva `reason` = `null`.")
invalid("session-log-record", "session-end-count-one", edit(LOG_LINES[5], "/data/record_count", 1), "/data/record_count", "minimum", "Un registro cerrado tiene al menos dos registros (`session_start` y `session_end`).")
invalid("session-log-record", "session-start-identity-not-confirmed", edit(LOG_LINES[0], "/data/case_identity_confirmed", False), "/data/case_identity_confirmed", "const", "No hay sesión sin confirmación de la identidad del caso.")
invalid("session-log-record", "numeric-sample-with-reserved-name", edit(RECORDS["metric-pointing-error"], "/data/name", "plan_final"), "/data/name", "not", "`plan_final` está reservado para el formulario de plan.")
invalid("session-log-record", "baseline-plan-with-changed", edit(RECORDS["metric-plan-baseline"], "/data/plan/changed", False), "/data/plan/changed", "type", "En `plan_baseline`, `plan.changed` es siempre `null`.")
invalid("session-log-record", "missing-prev", edit(RECORDS["risk-ack"], "/prev"), "", "required", "Falta `prev`.")

# --------------------------------------------------------------------------------------
# MQTT
# --------------------------------------------------------------------------------------
PRESENCE = {"online": {"status": "online", "reason": "connected", "connected_at": "2026-01-15T08:00:02Z", "agent_version": "0.1.0"},
            "offline-graceful-shutdown": {"status": "offline", "reason": "graceful_shutdown", "connected_at": "2026-01-15T08:00:02Z", "agent_version": "0.1.0"},
            "offline-last-will": {"status": "offline", "reason": "connection_lost", "connected_at": "2026-01-15T08:00:02Z", "agent_version": "0.1.0"}}
for name, doc in PRESENCE.items():
    valid("presence", name, doc)
invalid("presence", "online-with-loss-reason", edit(PRESENCE["online"], "/reason", "connection_lost"), "/reason", "const", "`online` solo admite `reason` = `connected`.")
invalid("presence", "unknown-status", edit(PRESENCE["online"], "/status", "away"), "/status", "enum", "`status` es `online` u `offline`.")
invalid("presence", "missing-agent-version", edit(PRESENCE["online"], "/agent_version"), "", "required", "Falta `agent_version`.")

DESIRED = valid("shadow-desired", "one-case-one-ticket", {
    "version": 12, "sim": {"quality": "high"}, "telemetry": {"period_s": 10}, "cases": [CASE_REF], "software": {"channel": "stable", "target_version": None},
    "tickets": [TICKET_ENV], "revoked_ticket_ids": [], "withdrawn_cases": []})
valid("shadow-desired", "withdrawn-case-and-revoked-ticket", {
    "version": 13, "sim": {"quality": "medium"}, "telemetry": {"period_s": 30}, "cases": [], "software": {"channel": "beta", "target_version": "0.2.0"},
    "tickets": [], "revoked_ticket_ids": [TICKET_ID], "withdrawn_cases": [{"case_id": CASE_ID, "case_version": CASE_VERSION, "withdrawn_at": "2026-01-15T18:05:00Z"}]})
valid("shadow-desired", "with-unknown-top-level-member", {**DESIRED, "version": 14, "display_brightness": {"level": 0.8}})
invalid("shadow-desired", "version-zero", edit(DESIRED, "/version", 0), "/version", "minimum", "`version` empieza en 1.")
invalid("shadow-desired", "unknown-quality", edit(DESIRED, "/sim/quality", "ultra"), "/sim/quality", "enum", "`quality` es `low`, `medium` o `high`.")
invalid("shadow-desired", "nested-unknown-member", edit(DESIRED, "/sim", {"quality": "high", "substeps": 16}), "/sim", "additionalProperties", "El punto de extensión es solo el nivel superior; los objetos anidados son cerrados.")
invalid("shadow-desired", "ticket-with-padding", edit(DESIRED, "/tickets/0/sig", TICKET_ENV["sig"][:-2] + "=="), "/tickets/0/sig", "pattern", "base64url sin relleno: la firma son 86 caracteres.")
invalid("shadow-desired", "uppercase-extension-member", {**DESIRED, "DisplayBrightness": 1}, "", "pattern", "Los nombres de los miembros de nivel superior van en minúsculas con guiones bajos.")
invalid("shadow-desired", "missing-withdrawn-cases", edit(DESIRED, "/withdrawn_cases"), "", "required", "Falta `withdrawn_cases` (puede estar vacío, pero no faltar).")

REPORTED = valid("shadow-reported", "steady-state-synced", {
    "version": 431, "desired_version_applied": 12, "desired_ignored_fields": [], "desired_error": None, "sim": {"quality": "high"}, "telemetry": {"period_s": 10},
    "cases": [{**CASE_REF, "sync_state": "synced", "bytes_done": 1433856, "bytes_total": 1433856, "error": None}],
    "tickets": [{"payload_sha256": SIG["documents"][0]["payload_sha256"], "ticket_id": TICKET_ID, "status": "accepted", "error": None, "revoked": False}],
    "software": {"channel": "stable", "version": "0.1.0", "ota_state": "idle", "ota_target_version": None, "ota_error": None},
    "peripheral": {"connected": True, "stop_asserted": False, "fw_version": "0.1.0", "hw_rev": 1, "device_serial": 1, "watchdog_reset": False, "host_timeout": False},
    "runtime": {"state": "session_active", "version": "0.1.0", "session_id": SESSION_ID, "active_case": CASE_REF},
    "storage": {"total_bytes": 512000000000, "free_bytes": 401000000000, "case_store_bytes": 1433856, "queue_bytes": 0, "queue_messages": 0, "pending_session_logs": 0}})
valid("shadow-reported", "downloading-with-problems", {
    "version": 12, "desired_version_applied": 14, "desired_ignored_fields": ["display_brightness"],
    "desired_error": {"version": 15, "code": "invalid_message", "message": "telemetry.period_s: 0 is less than the minimum of 1"},
    "sim": {"quality": "medium"}, "telemetry": {"period_s": 30},
    "cases": [{**CASE_REF, "sync_state": "downloading", "bytes_done": 524288, "bytes_total": 1433856, "error": None},
              {"case_id": "2b6c0d1e-7f80-4a91-b2c3-d4e5f6a7b8c9", "case_version": 3, "manifest_sha256": sha("another manifest"), "sync_state": "failed",
               "bytes_done": 0, "bytes_total": None, "error": "unknown_key"}],
    "tickets": [{"payload_sha256": sha("unparseable payload"), "ticket_id": None, "status": "rejected", "error": "signature_invalid", "revoked": False}],
    "software": {"channel": "beta", "version": "0.1.0", "ota_state": "failed", "ota_target_version": "0.2.0", "ota_error": "hash_mismatch: artifact starkpel-edge-0.2.0.bin"},
    "peripheral": {"connected": False, "stop_asserted": True, "fw_version": None, "hw_rev": None, "device_serial": None, "watchdog_reset": False, "host_timeout": False},
    "runtime": {"state": "idle", "version": "0.1.0", "session_id": None, "active_case": None},
    "storage": {"total_bytes": 512000000000, "free_bytes": 400000000000, "case_store_bytes": 524288, "queue_bytes": 18432, "queue_messages": 42, "pending_session_logs": 1}})
invalid("shadow-reported", "failed-case-without-error", edit(edit(REPORTED, "/cases/0/sync_state", "failed"), "/cases/0/error", None), "/cases/0/error", "type", "Un caso en `failed` lleva código de error.")
invalid("shadow-reported", "accepted-ticket-with-error", edit(REPORTED, "/tickets/0/error", "wrong_device"), "/tickets/0/error", "type", "Un boleto aceptado lleva `error` = `null`.")
invalid("shadow-reported", "peripheral-lost-without-stop", edit(REPORTED, "/peripheral", {**REPORTED["peripheral"], "connected": False}), "/peripheral/stop_asserted", "const", "Sin enlace con el periférico, la parada efectiva es activa.")
invalid("shadow-reported", "missing-ignored-fields", edit(REPORTED, "/desired_ignored_fields"), "", "required", "Falta `desired_ignored_fields`.")
invalid("shadow-reported", "unknown-ota-state", edit(REPORTED, "/software/ota_state", "installing"), "/software/ota_state", "enum", "`installing` no es un estado de OTA del contrato.")

METRICS = valid("telemetry-metrics", "session-active", {
    "period_s": 10, "uptime_s": 3050, "system": {"cpu_load_ratio": 0.41, "mem_used_bytes": 6200000000, "mem_total_bytes": 32000000000, "temperature_c": 61.5},
    "runtime": {"state": "session_active", "ticks_total": 366000, "tick_overruns_total": 3, "frames_emitted_total": 183000, "ws_clients": 2},
    "tracking": {"hand_frames_total": 182400, "tracking_losses_total": 4},
    "peripheral": {"connected": True, "frames_ok_total": 152340, "frames_rejected_total": 2, "link_losses_total": 0},
    "queue": {"pending_messages": 0, "pending_bytes": 0, "dropped_total": 0}, "mqtt": {"reconnects_total": 1, "discarded_total": 0}})
valid("telemetry-metrics", "idle-without-system-sensors", {
    "period_s": 30, "uptime_s": 60, "system": {"cpu_load_ratio": None, "mem_used_bytes": None, "mem_total_bytes": None, "temperature_c": None},
    "runtime": {"state": "idle", "ticks_total": 7200, "tick_overruns_total": 0, "frames_emitted_total": 3600, "ws_clients": 0},
    "tracking": {"hand_frames_total": 0, "tracking_losses_total": 0},
    "peripheral": {"connected": False, "frames_ok_total": 0, "frames_rejected_total": 0, "link_losses_total": 0},
    "queue": {"pending_messages": 42, "pending_bytes": 18432, "dropped_total": 0}, "mqtt": {"reconnects_total": 0, "discarded_total": 1}})
invalid("telemetry-metrics", "cpu-load-above-one", edit(METRICS, "/system/cpu_load_ratio", 1.5), "/system/cpu_load_ratio", "maximum", "`cpu_load_ratio` está en [0, 1].")
invalid("telemetry-metrics", "negative-counter", edit(METRICS, "/runtime/ticks_total", -5), "/runtime/ticks_total", "minimum", "Los contadores no son negativos.")
invalid("telemetry-metrics", "ws-clients-as-string", edit(METRICS, "/runtime/ws_clients", "2"), "/runtime/ws_clients", "type", "`ws_clients` es un entero.")
invalid("telemetry-metrics", "missing-mqtt", edit(METRICS, "/mqtt"), "", "required", "Falta `mqtt`.")

LATENCY = valid("telemetry-latency", "session-window", {"window_start": "2026-01-15T14:30:40Z", "window_s": 10, "session_id": SESSION_ID,
                                                        "stages": [{**s, "count": s["count"] * 10} for s in STAGES], "targets": TARGETS, "runtime_target_met": True})
valid("telemetry-latency", "no-samples", {"window_start": "2026-01-15T08:01:00Z", "window_s": 10, "session_id": None, "stages": [], "targets": TARGETS, "runtime_target_met": None})
invalid("telemetry-latency", "unknown-stage", edit(LATENCY, "/stages/0/stage", "display_scanout"), "/stages/0/stage", "enum", "El runtime no mide la pantalla: `display_scanout` no es una etapa del contrato.")
invalid("telemetry-latency", "stage-without-samples", edit(LATENCY, "/stages/1/count", 0), "/stages/1/count", "minimum", "Una etapa sin muestras se omite; `count` es al menos 1.")
invalid("telemetry-latency", "fractional-microseconds", edit(LATENCY, "/stages/0/p95_us", 2100.5), "/stages/0/p95_us", "type", "Las duraciones son microsegundos enteros.")
invalid("telemetry-latency", "zero-window", edit(LATENCY, "/window_s", 0), "/window_s", "minimum", "La ventana dura al menos 1 s.")

EVENTS = {
    "session-started": {"event": "session_started", "event_id": "e1a2b3c4-d5e6-4f70-8192-a3b4c5d6e7f8", "occurred_at": "2026-01-15T14:30:00Z",
                        "session_id": SESSION_ID, "case": CASE_REF, "ticket_id": TICKET_ID, "operator": OPERATOR},
    "session-ended": {"event": "session_ended", "event_id": "f2b3c4d5-e6f7-4081-92a3-b4c5d6e7f809", "occurred_at": "2026-01-15T14:33:00Z",
                      "session_id": SESSION_ID, "reason": "completed", "duration_s": 180.0, "record_count": 10954, "last_record_sha256": sha("example last line")},
    "alarm-raised": {"event": "alarm", "event_id": "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d", "occurred_at": "2026-01-15T14:31:10Z", "code": "peripheral_lost",
                     "severity": "critical", "state": "raised", "message": "No valid STATUS frame for more than 100 ms.", "session_id": SESSION_ID},
    "alarm-cleared": {"event": "alarm", "event_id": "1b2c3d4e-5f60-4b7c-9d8e-0f1a2b3c4d5e", "occurred_at": "2026-01-15T14:31:12Z", "code": "peripheral_lost",
                      "severity": "critical", "state": "cleared", "message": "Peripheral link restored.", "session_id": SESSION_ID},
}
for name, doc in EVENTS.items():
    valid("device-event", name, doc)
invalid("device-event", "unknown-event", {**EVENTS["alarm-raised"], "event": "reboot"}, "/event", "const", "`reboot` no es un evento del contrato.")
invalid("device-event", "unknown-alarm-code", edit(EVENTS["alarm-raised"], "/code", "coffee_spilled"), "/code", "enum", "Código de alarma desconocido.")
invalid("device-event", "session-ended-with-one-record", edit(EVENTS["session-ended"], "/record_count", 1), "/record_count", "minimum", "Un registro cerrado tiene al menos dos registros.")
invalid("device-event", "operator-as-email", edit(EVENTS["session-started"], "/operator", "someone@example.invalid"), "/operator", "pattern", "`operator` es un identificador opaco, nunca un correo.")

REQ_TIMES = {"issued_at": "2026-01-15T09:00:00Z", "expires_at": "2026-01-15T09:05:00Z"}
REQUESTS = {
    "ping": {"cmd_id": CMD_ID, "name": "ping", "params": {}, **REQ_TIMES},
    "sync-cases": {"cmd_id": "c5b8d3e2-1f60-4b7c-9d0e-2f3a4b5c6d7e", "name": "sync_cases", "params": {"reverify": True}, **REQ_TIMES},
    "run-self-test": {"cmd_id": "d6c9e4f3-2071-4c8d-ae1f-3a4b5c6d7e8f", "name": "run_self_test", "params": {"tests": ["peripheral", "storage", "clock"]}, **REQ_TIMES},
    "collect-diagnostics": {"cmd_id": "e7daf504-3182-4d9e-bf20-4b5c6d7e8f90", "name": "collect_diagnostics", "params": {"include_logs": True, "max_bytes": 10485760}, **REQ_TIMES},
    "start-ota": {"cmd_id": "f8eb0615-4293-4eaf-8031-5c6d7e8f9001", "name": "start_ota", "params": {"manifest": OTA_ENV}, **REQ_TIMES},
}
for name, doc in REQUESTS.items():
    valid("command-request", name, doc)
invalid("command-request", "unknown-name", edit(REQUESTS["ping"], "/name", "reboot"), "/name", "enum", "`reboot` no es un comando del MVP; la mesa responde `rejected` con `unknown_command`.")
invalid("command-request", "self-test-without-tests", edit(REQUESTS["run-self-test"], "/params/tests", []), "/params/tests", "minItems", "`run_self_test` necesita al menos una comprobación.")
invalid("command-request", "ping-with-params", edit(REQUESTS["ping"], "/params", {"echo": "x"}), "/params", "additionalProperties", "`ping` no tiene parámetros.")
invalid("command-request", "ota-manifest-without-signature", edit(REQUESTS["start-ota"], "/params/manifest/sig"), "/params/manifest", "required", "El manifiesto OTA viaja en un sobre firmado completo.")
invalid("command-request", "uppercase-cmd-id", edit(REQUESTS["ping"], "/cmd_id", CMD_ID.upper()), "/cmd_id", "pattern", "`cmd_id` es un UUID en minúsculas.")

RESPONSES = {
    "accepted": {"cmd_id": REQUESTS["sync-cases"]["cmd_id"], "status": "accepted", "detail": {"code": "ok", "message": ""}, "finished_at": None},
    "succeeded-sync-cases": {"cmd_id": REQUESTS["sync-cases"]["cmd_id"], "status": "succeeded", "detail": {"code": "ok", "message": "", "result": {"synced": 1, "failed": 0}},
                             "finished_at": "2026-01-15T09:00:41Z"},
    "succeeded-ping": {"cmd_id": CMD_ID, "status": "succeeded", "detail": {"code": "ok", "message": ""}, "finished_at": "2026-01-15T09:00:01Z"},
    "rejected-unknown-command": {"cmd_id": "09fc1726-53a4-4fb0-9142-6d7e8f900112", "status": "rejected",
                                 "detail": {"code": "unknown_command", "message": "command name 'reboot' is not supported"}, "finished_at": "2026-01-15T09:00:01Z"},
    "failed-self-test": {"cmd_id": REQUESTS["run-self-test"]["cmd_id"], "status": "failed",
                         "detail": {"code": "self_test_failed", "message": "1 of 3 tests failed", "result": {"tests": {"peripheral": "fail", "storage": "pass", "clock": "pass"}}},
                         "finished_at": "2026-01-15T09:00:07Z"},
    "expired": {"cmd_id": REQUESTS["collect-diagnostics"]["cmd_id"], "status": "expired", "detail": {"code": "expired", "message": "received after expires_at"},
                "finished_at": "2026-01-15T09:06:30Z"},
}
for name, doc in RESPONSES.items():
    valid("command-response", name, doc)
invalid("command-response", "accepted-with-finish-time", edit(RESPONSES["accepted"], "/finished_at", "2026-01-15T09:00:01Z"), "/finished_at", "type", "`accepted` no es terminal: `finished_at` = `null`.")
invalid("command-response", "succeeded-without-finish-time", edit(RESPONSES["succeeded-ping"], "/finished_at", None), "/finished_at", "type", "Una respuesta terminal lleva `finished_at`.")
invalid("command-response", "unknown-status", edit(RESPONSES["succeeded-ping"], "/status", "done"), "/status", "enum", "`done` no es un estado del contrato.")
invalid("command-response", "code-with-spaces", edit(RESPONSES["succeeded-ping"], "/detail/code", "All Good"), "/detail/code", "pattern", "`code` es un identificador en minúsculas con guiones bajos.")


def envelope(schema: str, seq: int, ts: str, data: dict, boot_id: str = BOOT_ID) -> dict:
    return {"schema": schema, "tenant_id": TENANT, "device_id": DEVICE, "boot_id": boot_id, "seq": seq, "ts": ts, "data": data}


ENVELOPES = {
    "presence-online": envelope("presence/1", 0, "2026-01-15T08:00:02Z", PRESENCE["online"]),
    "presence-last-will": envelope("presence/1", 1, "2026-01-15T08:00:02Z", PRESENCE["offline-last-will"]),
    "state-reported": envelope("shadow-reported/1", 2, "2026-01-15T08:00:03Z", REPORTED),
    "state-desired": envelope("shadow-desired/1", 118, "2026-01-15T07:55:00Z", DESIRED, CLOUD_BOOT_ID),
    "telemetry-metrics": envelope("telemetry-metrics/1", 640, "2026-01-15T14:30:50Z", METRICS),
    "telemetry-latency": envelope("telemetry-latency/1", 641, "2026-01-15T14:30:50Z", LATENCY),
    "event-session-started": envelope("device-event/1", 600, "2026-01-15T14:30:00Z", EVENTS["session-started"]),
    "command-request-start-ota": envelope("command-request/1", 140, "2026-01-15T09:00:00Z", REQUESTS["start-ota"], CLOUD_BOOT_ID),
    "command-response-succeeded": envelope("command-response/1", 12, "2026-01-15T09:00:01Z", RESPONSES["succeeded-ping"]),
}
for name, doc in ENVELOPES.items():
    valid("mqtt-envelope", name, doc)
ENV_P = ENVELOPES["presence-online"]
invalid("mqtt-envelope", "unknown-schema-version", edit(ENV_P, "/schema", "presence/2"), "/schema", "enum", "Versión de esquema desconocida: el receptor descarta el mensaje.")
invalid("mqtt-envelope", "data-does-not-match-schema", edit(ENVELOPES["telemetry-metrics"], "/data", PRESENCE["online"]), "/data", "required", "`data` no tiene la forma que anuncia `schema`.")
invalid("mqtt-envelope", "tenant-with-slash", edit(ENV_P, "/tenant_id", "demo/tenant"), "/tenant_id", "pattern", "`tenant_id` debe ser un único nivel de tópico.")
invalid("mqtt-envelope", "missing-boot-id", edit(ENV_P, "/boot_id"), "", "required", "Falta `boot_id`.")
invalid("mqtt-envelope", "timestamp-with-offset", edit(ENV_P, "/ts", "2026-01-15T09:00:02+01:00"), "/ts", "pattern", "`ts` va en UTC con sufijo `Z`.")
invalid("mqtt-envelope", "extra-member", {**ENV_P, "trace_id": "abc"}, "", "additionalProperties", "El sobre es cerrado.")

# --------------------------------------------------------------------------------------
# Signed documents
# --------------------------------------------------------------------------------------
valid("signed-envelope", "rehearsal-ticket", TICKET_ENV)
valid("signed-envelope", "ota-manifest", OTA_ENV)
invalid("signed-envelope", "signature-with-padding", edit(TICKET_ENV, "/sig", TICKET_ENV["sig"] + "=="), "/sig", "pattern", "base64url sin relleno: la firma son exactamente 86 caracteres.")
invalid("signed-envelope", "standard-base64-alphabet", edit(TICKET_ENV, "/payload", "+/" + TICKET_ENV["payload"][2:]), "/payload", "pattern", "El alfabeto es el de base64url (`-` y `_`), no el estándar (`+` y `/`).")
invalid("signed-envelope", "missing-key-id", edit(TICKET_ENV, "/key_id"), "", "required", "Falta `key_id`.")
invalid("signed-envelope", "extra-algorithm-member", {**TICKET_ENV, "alg": "ed25519"}, "", "additionalProperties", "El sobre es cerrado: el algoritmo es siempre Ed25519 y no se declara.")

valid("rehearsal-ticket", "two-users-with-scope-note", TICKET)
valid("rehearsal-ticket", "single-surgeon-empty-scope-note", {**TICKET, "ticket_id": "8b2c6d2f-69c2-4b4a-9d64-1f7a3a1bae22", "authorized_users": [USERS[0]], "scope_note": "",
                                                                "not_before": "2026-02-01T07:00:00Z", "not_after": "2026-02-01T19:00:00Z", "issued_at": "2026-01-31T16:00:00Z"})
invalid("rehearsal-ticket", "no-authorized-users", edit(TICKET, "/authorized_users", []), "/authorized_users", "minItems", "Un boleto autoriza al menos a un usuario.")
invalid("rehearsal-ticket", "device-role", edit(TICKET, "/authorized_users/0/role", "device"), "/authorized_users/0/role", "enum", "Solo los roles humanos de un *tenant* pueden autorizarse.")
invalid("rehearsal-ticket", "missing-scope-note", edit(TICKET, "/scope_note"), "", "required", "Falta `scope_note` (puede estar vacío, pero no faltar).")
invalid("rehearsal-ticket", "ticket-format-2", edit(TICKET, "/ticket_format", 2), "/ticket_format", "const", "Formato de boleto desconocido.")
invalid("rehearsal-ticket", "local-time-without-zone", edit(TICKET, "/not_before", "2026-01-15T08:00:00"), "/not_before", "pattern", "Las horas van en UTC con sufijo `Z`.")

valid("ota-manifest", "beta-release", OTA)
valid("ota-manifest", "two-artifacts-downgrade-allowed", {**OTA, "release_id": "d3e2c8b1-a04f-4c8d-9b66-4f2a1e0d9c8b", "channel": "dev", "version": "0.1.1-rc.1", "min_current_version": None,
                                                           "allow_downgrade": True,
                                                           "artifacts": [{"name": "starkpel-edge", "url": "https://updates.example.invalid/starkpel-edge/0.1.1-rc.1/starkpel-edge", "size_bytes": 20971520, "sha256": sha("artifact a")},
                                                                         {"name": "assets.tar", "url": "https://updates.example.invalid/starkpel-edge/0.1.1-rc.1/assets.tar", "size_bytes": 4096, "sha256": sha("artifact b")}]})
invalid("ota-manifest", "unknown-component", edit(OTA, "/component", "pedal-firmware"), "/component", "enum", "La versión 1 solo actualiza `starkpel-edge`.")
invalid("ota-manifest", "no-artifacts", edit(OTA, "/artifacts", []), "/artifacts", "minItems", "Un manifiesto tiene al menos un artefacto.")
invalid("ota-manifest", "ftp-url", edit(OTA, "/artifacts/0/url", "ftp://updates.example.invalid/starkpel-edge.bin"), "/artifacts/0/url", "pattern", "Solo se admiten URL `http` o `https`.")
invalid("ota-manifest", "empty-artifact", edit(OTA, "/artifacts/0/size_bytes", 0), "/artifacts/0/size_bytes", "minimum", "Un artefacto no puede estar vacío.")
invalid("ota-manifest", "two-part-version", edit(OTA, "/version", "1.0"), "/version", "pattern", "La versión sigue el formato MAJOR.MINOR.PATCH.")

# --------------------------------------------------------------------------------------
# input-script
# --------------------------------------------------------------------------------------
SCRIPT = valid("input-script", "pinch-and-retract", {
    "script_format": 1, "name": "pinch-and-retract", "description": "Opens a session, enters rehearsal mode, pinches the septal wall and pulls it 2 cm.",
    "hand_frame_rate_hz": 60, "duration_ms": 6000,
    "steps": [
        {"t_ms": 0, "action": "open_session", "operator_index": 0},
        {"t_ms": 100, "action": "command", "command": COMMANDS["set-mode"]},
        {"t_ms": 150, "action": "command", "command": {"name": "set_tool", "params": {"tool": "retract"}}},
        {"t_ms": 200, "action": "hand_pose", "hand": "right", "pose": "open", "position": [0.08, 0.25, 0.12], "interpolation": "step"},
        {"t_ms": 1500, "action": "hand_pose", "hand": "right", "pose": "open", "position": [0.03, 0.17, 0.0], "interpolation": "smoothstep"},
        {"t_ms": 1600, "action": "peripheral", "clutch": True},
        {"t_ms": 2200, "action": "hand_pose", "hand": "right", "pose": "pinch", "position": [0.03, 0.17, 0.0], "interpolation": "linear"},
        {"t_ms": 4200, "action": "hand_pose", "hand": "right", "pose": "pinch", "position": [0.05, 0.17, 0.0], "interpolation": "smoothstep"},
        {"t_ms": 4800, "action": "hand_pose", "hand": "right", "pose": "open", "position": [0.05, 0.17, 0.0], "interpolation": "linear"},
        {"t_ms": 5000, "action": "peripheral", "clutch": False},
        {"t_ms": 5500, "action": "hand_remove", "hand": "right"},
        {"t_ms": 5800, "action": "command", "command": COMMANDS["end-session"]},
    ]})
valid("input-script", "arm-with-aux-long-press-then-stop", {
    "script_format": 1, "name": "arm-and-stop", "description": "Selects the resect tool, arms it with a long press of the auxiliary pedal, then asserts the stop (which disarms it).",
    "hand_frame_rate_hz": 120, "duration_ms": 4000,
    "steps": [
        {"t_ms": 0, "action": "open_session", "operator_index": 0},
        {"t_ms": 50, "action": "command", "command": COMMANDS["set-mode"]},
        {"t_ms": 100, "action": "command", "command": COMMANDS["set-tool"]},
        {"t_ms": 200, "action": "hand_pose", "hand": "left", "pose": "flat", "position": [-0.04, 0.2, 0.02], "orientation": [0.0, 0.0, 0.7071068, 0.7071068],
         "interpolation": "step", "confidence": 0.9},
        {"t_ms": 500, "action": "peripheral", "aux": True},
        {"t_ms": 1300, "action": "peripheral", "aux": False},
        {"t_ms": 1500, "action": "peripheral", "clutch": True},
        {"t_ms": 2500, "action": "peripheral", "stop": True, "clutch": False},
        {"t_ms": 3200, "action": "peripheral", "stop": False},
        {"t_ms": 3500, "action": "peripheral", "connected": False},
    ]})
invalid("input-script", "unknown-action", edit(SCRIPT, "/steps/3", {"t_ms": 200, "action": "wave", "hand": "right"}), "/steps/3/action", "const", "`wave` no es un tipo de paso.")
invalid("input-script", "peripheral-step-without-change", edit(SCRIPT, "/steps/5", {"t_ms": 1600, "action": "peripheral"}), "/steps/5", "minProperties", "Un paso `peripheral` cambia al menos una entrada.")
invalid("input-script", "unknown-pose", edit(SCRIPT, "/steps/3/pose", "thumbs_up"), "/steps/3/pose", "enum", "Las poses son `open`, `pinch`, `fist`, `point` y `flat`.")
invalid("input-script", "frame-rate-too-low", edit(SCRIPT, "/hand_frame_rate_hz", 5), "/hand_frame_rate_hz", "minimum", "La tasa mínima es 10 Hz.")
invalid("input-script", "negative-time", edit(SCRIPT, "/steps/0/t_ms", -10), "/steps/0/t_ms", "minimum", "`t_ms` no es negativo.")

# --------------------------------------------------------------------------------------
# Output
# --------------------------------------------------------------------------------------


def dump(doc) -> bytes:
    return (json.dumps(doc, indent=2, ensure_ascii=False) + "\n").encode("utf-8")


def readme(schema: str, entries: list) -> bytes:
    lines = [f"# Ejemplos inválidos: `{schema}`", "",
             "Prototipo de investigación. No es un dispositivo médico. No usar para decisiones clínicas.", "",
             f"Cada archivo de esta carpeta **debe ser rechazado** por `jsonschema/{schema}.schema.json`. Cada uno parte de un ejemplo",
             "válido y viola **una** restricción concreta. La columna «Ubicación» es el puntero JSON de la instancia donde el",
             "validador informa la violación (vacío = raíz del documento) y «Palabra clave» es la de JSON Schema que la detecta.",
             "`tools/validate.py` comprueba ambas cosas con `expectations.json`. La palabra clave `false` indica un miembro prohibido",
             "con un subesquema `false`; la biblioteca de referencia informa esa violación en el objeto que contiene el miembro.", "",
             "«Ubicación» y «Palabra clave» son las que informa `python-jsonschema`. Otro validador puede atribuir el mismo fallo a",
             "otra palabra clave o a otro puntero (ajv informa `maxContains` y `minContains` como `contains`, y un subesquema `false`",
             "en el miembro prohibido). Lo vinculante para cualquier implementación es que el documento **se rechaza**.", ""]
    if schema == "common":
        lines += ["En esta carpeta el nombre del archivo indica la definición que se valida: `<definición>.<caso>.json` se valida contra",
                  "`common#/$defs/<definición>`.", ""]
    lines += ["Generado por `tools/gen_examples.py`; no editar a mano.", "",
              "| Archivo | Restricción violada | Ubicación | Palabra clave |", "|---|---|---|---|"]
    for name, _doc, pointer, keyword, why in entries:
        lines.append(f"| `{name}` | {why} | `{pointer or '(raíz)'}` | `{keyword}` |")
    return ("\n".join(lines) + "\n").encode("utf-8")


def build() -> dict[pathlib.Path, bytes]:
    files: dict[pathlib.Path, bytes] = {}
    for schema, docs in VALID.items():
        for name, doc in docs.items():
            files[EXAMPLES / "valid" / schema / name] = dump(doc)
    for schema, entries in INVALID.items():
        for name, doc, _pointer, _keyword, _why in entries:
            files[EXAMPLES / "invalid" / schema / name] = dump(doc)
        files[EXAMPLES / "invalid" / schema / "expectations.json"] = dump({n: {"pointer": p, "keyword": k} for n, _d, p, k, _w in entries})
        files[EXAMPLES / "invalid" / schema / "README.md"] = readme(schema, entries)
    return files


def self_check() -> list[str]:
    """Every valid example validates and every invalid one fails at the recorded place."""
    docs = {p.name[: -len(".schema.json")]: load(p) for p in SCHEMAS.glob("*.schema.json")}
    registry = Registry().with_resources([(URN + n, Resource.from_contents(d)) for n, d in docs.items()])

    def validator(schema: str, name: str):
        if schema == "common":
            return Draft202012Validator({"$ref": f"{URN}common#/$defs/{name.split('.', 1)[0]}"}, registry=registry)
        return Draft202012Validator(docs[schema], registry=registry)

    def leaves(error):
        if error.context:
            for child in error.context:
                yield from leaves(child)
        else:
            yield error

    problems = []
    for schema in docs:
        external = len(list(EXTERNAL_DIR.glob("*.json"))) if schema == "view-set-description" else 0
        if len(VALID.get(schema, {})) + external < 2 or len(INVALID.get(schema, [])) < 2:
            problems.append(f"{schema}: fewer than 2 valid or 2 invalid examples")
    for schema, entries in VALID.items():
        for name, doc in entries.items():
            errors = list(validator(schema, name).iter_errors(doc))
            if errors:
                e = errors[0]
                problems.append(f"valid/{schema}/{name}: {''.join('/' + str(p) for p in e.absolute_path)}: {e.message[:200]}")
    for schema, entries in INVALID.items():
        for name, doc, pointer, keyword, _why in entries:
            # A boolean `false` subschema is reported by the library with validator None, at the
            # object that holds the forbidden member; the expectations call that keyword "false".
            found = {("".join("/" + str(p) for p in e.absolute_path), e.validator or "false")
                     for err in validator(schema, name).iter_errors(doc) for e in leaves(err)}
            if (pointer, keyword) not in found:
                problems.append(f"invalid/{schema}/{name}: expected ({pointer!r}, {keyword!r}); got {sorted(found)[:8]}")
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate the STARKPEL contract examples.")
    parser.add_argument("--check", action="store_true", help="compare with the files on disk instead of writing")
    args = parser.parse_args()
    problems = self_check()
    files = build()
    if args.check:
        on_disk = {p for p in EXAMPLES.rglob("*") if p.is_file() and p.parent != EXTERNAL_DIR}
        for path, data in files.items():
            if not path.is_file():
                problems.append(f"{path.relative_to(ROOT)}: missing")
            elif path.read_bytes() != data:
                problems.append(f"{path.relative_to(ROOT)}: differs from regenerated content")
        for path in sorted(on_disk - set(files)):
            problems.append(f"{path.relative_to(ROOT)}: not produced by the generator")
        for p in problems:
            print("MISMATCH", p)
        print(f"gen_examples --check: {len(files)} generated files compared, {len(problems)} problem(s)")
        return 1 if problems else 0
    if problems:
        for p in problems:
            print("PROBLEM", p)
        print(f"gen_examples: {len(problems)} problem(s); nothing written")
        return 1
    stale = {p for p in EXAMPLES.rglob("*") if p.is_file() and p.parent != EXTERNAL_DIR} - set(files)
    for path in stale:
        path.unlink()
    for path, data in files.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    n_valid = sum(len(v) for v in VALID.values())
    n_invalid = sum(len(v) for v in INVALID.values())
    print(f"gen_examples: wrote {n_valid} valid and {n_invalid} invalid examples for {len(VALID | {k: 0 for k in INVALID})} schemas "
          f"({len(files)} files, {len(stale)} stale files removed); {len(list(EXTERNAL_DIR.glob('*.json')))} view-set examples kept as inputs")
    return 0


if __name__ == "__main__":
    sys.exit(main())
