#!/usr/bin/env python3
"""Generate ``reference-myectomy.input-script.json`` (contract ``input-script`` v1).

The script rehearses the reference scenario on the synthetic phantom of ``starkpel-pipeline
phantom`` with its default parameters: review the beating ventricle in function mode, switch to
rehearsal, retract tissue with a pinch, arm the resect tool and remove a volume of the basal
septum, start a second stroke and press the stop in the middle of it with the clutch still pressed
(the simulation freezes, the tool is disarmed and the stroke removes nothing), measure across the
septum through the resection (residual thickness),
record the baseline and final plan and end the session.

Targets are written in the **case frame** of the phantom (metres) and converted to palm positions
in the table frame with the default view of the procedure template (translation [0, 0.15, 0]) and
the canonical synthetic hand of ``contracts/vectors/hand-poses.json`` (right hand, identity
orientation). The coordinates were chosen by inspecting the phantom geometry (septum centred at
azimuth 0, basal septal endocardium at x of about 0.0145 m and the outer face at about 0.034 m
for y between 0.025 and 0.030 m); they are demonstration values, not a surgical plan.

Python standard library only. Usage::

    python3 tools/e2e/scripts/gen_reference_script.py            # writes the file next to this one
    python3 tools/e2e/scripts/gen_reference_script.py --check    # fails if the file differs
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
HAND_POSES = ROOT / "contracts" / "vectors" / "hand-poses.json"
OUT = HERE / "reference-myectomy.input-script.json"

#: Case frame -> table frame of the template's default view (scale 1, no rotation).
VIEW_TRANSLATION = (0.0, 0.15, 0.0)

# Joint indices (contracts/specs/coordinate-frames.md section 8.1).
THUMB_TIP, INDEX_TIP = 5, 10


def _joints(pose: str) -> list[list[float]]:
    data = json.loads(HAND_POSES.read_text(encoding="utf-8"))
    return data["right"][pose]["joints"]


def _add(a: tuple[float, ...], b: tuple[float, ...]) -> tuple[float, ...]:
    return tuple(x + y for x, y in zip(a, b, strict=True))


def _sub(a: tuple[float, ...], b: tuple[float, ...]) -> tuple[float, ...]:
    return tuple(x - y for x, y in zip(a, b, strict=True))


def _round(p: tuple[float, ...]) -> list[float]:
    return [round(v, 5) for v in p]


PINCH = _joints("pinch")
POINT = _joints("point")
#: Pinch point (midpoint of thumb tip and index tip) relative to the palm joint.
PINCH_OFFSET = tuple((PINCH[THUMB_TIP][i] + PINCH[INDEX_TIP][i]) / 2 for i in range(3))
#: Index tip of the point pose relative to the palm joint (the measure cursor).
POINT_OFFSET = tuple(POINT[INDEX_TIP][i] for i in range(3))


def palm_for_pinch(case_point: tuple[float, ...]) -> list[float]:
    """Palm position (table frame) that puts the pinch point at ``case_point`` (case frame)."""
    return _round(_sub(_add(case_point, VIEW_TRANSLATION), PINCH_OFFSET))


def palm_for_point(case_point: tuple[float, ...]) -> list[float]:
    """Palm position (table frame) that puts the index tip of the point pose at ``case_point``."""
    return _round(_sub(_add(case_point, VIEW_TRANSLATION), POINT_OFFSET))


def hand(t_ms: int, pose: str, position: list[float], interpolation: str) -> dict[str, Any]:
    return {"t_ms": t_ms, "action": "hand_pose", "hand": "right", "pose": pose, "position": position,
            "interpolation": interpolation}


def periph(t_ms: int, **levels: bool) -> dict[str, Any]:
    return {"t_ms": t_ms, "action": "peripheral", **levels}


def command(t_ms: int, name: str, **params: Any) -> dict[str, Any]:
    return {"t_ms": t_ms, "action": "command", "command": {"name": name, "params": params}}


def stroke(t0: int, start: tuple[float, ...], end: tuple[float, ...]) -> list[dict[str, Any]]:
    """Point near ``start``, pinch at ``start``, move the pinch so that the scaled stroke
    (motion scale 0.5 of the template) ends at ``end``, then release. Hand positions are
    computed so that the pinch point travels twice the case-frame distance."""
    travel = tuple(2.0 * (e - s) for s, e in zip(start, end, strict=True))
    hand_end = _add(start, travel)
    return [
        hand(t0, "point", palm_for_pinch(start), "step"),
        hand(t0 + 600, "pinch", palm_for_pinch(start), "linear"),
        hand(t0 + 1800, "pinch", palm_for_pinch(hand_end), "smoothstep"),
        hand(t0 + 2200, "point", palm_for_pinch(hand_end), "linear"),
    ]


# --- targets (case frame, metres) -------------------------------------------------------------
RETRACT_AT = (0.0160, 0.0350, 0.0090)          # basal septum, anterior to the resection
RETRACT_PULL = (-0.0100, 0.0, 0.0)               # towards the cavity (scaled target displacement)
RESECT_FROM = (0.0172, 0.0320, 0.0030)           # first stroke: down the basal septum
RESECT_TO = (0.0172, 0.0200, 0.0030)
SECOND_FROM = (0.0172, 0.0320, 0.0075)           # second stroke, interrupted by the stop
SECOND_TO = (0.0172, 0.0200, 0.0075)
MEASURE_A = (0.0150, 0.0260, 0.0030)             # in the resected trough (cavity side)
MEASURE_B = (0.0338, 0.0260, 0.0030)             # outer face of the septum (right side, P-10)

#: The stop is pressed in the middle of the second stroke (pinch from 8600 ms, release at 10200 ms)
#: and released after the stroke has ended.
STOP_PRESS_MS, STOP_RELEASE_MS = 9200, 10400


def build() -> dict[str, Any]:
    plan = {"skipped": False, "approach": "transaortic", "depth_mm": 6.0, "length_mm": 12.0, "width_mm": 6.0,
            "changed": None}
    final = {**plan, "depth_mm": 3.0, "changed": True}
    steps: list[dict[str, Any]] = [
        {"t_ms": 0, "action": "open_session", "operator_index": 0},
        command(100, "submit_plan", stage="baseline", plan=plan),
        # function mode: the ventricle beats; slow down, then seek and pause at the rest phase
        command(300, "playback", playing=True, speed=0.5),
        command(2200, "playback", playing=False, phase=0.0),
        command(2400, "set_mode", mode="rehearsal"),
        # retraction with a pinch
        command(2600, "set_tool", tool="retract"),
        periph(2800, clutch=True),
    ]
    pull_end = _add(RETRACT_AT, tuple(2.0 * v for v in RETRACT_PULL))
    steps += [
        hand(2700, "point", palm_for_pinch(RETRACT_AT), "step"),
        hand(3300, "pinch", palm_for_pinch(RETRACT_AT), "linear"),
        hand(4300, "pinch", palm_for_pinch(pull_end), "smoothstep"),
        hand(4700, "point", palm_for_pinch(pull_end), "linear"),
        periph(4900, clutch=False),
        # first resection stroke, armed by command
        command(5100, "set_tool", tool="resect"),
        command(5200, "arm_tool", tool="resect"),
        periph(5400, clutch=True),
    ]
    steps += stroke(5300, RESECT_FROM, RESECT_TO)
    steps += [periph(7700, clutch=False)]
    # second stroke: the stop is pressed half way through while the clutch stays pressed, so that
    # only the stop can prevent the removal (without the stop this stroke removes tissue: the
    # demonstration checks that counterfactual). The clutch is released after the stop.
    steps += [command(7900, "arm_tool", tool="resect"), periph(8100, clutch=True)]
    steps += stroke(8000, SECOND_FROM, SECOND_TO)
    steps += [periph(STOP_PRESS_MS, stop=True)]
    steps += [periph(STOP_RELEASE_MS, stop=False)]
    steps += [periph(10500, clutch=False)]
    # measure across the septum through the resection: residual thickness. Point at the target
    # (cursor = index tip, snapped to the surface), then pinch quickly: the placed point is the
    # cursor shortly before the pointing ended (aim look-back of starkpel-gesture).
    def place(t0: int, target: tuple[float, ...]) -> list[dict[str, Any]]:
        return [
            hand(t0, "point", palm_for_point(target), "step"),
            hand(t0 + 80, "pinch", palm_for_point(target), "linear"),
            hand(t0 + 400, "pinch", palm_for_point(target), "step"),
            hand(t0 + 500, "point", palm_for_point(target), "linear"),
        ]

    steps += [
        command(10700, "set_tool", tool="measure"),
        # leave the point pose held since the stop: a gesture already held when the clutch is
        # pressed does not act until it is formed again (deliberate start)
        hand(10800, "fist", palm_for_point(MEASURE_A), "linear"),
        periph(11000, clutch=True),
        hand(11250, "point", palm_for_point(MEASURE_A), "linear"),
    ]
    steps += place(11500, MEASURE_A)
    steps += [hand(12600, "point", palm_for_point(MEASURE_B), "smoothstep")]
    steps += place(13000, MEASURE_B)
    steps += [
        periph(13800, clutch=False),
        command(14000, "submit_plan", stage="final", plan=final),
        command(14200, "end_session"),
    ]
    steps.sort(key=lambda s: s["t_ms"])  # stable: equal times keep their list order
    return {
        "script_format": 1,
        "name": "reference-myectomy",
        "description": ("Reference rehearsal on the synthetic phantom: function mode review, rehearsal, pinch "
                        "retraction, armed resection of a basal septal volume, a second stroke interrupted by the "
                        "stop (freeze), a measurement across the septum through the resection, baseline and final "
                        "plan, end of session. Demonstration values, not a surgical plan."),
        "hand_frame_rate_hz": 60,
        "duration_ms": 14500,
        "steps": steps,
    }


def render() -> str:
    return json.dumps(build(), indent=2) + "\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true", help="compare with the file on disk, write nothing")
    args = parser.parse_args(argv)
    text = render()
    if args.check:
        if not OUT.exists() or OUT.read_text(encoding="utf-8") != text:
            print(f"{OUT} is out of date; run {Path(__file__).name}", file=sys.stderr)
            return 1
        print(f"{OUT.name}: up to date")
        return 0
    OUT.write_text(text, encoding="utf-8")
    print(f"wrote {OUT}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
