"""Synthetic hand of ``contracts/specs/input-script.md`` (sections 2 and 3), written independently of
the runtime's script adapter so that the live demonstration can play a script over WebSocket.

The runtime only offers the script adapter in ``run --headless``; in live mode the hands come from a
WebSocket controller. This module expands the same script into the same hand frames (within the
10^-6 m tolerance that the contract allows between implementations)."""

from __future__ import annotations

import json
import math
from dataclasses import dataclass
from pathlib import Path
from typing import Any

Vec3 = tuple[float, float, float]
Quat = tuple[float, float, float, float]  # x, y, z, w
IDENTITY: Quat = (0.0, 0.0, 0.0, 1.0)
HANDS = ("left", "right")


def load_canonical_poses(vectors_path: Path) -> dict[str, list[Vec3]]:
    """Canonical RIGHT hand per pose from ``contracts/vectors/hand-poses.json``."""
    doc = json.loads(vectors_path.read_text(encoding="utf-8"))
    return {pose: [tuple(map(float, j)) for j in entry["joints"]] for pose, entry in doc["right"].items()}


def mirror(joints: list[Vec3]) -> list[Vec3]:
    """Left hand: mirror image across the YZ plane, same joint indices (coordinate-frames.md 8.3)."""
    return [(-x, y, z) for x, y, z in joints]


def rotate(q: Quat, v: Vec3) -> Vec3:
    x, y, z, w = q
    # t = 2 (q_xyz x v); v' = v + w t + q_xyz x t
    tx, ty, tz = 2 * (y * v[2] - z * v[1]), 2 * (z * v[0] - x * v[2]), 2 * (x * v[1] - y * v[0])
    return (v[0] + w * tx + (y * tz - z * ty), v[1] + w * ty + (z * tx - x * tz), v[2] + w * tz + (x * ty - y * tx))


def normalize(q: Quat) -> Quat:
    n = math.sqrt(sum(c * c for c in q))
    if n == 0.0:
        raise ValueError("zero quaternion")
    return (q[0] / n, q[1] / n, q[2] / n, q[3] / n)


def slerp(a: Quat, b: Quat, w: float) -> Quat:
    """Spherical interpolation along the shorter arc, normalized result."""
    a, b = normalize(a), normalize(b)
    dot = sum(x * y for x, y in zip(a, b, strict=True))
    if dot < 0.0:
        b, dot = (-b[0], -b[1], -b[2], -b[3]), -dot
    if dot > 0.9995:
        return normalize(tuple(x + w * (y - x) for x, y in zip(a, b, strict=True)))  # type: ignore[arg-type]
    theta = math.acos(min(1.0, dot))
    s = math.sin(theta)
    wa, wb = math.sin((1 - w) * theta) / s, math.sin(w * theta) / s
    return normalize(tuple(wa * x + wb * y for x, y in zip(a, b, strict=True)))  # type: ignore[arg-type]


def lerp3(a: Vec3, b: Vec3, w: float) -> Vec3:
    return (a[0] + w * (b[0] - a[0]), a[1] + w * (b[1] - a[1]), a[2] + w * (b[2] - a[2]))


def weight(interpolation: str, u: float) -> float:
    if interpolation == "step":
        return 0.0
    if interpolation == "linear":
        return u
    if interpolation == "smoothstep":
        return 3 * u * u - 2 * u * u * u
    raise ValueError(f"unknown interpolation {interpolation!r}")


@dataclass(frozen=True)
class Key:
    t_ms: int
    pose: str
    position: Vec3
    orientation: Quat
    interpolation: str
    confidence: float | None


@dataclass(frozen=True)
class Remove:
    t_ms: int


