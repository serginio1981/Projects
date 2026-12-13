"""Unit tests of the checks and the plumbing of ``run_demo.py``: the analysis behind "the stop froze
the simulation", the counterfactual script, the report, process cleanup, the tampering helper, the
WebSocket controller against the contract schema and the loopback HTTP client."""

from __future__ import annotations

import asyncio
import http.server
import json
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any

import pytest
from jsonschema import Draft202012Validator
from referencing import Registry, Resource
from websockets.asyncio.server import serve

import run_demo
from e2e_lib import hand, procs
from e2e_lib.http import Api
from e2e_lib.report import Report, StepFailed, StepSkipped, check
from e2e_lib.wsplayer import Controller, play

ROOT = Path(__file__).resolve().parents[3]
E2E = ROOT / "tools" / "e2e"
CONTRACTS = ROOT / "contracts"
SCRIPT = E2E / "scripts" / "reference-myectomy.input-script.json"


def schema(name: str) -> Draft202012Validator:
    docs = [json.loads(p.read_text(encoding="utf-8")) for p in (CONTRACTS / "jsonschema").glob("*.schema.json")]
    registry = Registry().with_resources([(d["$id"], Resource.from_contents(d)) for d in docs])
    return Draft202012Validator(next(d for d in docs if d["$id"].endswith(f":{name}")), registry=registry)


# --- the stop check -------------------------------------------------------------------------------

def sh(tick: int, removed: int, sha: str = "a") -> dict[str, Any]:
    return {"kind": "state_hash", "data": {"tick": tick, "removed_tet_count": removed, "sha256": sha * 64}}


def periph(tick: int, *, clutch: bool, stop: bool) -> dict[str, Any]:
    return {"kind": "input_peripheral",
            "data": {"tick": tick, "inputs": {"connected": True, "clutch_pressed": clutch, "stop_asserted": stop,
                                              "aux_pressed": False}}}


def test_a_removal_applied_while_the_steps_are_frozen_is_counted() -> None:
    # a frozen simulation writes no state_hash inside the stop: the removal shows up in the first
    # state after the release, and it must still count as made during the stop
    records = [sh(10, 0), periph(10, clutch=True, stop=True), periph(20, clutch=True, stop=False), sh(21, 5, "b")]
    facts = run_demo.analyse_log(records)
    assert facts["stop_intervals"] == [[10, 20]]
    assert facts["removed_during_stop"] == 5
    assert facts["stop_with_clutch_pressed"] is True


def test_a_removal_inside_the_stop_and_a_changed_state_are_counted() -> None:
    records = [sh(10, 2), periph(10, clutch=True, stop=True), sh(11, 2, "a"), sh(12, 4, "c"),
               periph(20, clutch=False, stop=False), sh(21, 4, "c")]
    facts = run_demo.analyse_log(records)
    assert facts["removed_during_stop"] == 2
    assert facts["state_changes_during_stop"] == 1


def test_removals_outside_the_stop_and_a_frozen_state_are_not_counted() -> None:
    records = [sh(5, 0), sh(9, 3, "b"), periph(10, clutch=False, stop=True), sh(11, 3, "b"),
               periph(20, clutch=False, stop=False), sh(21, 3, "c"), sh(30, 7, "d")]
    facts = run_demo.analyse_log(records)
    assert facts["removed_during_stop"] == 0
    assert facts["state_changes_during_stop"] == 0
    assert facts["stop_with_clutch_pressed"] is False
    assert facts["removals"] == [(9, 3), (30, 4)]
    assert facts["removed_tet_count"] == 7


def test_a_stop_until_the_end_of_the_log_is_an_open_interval() -> None:
    records = [sh(1, 0), periph(2, clutch=True, stop=True), sh(3, 1, "b")]
    facts = run_demo.analyse_log(records)
    assert facts["stop_intervals"] == [[2, run_demo.OPEN_END]]
    assert facts["removed_during_stop"] == 1


def test_the_last_volume_metric_wins() -> None:
    def metric(value: float) -> dict[str, Any]:
        return {"kind": "metric", "data": {"tick": 1, "name": "rehearsal.removed_volume", "value": value,
                                           "unit": "mm3", "attrs": {}}}

    assert run_demo.analyse_log([metric(1.0), metric(2.5)])["removed_volume_mm3"] == 2.5


def peripheral_level(script: dict[str, Any], member: str, t_ms: int) -> bool:
    level = False
    for step in script["steps"]:
        if step["t_ms"] > t_ms:
            break
        if step["action"] == "peripheral" and member in step:
            level = bool(step[member])
    return level


