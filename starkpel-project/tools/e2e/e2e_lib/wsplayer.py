"""WebSocket controller for the live runtime (``contracts/specs/ws-protocol.md``): hello, commands with
their ``command_result`` and the real-time playback of an input script. Hand frames go over the
WebSocket; ``peripheral`` steps go to a callback (the demonstration writes them to the standard input
of ``pedal-node-sim``, which the runtime reads over TCP)."""

from __future__ import annotations

import asyncio
import contextlib
import json
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from typing import Any

from websockets.asyncio.client import ClientConnection, connect

from .hand import ScriptModel, peripheral_commands


class WsError(RuntimeError):
    pass


@dataclass
class PlaybackSummary:
    commands: list[dict[str, Any]] = field(default_factory=list)
    frames_sent: int = 0
    max_frame_lateness_ms: float = 0.0
    peripheral_lines: list[str] = field(default_factory=list)

    def rejected(self) -> list[dict[str, Any]]:
        return [c for c in self.commands if c.get("status") != "applied"]


class Controller:
    def __init__(self) -> None:
        self.ws: ClientConnection | None = None
        self.hello: dict[str, Any] = {}
        self.events: list[dict[str, Any]] = []
        self.errors: list[dict[str, Any]] = []
        self.latency_reports: list[dict[str, Any]] = []
        self.last_scene: dict[str, Any] | None = None
        self.scene_count = 0
        self._seq = 0
        self._pending: dict[int, asyncio.Future[dict[str, Any]]] = {}
        self._reader: asyncio.Task[None] | None = None
        self._frame_id = 0
        self._t0 = time.monotonic_ns()

    def _now_ns(self) -> int:
        return time.monotonic_ns() - self._t0

    async def connect(self, url: str, timeout_s: float = 10.0) -> dict[str, Any]:
        self.ws = await connect(url, max_size=32 * 1024 * 1024, open_timeout=timeout_s, proxy=None)
        await self._send("hello", {"protocol": "starkpel-ws", "protocol_versions": [1],
                                   "client": {"name": "starkpel-e2e", "version": "0.1.0"}, "role": "controller",
                                   "binary": {"particle_positions": False, "surface_topology": False}})
        raw = await asyncio.wait_for(self.ws.recv(), timeout_s)
        msg = json.loads(raw)
        if msg.get("type") != "hello":
            raise WsError(f"expected hello from the runtime, got {str(msg)[:300]}")
        self.hello = msg["data"]
        if self.hello.get("granted_role") != "controller":
            raise WsError(f"the runtime did not grant the controller role: {self.hello.get('granted_role')}")
        self._reader = asyncio.create_task(self._read())
        return self.hello

    async def close(self) -> None:
        if self._reader is not None:
            self._reader.cancel()
            with contextlib.suppress(asyncio.CancelledError, Exception):
                await self._reader
        if self.ws is not None:
            await self.ws.close()

    async def _send(self, msg_type: str, data: dict[str, Any]) -> int:
        if self.ws is None:
            raise WsError("not connected")
        self._seq += 1
        await self.ws.send(json.dumps({"type": msg_type, "seq": self._seq, "t_ns": self._now_ns(), "data": data}))
        return self._seq

    async def _read(self) -> None:
        if self.ws is None:
            return
        async for raw in self.ws:
            if isinstance(raw, bytes):
                continue
            msg = json.loads(raw)
            kind, data = msg.get("type"), msg.get("data", {})
            if kind == "event":
                self.events.append(data)
                if data.get("kind") == "command_result":
                    fut = self._pending.pop(data.get("ref_seq"), None)
                    if fut is not None and not fut.done():
                        fut.set_result(data)
            elif kind == "error":
                self.errors.append(data)
                fut = self._pending.pop(data.get("ref_seq"), None)
                if fut is not None and not fut.done():
                    fut.set_result({"status": "error", "reason": data.get("code"), "error": data})
            elif kind == "scene_state":
                self.last_scene = data
                self.scene_count += 1
            elif kind == "latency_report":
                self.latency_reports.append(data)

    async def send_command(self, name: str, params: dict[str, Any]) -> asyncio.Future[dict[str, Any]]:
        fut: asyncio.Future[dict[str, Any]] = asyncio.get_running_loop().create_future()
        seq = self._seq + 1
        self._pending[seq] = fut
        await self._send("command", {"name": name, "params": params})
        return fut

    async def command(self, name: str, params: dict[str, Any], timeout_s: float = 8.0) -> dict[str, Any]:
        fut = await self.send_command(name, params)
        try:
            return await asyncio.wait_for(fut, timeout_s)
        except TimeoutError as exc:
            raise WsError(f"no command_result for {name} within {timeout_s} s") from exc

    async def hand_frame(self, hands: list[dict[str, Any]]) -> None:
        t = self._now_ns()
        await self._send("hand_frame", {"frame_id": self._frame_id, "t_capture_ns": t, "source": "sim.ws",
                                        "hands": hands})
        self._frame_id += 1

    async def open_session(self, operator: str) -> list[dict[str, Any]]:
        case = self.hello.get("case") or {}
        if not case:
            raise WsError("the runtime announced no case in hello")
        out = [await self.command("confirm_case_identity", {"case_id": case["case_id"],
                                                            "case_version": case["case_version"],
                                                            "manifest_sha256": case["manifest_sha256"]})]
        out.append(await self.command("set_operator", {"user_id": operator}))
        out.append(await self.command("start_session", {}))
        return out

    def events_of(self, kind: str) -> list[dict[str, Any]]:
        return [e for e in self.events if e.get("kind") == kind]


async def play(ctrl: Controller, model: ScriptModel, operators: list[str],
               peripheral: Callable[[str], None]) -> PlaybackSummary:
    """Play ``model`` in real time. ``open_session`` waits for its three results and then re-anchors
    the clock, so the following steps keep their offsets relative to the session start."""
    summary = PlaybackSummary()
    loop = asyncio.get_running_loop()
    t0 = loop.time()
    futures: list[tuple[str, asyncio.Future[dict[str, Any]]]] = []
    for t_ms, kind, payload in model.timeline():
        target = t0 + t_ms / 1000.0
        delay = target - loop.time()
        if delay > 0:
            await asyncio.sleep(delay)
        if kind == "frame":
            summary.max_frame_lateness_ms = max(summary.max_frame_lateness_ms, (loop.time() - target) * 1000.0)
            await ctrl.hand_frame(model.hands_at(t_ms))
            summary.frames_sent += 1
            continue
        step = payload
        action = step["action"]
        if action == "peripheral":
            for line in peripheral_commands(step):
                peripheral(line)
                summary.peripheral_lines.append(line)
        elif action == "command":
            cmd = step["command"]
            futures.append((cmd["name"], await ctrl.send_command(cmd["name"], cmd.get("params", {}))))
        elif action == "open_session":
            results = await ctrl.open_session(operators[int(step["operator_index"])])
            for name, res in zip(("confirm_case_identity", "set_operator", "start_session"), results, strict=True):
                summary.commands.append({"name": name, **res})
            t0 = loop.time() - t_ms / 1000.0
        else:
            raise WsError(f"unsupported step {action!r}")
    for name, fut in futures:
        try:
            res = await asyncio.wait_for(fut, 8.0)
        except TimeoutError:
            res = {"status": "timeout", "reason": "no command_result"}
        summary.commands.append({"name": name, **res})
    return summary