class Track:
    """Keyframes of one hand, in script order; equal ``t_ms`` keeps the last one of the list."""

    def __init__(self, canonical: dict[str, list[Vec3]], handedness: str) -> None:
        self.handedness = handedness
        self.canonical = canonical if handedness == "right" else {p: mirror(j) for p, j in canonical.items()}
        self.events: list[Key | Remove] = []

    def add(self, event: Key | Remove) -> None:
        if self.events and self.events[-1].t_ms == event.t_ms:
            self.events[-1] = event
        else:
            self.events.append(event)

    def state(self, t_ms: float) -> dict[str, Any] | None:
        idx = -1
        for i, ev in enumerate(self.events):
            if ev.t_ms <= t_ms:
                idx = i
            else:
                break
        if idx < 0 or isinstance(self.events[idx], Remove):
            return None
        a = self.events[idx]
        if not isinstance(a, Key):
            return None
        confidence = 1.0
        for ev in self.events[: idx + 1]:
            if isinstance(ev, Key) and ev.confidence is not None:
                confidence = ev.confidence
            elif isinstance(ev, Remove):
                confidence = 1.0
        nxt = self.events[idx + 1] if idx + 1 < len(self.events) else None
        joints_c, pos, rot = self.canonical[a.pose], a.position, a.orientation
        if isinstance(nxt, Key) and t_ms < nxt.t_ms:
            w = weight(nxt.interpolation, (t_ms - a.t_ms) / (nxt.t_ms - a.t_ms))
            if w != 0.0:
                joints_c = [lerp3(ja, jb, w) for ja, jb in zip(joints_c, self.canonical[nxt.pose], strict=True)]
                pos = lerp3(a.position, nxt.position, w)
                rot = slerp(a.orientation, nxt.orientation, w)
        joints = [tuple(p + c for p, c in zip(pos, rotate(rot, j), strict=True)) for j in joints_c]
        return {"handedness": self.handedness, "confidence": confidence, "joints": [list(j) for j in joints]}


class ScriptModel:
    """An input script expanded into hand frames and timed non-hand steps."""

    def __init__(self, script: dict[str, Any], canonical: dict[str, list[Vec3]]) -> None:
        self.script = script
        self.rate_hz = int(script["hand_frame_rate_hz"])
        self.duration_ms = int(script["duration_ms"])
        self.tracks = {h: Track(canonical, h) for h in HANDS}
        self.actions: list[dict[str, Any]] = []
        last_t = 0
        for step in script["steps"]:
            t = int(step["t_ms"])
            if t < last_t or t > self.duration_ms:
                raise ValueError(f"step at t_ms={t} is out of order or after duration_ms")
            last_t = t
            kind = step["action"]
            if kind == "hand_pose":
                self.tracks[step["hand"]].add(Key(t, step["pose"], tuple(step["position"]),
                                                  tuple(step.get("orientation", IDENTITY)),
                                                  step["interpolation"], step.get("confidence")))
            elif kind == "hand_remove":
                self.tracks[step["hand"]].add(Remove(t))
            else:
                self.actions.append(step)

    def frame_count(self) -> int:
        # frame k exists while k * 1000 / rate <= duration_ms (exact integer arithmetic)
        return self.duration_ms * self.rate_hz // 1000 + 1

    def frame_time_ms(self, k: int) -> float:
        return k * 1000 / self.rate_hz

    def hands_at(self, t_ms: float) -> list[dict[str, Any]]:
        out = []
        for h in HANDS:
            state = self.tracks[h].state(t_ms)
            if state is not None:
                out.append(state)
        return out

    def timeline(self) -> list[tuple[float, str, Any]]:
        """Merged events in time order: ``(t_ms, "step", step)`` and ``(t_ms, "frame", k)``.
        At equal time the steps go first, in script order."""
        items: list[tuple[float, int, int, str, Any]] = []
        for i, step in enumerate(self.actions):
            items.append((float(step["t_ms"]), 0, i, "step", step))
        for k in range(self.frame_count()):
            items.append((self.frame_time_ms(k), 1, k, "frame", k))
        items.sort(key=lambda x: (x[0], x[1], x[2]))
        return [(t, kind, payload) for t, _, _, kind, payload in items]


def peripheral_commands(step: dict[str, Any]) -> list[str]:
    """``peripheral`` step -> commands for the standard input of ``pedal-node-sim``."""
    out = []
    for member in ("clutch", "stop", "aux"):
        if member in step:
            out.append(f"{member} {1 if step[member] else 0}")
    if "connected" in step:
        # pedal-node-sim has no command that drops and restores the link on demand
        raise ValueError("peripheral 'connected' steps are not supported by the live player")
    return out