def test_the_reference_script_presses_the_stop_with_the_clutch_held() -> None:
    script = json.loads(SCRIPT.read_text(encoding="utf-8"))
    stops = [s["t_ms"] for s in script["steps"] if s["action"] == "peripheral" and s.get("stop") is True]
    assert stops, "the reference script never presses the stop"
    for t in stops:
        assert peripheral_level(script, "clutch", t), f"clutch released when the stop is pressed at {t} ms"


def test_the_counterfactual_script_drops_only_the_stop() -> None:
    script = json.loads(SCRIPT.read_text(encoding="utf-8"))
    cf = run_demo.script_without_stop(script)
    assert not any("stop" in s for s in cf["steps"])
    assert schema("input-script").is_valid(cf)
    keep = [s for s in script["steps"] if not (s["action"] == "peripheral" and set(s) == {"t_ms", "action", "stop"})]
    assert len(cf["steps"]) == len(keep)
    for t in range(0, script["duration_ms"], 50):
        assert peripheral_level(cf, "clutch", t) == peripheral_level(script, "clutch", t)
    assert script["steps"] != cf["steps"] and "stop" in json.dumps(script)  # the input is not modified
    mixed = {**script, "steps": [{"t_ms": 0, "action": "peripheral", "clutch": True, "stop": True},
                                 {"t_ms": 10, "action": "peripheral", "stop": False}]}
    assert run_demo.script_without_stop(mixed)["steps"] == [{"t_ms": 0, "action": "peripheral", "clutch": True}]


def test_the_reference_script_is_what_the_generator_writes() -> None:
    done = subprocess.run([sys.executable, E2E / "scripts" / "gen_reference_script.py", "--check"],
                          capture_output=True, text=True, check=False)
    assert done.returncode == 0, done.stderr


def test_live_and_contract_session_logs_against_the_schema() -> None:
    lines = (CONTRACTS / "vectors" / "session-log-chain.jsonl").read_text(encoding="utf-8").splitlines()
    records = [json.loads(line) for line in lines]
    assert run_demo.session_log_schema_errors(records) == []
    records[2] = {**records[2], "kind": "no_such_kind"}
    assert run_demo.session_log_schema_errors(records) == [records[2]["seq"]]


# --- report and processes -------------------------------------------------------------------------

def test_a_skipped_step_is_never_counted_as_passed(tmp_path: Path) -> None:
    report = Report(tmp_path / "r.json")
    with report.step("a"):
        pass
    with report.step("b"):
        raise StepSkipped("not here")
    with report.step("c", required=False):
        check(False, "expected")
    with pytest.raises(StepFailed), report.step("d"):
        check(False, "required")
    report.skip("e", "not run")
    assert report.counts() == {"passed": 1, "failed": 2, "skipped": 2}
    report.write({"result": "failed"})
    doc = json.loads((tmp_path / "r.json").read_text(encoding="utf-8"))
    assert [s["status"] for s in doc["steps"]] == ["passed", "skipped", "failed", "failed", "skipped"]
    assert doc["steps"][1]["error"] == "not here" and doc["steps"][4]["error"] == "not run"


def test_every_child_process_is_stopped_also_after_a_failure(tmp_path: Path) -> None:
    started: list[procs.Proc] = []
    with pytest.raises(RuntimeError), procs.ProcessSet(tmp_path) as ps:
        started.append(ps.start("sleeper", ["sleep", "60"]))
        started.append(ps.start("shell", ["sh", "-c", "sleep 60 & wait"]))
        assert all(p.alive() for p in started)
        raise RuntimeError("a step failed")
    assert not any(p.alive() for p in started)


def test_wait_for_reports_an_early_exit(tmp_path: Path) -> None:
    with procs.ProcessSet(tmp_path) as ps:
        proc = ps.start("quick", ["sh", "-c", "echo hello; exit 3"])
        with pytest.raises(procs.ProcessError, match="exited with code 3"):
            proc.wait_for(r"never printed", 10)


# --- tampering helper and upload archive ----------------------------------------------------------

def test_flip_one_byte_changes_exactly_one_byte_of_the_largest_blob(tmp_path: Path) -> None:
    blobs = tmp_path / "blobs"
    blobs.mkdir()
    (blobs / "small.bin").write_bytes(b"\x00" * 8)
    (blobs / "large.bin").write_bytes(bytes(range(256)) * 4)
    before = (blobs / "large.bin").read_bytes()
    run_demo.flip_one_byte(tmp_path)
    after = (blobs / "large.bin").read_bytes()
    assert len(after) == len(before)
    assert sum(a != b for a, b in zip(before, after, strict=True)) == 1
    assert (blobs / "small.bin").read_bytes() == b"\x00" * 8


def test_bundle_tar_holds_exactly_the_bundle_files(tmp_path: Path) -> None:
    import io
    import tarfile

    (tmp_path / "blobs").mkdir()
    files = {"manifest.json": b"{}", "manifest.sig": b"s" * 64, "blobs/b.bin": b"1", "blobs/a.bin": b"2"}
    for name, data in files.items():
        (tmp_path / name).write_bytes(data)
    (tmp_path / "stray.txt").write_text("not part of a bundle", encoding="utf-8")
    with tarfile.open(fileobj=io.BytesIO(run_demo.bundle_tar(tmp_path))) as tar:
        assert tar.getnames() == ["manifest.json", "manifest.sig", "blobs/a.bin", "blobs/b.bin"]


# --- WebSocket controller against the contract ----------------------------------------------------

def test_the_controller_speaks_the_contract_and_plays_a_script() -> None:
    client_schema = schema("ws-client-message")
    received: list[dict[str, Any]] = []
    case = {"case_id": "0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f", "case_version": 1, "manifest_sha256": "3" * 64}

    async def runtime(ws: Any) -> None:
        seq = 0
        async for raw in ws:
            msg = json.loads(raw)
            received.append(msg)
            seq += 1
            if msg["type"] == "hello":
                await ws.send(json.dumps({"type": "hello", "seq": seq, "t_ns": 0,
                                          "data": {"granted_role": "controller", "case": case}}))
            elif msg["type"] == "command":
                await ws.send(json.dumps({"type": "event", "seq": seq, "t_ns": 0,
                                          "data": {"kind": "command_result", "ref_seq": msg["seq"],
                                                   "status": "applied"}}))

    script = {"script_format": 1, "name": "t", "description": "t", "hand_frame_rate_hz": 60, "duration_ms": 200,
              "steps": [{"t_ms": 0, "action": "open_session", "operator_index": 0},
                        {"t_ms": 0, "action": "hand_pose", "hand": "right", "pose": "open",
                         "position": [0.0, 0.2, 0.0], "interpolation": "step"},
                        {"t_ms": 50, "action": "command",
                         "command": {"name": "set_tool", "params": {"tool": "measure"}}},
                        {"t_ms": 100, "action": "peripheral", "clutch": True, "stop": False}]}
    model = hand.ScriptModel(script, hand.load_canonical_poses(CONTRACTS / "vectors" / "hand-poses.json"))
    lines: list[str] = []

    async def scenario() -> Any:
        async with serve(runtime, "127.0.0.1", 0) as server:
            port = server.sockets[0].getsockname()[1]
            ctrl = Controller()
            try:
                hello = await ctrl.connect(f"ws://127.0.0.1:{port}/ws/v1")
                assert hello["case"] == case
                return await play(ctrl, model, ["surgeon-1"], lines.append)
            finally:
                await ctrl.close()

    summary = asyncio.run(scenario())
    assert [c["name"] for c in summary.commands] == ["confirm_case_identity", "set_operator", "start_session",
                                                     "set_tool"]
    assert not summary.rejected()
    assert lines == ["clutch 1", "stop 0"]
    assert summary.frames_sent == model.frame_count() == 13
    for msg in received:
        errors = list(client_schema.iter_errors(msg))
        assert not errors, f"{msg['type']}: {errors[0].message}"
    frames = [m["data"] for m in received if m["type"] == "hand_frame"]
    assert [f["frame_id"] for f in frames] == list(range(13))
    assert received[0]["type"] == "hello" and received[0]["data"]["role"] == "controller"


# --- HTTP client ----------------------------------------------------------------------------------

def test_the_api_client_ignores_proxies_from_the_environment(monkeypatch: pytest.MonkeyPatch) -> None:
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            body = b'{"ok": true}'
            self.send_response(200)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args: object) -> None:
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        for var in ("HTTP_PROXY", "http_proxy"):
            monkeypatch.setenv(var, "http://127.0.0.1:9")  # discard port: a proxied request would fail
        for var in ("NO_PROXY", "no_proxy"):
            monkeypatch.delenv(var, raising=False)
        t0 = time.monotonic()
        resp = Api(f"http://127.0.0.1:{server.server_address[1]}", timeout_s=5).request("GET", "/x")
        assert resp.status == 200 and resp.json() == {"ok": True}
        assert time.monotonic() - t0 < 5
    finally:
        server.shutdown()
