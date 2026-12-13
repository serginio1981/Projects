#!/usr/bin/env python3
"""STARKPEL end-to-end demonstration on one machine (research prototype, not a medical device).

Builds and starts the real components (firmware simulator, edge runtime, pipeline, control plane,
MQTT bridge and a local broker) in a temporary directory, with ephemeral keys and ports, and walks
one synthetic case from the pipeline to a rehearsal session on the table and back to the cloud.
Every check is explicit; a step that cannot run here is reported as ``skipped`` with the reason.

    tools/e2e/.venv/bin/python tools/e2e/run_demo.py [--work-dir DIR] [--report FILE]

Exit code: 0 when every required step passed, 1 otherwise.
"""

from __future__ import annotations

import argparse
import asyncio
import hashlib
import io
import json
import os
import shutil
import sys
import tarfile
import tempfile
import time
from collections.abc import Callable
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any

from e2e_lib import hand, procs, sessionlog
from e2e_lib.http import Api
from e2e_lib.report import Report, StepSkipped, check
from e2e_lib.tokens import Issuer, device_assertion
from e2e_lib.wsplayer import Controller, play

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
EDGE = ROOT / "edge"
CP = ROOT / "cloud" / "control-plane"
PIPELINE = ROOT / "cloud" / "pipeline"
FIRMWARE = ROOT / "firmware" / "pedal-node"
SIMULATOR = ROOT / "simulator"
SCRIPT = HERE / "scripts" / "reference-myectomy.input-script.json"
EDGE_BIN = EDGE / "target" / "release" / "starkpel-edge"
HEADLESS_CONFIG = EDGE / "config" / "headless.toml"

TENANT = "tenant-e2e-a"
OTHER_TENANT = "tenant-e2e-b"
DEVICE = "table-e2e-01"
OTHER_DEVICE = "table-e2e-b01"
ISSUER = "urn:starkpel:e2e:identity-provider"
AUDIENCE = "urn:starkpel:control-plane:api"
API = "/api/v1"
EXPECTED_KINDS = {"session_start", "session_end", "input_hands", "input_peripheral", "command", "state_hash",
                  "gesture_event", "tool_arming", "measurement", "metric", "supervisor"}


def utc_iso(dt: datetime) -> str:
    return dt.astimezone(UTC).isoformat().replace("+00:00", "Z")


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def bundle_tar(bundle_dir: Path) -> bytes:
    """Uncompressed tar with manifest.json, manifest.sig and blobs/*.bin, as the upload route expects."""
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.PAX_FORMAT) as tar:
        for rel in ["manifest.json", "manifest.sig", *sorted(f"blobs/{p.name}" for p in
                                                            (bundle_dir / "blobs").iterdir())]:
            tar.add(bundle_dir / rel, arcname=rel, recursive=False)
    return buf.getvalue()


def wait_until(predicate: Any, timeout_s: float, what: str, interval_s: float = 0.5) -> Any:
    deadline = time.monotonic() + timeout_s
    last: Any = None
    while time.monotonic() < deadline:
        last = predicate()
        if last:
            return last
        time.sleep(interval_s)
    raise AssertionError(f"timed out after {timeout_s:.0f} s waiting for {what}")


class Demo:
    def __init__(self, work: Path, report: Report, skip_build: bool) -> None:
        self.work = work
        self.report = report
        self.skip_build = skip_build
        self.logs = work / "logs"
        self.logs.mkdir(parents=True, exist_ok=True)
        self.procs = procs.ProcessSet(self.logs)
        self.issuer = Issuer(ISSUER, AUDIENCE)
        self.py = sys.executable
        self.tokens: dict[str, str] = {}
        self.users: dict[str, str] = {}
        self.state: dict[str, Any] = {}
        self.api: Api | None = None

    # ---------------------------------------------------------------- helpers
    def run(self, name: str, argv: list[Any], **kw: Any) -> Any:
        done = procs.run(argv, self.logs / f"{name}.log", **kw)
        check(done.returncode == 0, f"{name} failed with exit code {done.returncode}; see {self.logs / name}.log:\n"
                                    f"{(done.stdout + done.stderr)[-1500:]}")
        return done

    def edge(self, name: str, *args: Any, expect_ok: bool = True, timeout_s: float = 600) -> Any:
        done = procs.run([EDGE_BIN, *args], self.logs / f"{name}.log", timeout_s=timeout_s)
        if expect_ok:
            check(done.returncode == 0, f"starkpel-edge {args[0]} failed ({done.returncode}): "
                                        f"{(done.stdout + done.stderr)[-1500:]}")
        return done

    def pipeline(self, name: str, *args: Any) -> Any:
        return self.run(name, [PIPELINE / ".venv" / "bin" / "python", "-m", "starkpel_pipeline", *args],
                        cwd=self.work)

    def tok(self, who: str) -> str:
        return self.tokens[who]

    def a(self) -> Api:
        if self.api is None:
            raise AssertionError("the control plane is not running")
        return self.api

    # ---------------------------------------------------------------- steps
    def contracts(self) -> None:
        done = self.run("contracts-validate", [self.py, ROOT / "contracts" / "tools" / "validate.py"], cwd=ROOT)
        self.state["contracts_summary"] = done.stdout.strip().splitlines()[-1:]

    def firmware(self, res: Any) -> None:
        build = self.work / "firmware-build"
        self.run("firmware-configure", ["cmake", "-S", FIRMWARE, "-B", build, "-DCMAKE_C_COMPILER=gcc"])
        self.run("firmware-build", ["cmake", "--build", build, "-j", str(os.cpu_count() or 2)])
        exe = next((p for p in build.rglob("pedal-node-sim") if p.is_file() and os.access(p, os.X_OK)), None)
        check(exe is not None, "pedal-node-sim was not produced by the firmware build")
        pedal = self.procs.start("pedal-node-sim", [exe, "0"], stdin_pipe=True)
        m = pedal.wait_for(r"LISTENING 127\.0\.0\.1 (\d+)", 10)
        self.state["pedal"] = pedal
        self.state["pedal_port"] = int(m.group(1))
        res.details["pedal_port"] = self.state["pedal_port"]

    def edge_build(self) -> None:
        if self.skip_build and EDGE_BIN.exists():
            raise StepSkipped(f"--skip-build: reusing {EDGE_BIN.relative_to(ROOT)} without rebuilding")
        self.run("edge-build", ["cargo", "build", "--release", "-p", "starkpel-runtime"], cwd=EDGE, timeout_s=3600)
        check(EDGE_BIN.exists(), f"{EDGE_BIN} missing after the build")

    def control_plane(self, res: Any) -> None:
        broker = self.procs.start("mqtt-broker", [self.py, "-m", "e2e_lib.broker"], cwd=HERE)
        port = int(broker.wait_for(r"BROKER_PORT (\d+)", 20).group(1))
        cp_dir = self.work / "control-plane"
        for sub in ("storage", "tmp", "keys"):
            (cp_dir / sub).mkdir(parents=True, exist_ok=True)
        (cp_dir / "keys").chmod(0o700)
        jwks = cp_dir / "jwks.json"
        self.issuer.write_jwks(jwks)
        env = {
            "STARKPEL_CP_DATABASE_URL": f"sqlite:///{cp_dir / 'cp.sqlite3'}",
            "STARKPEL_CP_JWT_ISSUER": ISSUER, "STARKPEL_CP_JWT_AUDIENCE": AUDIENCE,
            "STARKPEL_CP_JWT_JWKS_FILE": str(jwks), "STARKPEL_CP_JWT_ALGORITHMS": '["ES256"]',
            "STARKPEL_CP_STORAGE_BACKEND": "local", "STARKPEL_CP_STORAGE_LOCAL_ROOT": str(cp_dir / "storage"),
            "STARKPEL_CP_TEMP_DIR": str(cp_dir / "tmp"), "STARKPEL_CP_KEY_PROVIDER_LOCAL_DIR": str(cp_dir / "keys"),
            "STARKPEL_CP_MQTT_HOST": "127.0.0.1", "STARKPEL_CP_MQTT_PORT": str(port),
            "STARKPEL_CP_DEVICE_ACCESS_TOKEN_TTL_S": "3600", "STARKPEL_CP_BRIDGE_TICK_S": "0.2",
            "STARKPEL_CP_BRIDGE_MAINTENANCE_S": "1.0", "STARKPEL_CP_USER_REF_REFRESH_S": "1",
        }
        self.state["cp_env"] = env
        venv = CP / ".venv" / "bin"
        self.run("cp-alembic", [venv / "alembic", "upgrade", "head"], cwd=CP, env=env)
        api = self.procs.start("control-plane-api", [venv / "uvicorn", "--factory", "starkpel_cp.main:create_app",
                                                     "--host", "127.0.0.1", "--port", "0"], cwd=CP, env=env)
        api_port = int(api.wait_for(r"Uvicorn running on http://127\.0\.0\.1:(\d+)", 60).group(1))
        self.api = Api(f"http://127.0.0.1:{api_port}")
        wait_until(lambda: self.a().request("GET", "/healthz", expect=None).status == 200, 30, "API /healthz")
        bridge = self.procs.start("mqtt-bridge", [venv / "python", "-m", "starkpel_cp.bridge"], cwd=CP, env=env)
        time.sleep(1.0)
        check(bridge.alive(), f"the MQTT bridge exited: {bridge.tail()}")
        self.state.update(broker_port=port, api_port=api_port)
        res.details.update(broker_port=port, api_port=api_port)

    def tenants_and_users(self, res: Any) -> None:
        api = self.a()
        self.tokens["platform"] = self.issuer.token("platform-admin-1", ["platform_admin"], None)
        for tenant, label in ((TENANT, "Tenant A (demo)"), (OTHER_TENANT, "Tenant B (demo)")):
            api.post(f"{API}/tenants", self.tok("platform"), {"tenant_id": tenant, "display_name": label})
        roles = {"admin": "tenant_admin", "engineer": "case_engineer", "imaging": "imaging_specialist",
                 "surgeon": "surgeon"}
        for who, role in roles.items():
            sub = f"{who}-e2e-1"
            self.users[who] = sub
            self.tokens[who] = self.issuer.token(sub, [role], TENANT)
            api.get(f"{API}/tenant", self.tok(who))  # the first request makes the user known in the tenant
        self.tokens["b-admin"] = self.issuer.token("admin-e2e-b", ["tenant_admin"], OTHER_TENANT)
        res.details["users"] = self.users

    def pipeline_and_case(self, res: Any) -> None:
        api = self.a()
        keys = self.work / "pipeline-keys"
        self.pipeline("pipeline-keys", "keys", "generate", "--out", keys)
        pub = json.loads((keys / "bundle_signing.pub.json").read_text(encoding="utf-8"))
        api.post(f"{API}/signing-keys", self.tok("admin"), pub)
        case = api.post(f"{API}/cases", self.tok("engineer"), {"title": "Synthetic phantom (e2e)"}).json()
        case_id = case["case_id"]
        res.details["case_id"] = case_id
        etag = self.case_etag(case_id)
        api.post(f"{API}/cases/{case_id}/source", self.tok("engineer"), {"kind": "synthetic_phantom"},
                 headers={"if-match": etag})
        draft, bundle = self.work / "draft", self.work / "bundle"
        self.pipeline("pipeline-phantom", "phantom", "--out", draft, "--case-id", case_id)
        self.pipeline("pipeline-bundle", "bundle", "--in", draft, "--key", keys / "bundle_signing.key",
                      "--out", bundle)
        manifest_sha = sha256_file(bundle / "manifest.json")
        self.pipeline("pipeline-verify", "verify", "--bundle", bundle, "--pubkey", keys / "bundle_signing.pub.json",
                      "--expect-manifest-sha256", manifest_sha)
        self.state.update(keys=keys, pubkey=keys / "bundle_signing.pub.json", case_id=case_id, bundle=bundle,
                          manifest_sha=manifest_sha)
        res.details["manifest_sha256"] = manifest_sha

    def case_etag(self, case_id: str) -> str:
        resp = self.a().request("GET", f"{API}/cases/{case_id}", token=self.tok("engineer"))
        etag = resp.etag
        if etag is None:
            etag = f'"{resp.json()["row_version"]}"'
        return etag

    def upload_and_approve(self, res: Any) -> None:
        api, case_id, sha = self.a(), self.state["case_id"], self.state["manifest_sha"]
        t0 = time.monotonic()
        api.request("POST", f"{API}/cases/{case_id}/bundles", token=self.tok("engineer"),
                    body=bundle_tar(self.state["bundle"]), content_type="application/x-tar",
                    headers={"if-match": self.case_etag(case_id)})
        self.report.measured["bundle_upload_s"] = round(time.monotonic() - t0, 3)
        api.post(f"{API}/cases/{case_id}/qc-reviews", self.tok("imaging"), {"manifest_sha256": sha, "outcome": "pass"},
                 headers={"if-match": self.case_etag(case_id)})
        api.post(f"{API}/cases/{case_id}/approvals", self.tok("surgeon"),
                 {"manifest_sha256": sha, "decision": "approved", "scope_note": "Rehearsal on a synthetic phantom."},
                 headers={"if-match": self.case_etag(case_id)})
        case = api.get(f"{API}/cases/{case_id}", self.tok("engineer"))
        res.details["case_state"] = case.get("state")
        check(case.get("state") == "clinically_approved",
              f"the case should be clinically_approved after QC and approval, it is {case.get('state')!r}")

    def enroll(self, tenant: str, device_id: str, admin: str, out: Path) -> dict[str, Any]:
        api = self.a()
        api.post(f"{API}/devices", self.tok(admin), {"device_id": device_id})
        token = api.post(f"{API}/devices/{device_id}/enrollment-tokens", self.tok(admin), {}).json()["token"]
        self.edge(f"keys-csr-{device_id}", "keys", "csr", "--tenant", tenant, "--device", device_id,
                  "--out-dir", out)
        csr = (out / "device.csr.pem").read_text(encoding="ascii")
        enrolled = api.request("POST", f"{API}/device/enroll", json_body={"enrollment_token": token,
                                                                          "csr_pem": csr}).json()
        (out / "device.cert.pem").write_text(enrolled["certificate_pem"], encoding="ascii")
        assertion = device_assertion((out / "device.key.pem").read_bytes(), enrolled["certificate_pem"],
                                     device_id, tenant)
        access = api.request("POST", f"{API}/device/token", json_body={"assertion": assertion}).json()
        token_file = out / "device-access.token"
        token_file.write_text(access["access_token"], encoding="ascii")
        token_file.chmod(0o600)
        return {"enrolled": enrolled, "access_token": access["access_token"], "token_file": token_file,
                "expires_in": access.get("expires_in")}

    def devices(self, res: Any) -> None:
        dev = self.enroll(TENANT, DEVICE, "admin", self.work / "device-keys")
        self.state["device"] = dev
        usages = sorted(u for k in dev["enrolled"]["trust_store"] for u in k["usages"])
        res.details.update(trust_store_usages=usages, access_token_expires_in=dev["expires_in"])
        check("bundle" in usages and "ticket" in usages, f"trust store lacks bundle or ticket keys: {usages}")
        other = self.enroll(OTHER_TENANT, OTHER_DEVICE, "b-admin", self.work / "device-keys-b")
        self.state["other_device"] = other
        self.a().post(f"{API}/devices/{DEVICE}/cases", self.tok("engineer"), {"case_id": self.state["case_id"]})

    def edge_config(self, name: str, *, with_bundle: bool) -> Path:
        dev = self.state["device"]
        base = self.work / "edge"
        lines = [
            "# Generated by tools/e2e/run_demo.py for one run (temporary directory).",
            "[server]", 'bind = "127.0.0.1:0"', "",
            "[io]", 'hands = "websocket"', 'peripheral = "tcp"',
            f'peripheral_tcp_addr = "127.0.0.1:{self.state["pedal_port"]}"', "",
            "[runtime.session]", "ticket_required = true", "",
            "# a state_hash on every tick, so that the replay compares every tick of the live session",
            "[runtime.recording]", "state_hash_every_ticks = 1", "",
            "[runtime.paths]", f'sessions_dir = "{base / "sessions"}"', f'cases_dir = "{base / "cases"}"', "",
        ]
        if with_bundle:
            lines += ["[case]", f'bundle_dir = "{self.state["store_bundle"]}"', f'pubkey = "{self.state["pubkey"]}"',
                      ""]
        lines += [
            "[agent]", "enabled = true", f'tenant_id = "{TENANT}"', f'device_id = "{DEVICE}"',
            f'data_dir = "{base / "agent"}"', 'mqtt_host = "127.0.0.1"', f"mqtt_port = {self.state['broker_port']}",
            "permit_refresh_ms = 1000", "clock_rtc_backed = true", "",
        ]
        for key in dev["enrolled"]["trust_store"]:
            usages = ", ".join(f'"{u}"' for u in key["usages"] if u in ("bundle", "ticket"))
            if not usages:
                continue
            lines += ["[[agent.trusted_keys]]", f'key_id = "{key["key_id"]}"',
                      f'public_key_hex = "{key["public_key_hex"]}"', f"usages = [{usages}]", ""]
        lines += ["[agent.http]", f'base_url = "http://127.0.0.1:{self.state["api_port"]}{API}"', "allow_http = true",
                  f'bearer_token_file = "{dev["token_file"]}"', ""]
        path = self.work / f"{name}.toml"
        path.write_text("\n".join(lines), encoding="utf-8")
        return path

    def start_edge(self, name: str, config: Path) -> tuple[procs.Proc, str]:
        proc = self.procs.start(name, [EDGE_BIN, "run", "--config", config], cwd=self.work)
        addr = proc.wait_for(r"ready address=(\S+)", 60).group(1)
        return proc, addr

    def shadow(self) -> dict[str, Any]:
        return self.a().get(f"{API}/devices/{DEVICE}/shadow", self.tok("admin"))

    def case_sync(self, res: Any) -> None:
        config = self.edge_config("edge-sync", with_bundle=False)
        t0 = time.monotonic()
        proc, addr = self.start_edge("edge-sync", config)
        res.details["edge_address"] = addr
        sha = self.state["manifest_sha"]

        def synced() -> dict[str, Any] | None:
            shadow = self.shadow()
            text = json.dumps(shadow.get("reported") or {})
            return shadow if sha in text and "synced" in text else None

        shadow = wait_until(synced, 90, "the reported shadow to show the case as synced")
        self.report.measured["case_sync_s"] = round(time.monotonic() - t0, 2)
        res.details["reported"] = shadow.get("reported")
        cases = (shadow.get("reported") or {}).get("cases") or []
        entry = next((c for c in cases if c.get("manifest_sha256") == sha), None) if isinstance(cases, list) else None
        check(entry is not None and entry.get("sync_state") == "synced",
              f"reported shadow does not list the case as synced: {json.dumps(shadow.get('reported'))[:800]}")
        store = next(iter((self.work / "edge" / "agent").rglob(f"cases/{sha}")), None)
        check(store is not None and (store / "manifest.json").exists(),
              "the agent store has no verified copy of the bundle")
        check(sha256_file(store / "manifest.json") == sha, "the stored manifest does not match the published one")
        self.state["store_bundle"] = store
        code = self.procs.stop(proc)
        res.details["edge_exit_code"] = code
        check(code == 0, f"starkpel-edge did not stop cleanly on SIGTERM (exit {code}): {proc.tail()}")

    def ticket(self, *, validity_s: int, not_before: datetime | None = None) -> dict[str, Any]:
        body: dict[str, Any] = {"device_id": DEVICE, "case_id": self.state["case_id"], "validity_s": validity_s,
                                "authorized_users": [{"user_id": self.users["surgeon"], "role": "surgeon"}]}
        if not_before is not None:
            body["not_before"] = utc_iso(not_before)
        return self.a().post(f"{API}/tickets", self.tok("admin"), body).json()

    def online(self) -> bool:
        device = self.a().get(f"{API}/devices/{DEVICE}", self.tok("admin")) or {}
        return (device.get("presence") or {}).get("status") == "online"

    def reported_ticket(self, ticket_id: str) -> dict[str, Any] | None:
        tickets = (self.shadow().get("reported") or {}).get("tickets") or []
        return next((t for t in tickets if t.get("ticket_id") == ticket_id), None)

    async def session_async(self, res: Any) -> None:
        config = self.edge_config("edge-live", with_bundle=True)
        self.state["live_config"] = config
        proc, addr = self.start_edge("edge-live", config)
        self.state["edge_live"] = proc
        self.state["edge_live_addr"] = addr
        res.details["edge_address"] = addr
        model = hand.ScriptModel(json.loads(SCRIPT.read_text(encoding="utf-8")),
                                 hand.load_canonical_poses(ROOT / "contracts" / "vectors" / "hand-poses.json"))
        ctrl = Controller()
        try:
            hello = await ctrl.connect(f"ws://{addr}/ws/v1")
            case = hello.get("case") or {}
            check(case.get("manifest_sha256") == self.state["manifest_sha"],
                  f"the runtime announced another case: {case}")
            check((hello.get("session") or {}).get("ticket_required") is True, "the runtime does not require tickets")
            wait_until(self.online, 30, "the device presence (online) to reach the control plane")
            # negative: an expired ticket does not authorize a session. The control plane does not send
            # tickets that have already expired, so this one is still valid for a few seconds when it
            # reaches the table and expires there before the session is requested.
            short = self.ticket(validity_s=60, not_before=datetime.now(UTC) - timedelta(seconds=50))
            short_report = wait_until(lambda: self.reported_ticket(short["ticket_id"]), 20,
                                      "the agent to report the short ticket")
            not_after = datetime.fromisoformat(short["not_after"].replace("Z", "+00:00"))
            await asyncio.sleep(max(0.0, (not_after - datetime.now(UTC)).total_seconds()) + 2.5)
            results = await ctrl.open_session(self.users["surgeon"])
            log = proc.output()
            granted, withdrawn = log.find("session permit granted"), log.find("session permit withdrawn")
            refused = log.find("start_session refused by the ticket check")
            res.details["expired_ticket"] = {"ticket_id": short["ticket_id"], "not_after": short["not_after"],
                                             "reported": short_report, "results": results,
                                             "edge_log_permit_granted_withdrawn_refused":
                                                 0 <= granted < withdrawn < refused}
            check(short_report.get("status") == "accepted", f"the short ticket was not accepted: {short_report}")
            check(results[-1].get("status") != "applied",
                  f"start_session was applied with an expired ticket: {results[-1]}")
            check(0 <= granted < withdrawn < refused, "the runtime log should show the permit granted by the short "
                                                      "ticket, withdrawn at its expiry, then the refusal")
            # valid ticket, then the reference script in real time
            valid = self.ticket(validity_s=1800)
            res.details["ticket_id"] = valid["ticket_id"]
            self.state["ticket_id"] = valid["ticket_id"]
            t_issue = time.monotonic()
            valid_report = wait_until(lambda: self.reported_ticket(valid["ticket_id"]), 20,
                                      "the agent to report the valid ticket")
            self.report.measured["ticket_issue_to_reported_s"] = round(time.monotonic() - t_issue, 2)
            res.details["valid_ticket_reported"] = valid_report
            check(valid_report.get("status") == "accepted", f"the agent did not accept the ticket: {valid_report}")
            # the runtime refreshes its permit from the agent every permit_refresh_ms (1 s here)
            await asyncio.sleep(2.5)
            pedal: procs.Proc = self.state["pedal"]
            summary = await play(ctrl, model, [self.users["surgeon"]], pedal.send_line)
            await asyncio.sleep(1.0)
            session_events = ctrl.events_of("session")
            started = next((e for e in session_events if e.get("action") == "started"), None)
            ended = next((e for e in session_events if e.get("action") == "ended"), None)
            res.details.update(commands=len(summary.commands), rejected=summary.rejected(),
                               frames_sent=summary.frames_sent,
                               max_frame_lateness_ms=round(summary.max_frame_lateness_ms, 2),
                               peripheral_lines=summary.peripheral_lines, ws_errors=ctrl.errors[:5],
                               supervisor=[(e.get("from"), e.get("to"), e.get("reasons"))
                                           for e in ctrl.events_of("supervisor_transition")])
            self.report.measured["ws_max_frame_send_lateness_ms"] = round(summary.max_frame_lateness_ms, 2)
            if ctrl.latency_reports:
                self.report.measured["runtime_latency_report_last"] = ctrl.latency_reports[-1]
            check(started is not None, f"no session started event; commands: {summary.commands[:3]}")
            check(ended is not None, "no session ended event after end_session")
            check(not summary.rejected(), f"commands rejected during the script: {summary.rejected()}")
            self.state["session_id"] = started["session_id"]
        finally:
            await ctrl.close()

    def session(self, res: Any) -> None:
        asyncio.run(self.session_async(res))

    def live_log(self, res: Any) -> None:
        sid = self.state["session_id"]
        path = self.work / "edge" / "sessions" / f"{sid}.jsonl"
        check(path.exists(), f"session log {path} does not exist")
        chain = sessionlog.verify_chain(path.read_bytes())
        res.details["chain"] = chain.summary()
        check(chain.verdict == "complete", f"the session log chain does not verify: {chain.summary()}")
        records = chain.parsed
        kinds = {r["kind"] for r in records}
        check(kinds >= EXPECTED_KINDS, f"record types missing from the log: {sorted(EXPECTED_KINDS - kinds)}")
        schema_errors = session_log_schema_errors(records)
        res.details["schema_errors"] = schema_errors[:20]
        check(not schema_errors, f"records that do not validate against session-log-record: seq {schema_errors[:10]}")
        self.state["live_log"] = path
        self.state["live_records"] = records
        facts = analyse_log(records)
        res.details.update(facts)
        self.state["live_facts"] = facts
        check(facts["clutch_from_pedal"], "the log has no clutch press from the pedal node")
        check(facts["removed_volume_mm3"] and facts["removed_volume_mm3"] > 0,
              f"no removed volume in the log: {facts['removed_volume_mm3']}")
        check(facts["stop_intervals"], "the stop was never asserted in the log")
        check(any(to == "stopped" and "stop_asserted" in (reasons or []) for _, to, reasons in facts["supervisor"]),
              f"the supervisor did not go to stopped on the stop: {facts['supervisor']}")
        check(facts["stop_with_clutch_pressed"],
              "the stop was asserted with the clutch released: the clutch alone would have ended the stroke, "
              "so the log cannot show that the stop froze the simulation")
        check(facts["removed_during_stop"] == 0,
              f"tetrahedra were removed while the stop was active: {facts['removed_during_stop']}")
        check(facts["state_changes_during_stop"] == 0,
              f"the simulation state changed while the stop was active: {facts['state_changes_during_stop']} state "
              "hashes differ from the state at the stop")
        check(facts["measurements"], "no distance measurement in the log")
        self.report.measured.update(removed_volume_mm3=facts["removed_volume_mm3"],
                                    residual_thickness_mm=facts.get("residual_thickness_mm"),
                                    distance_measurements_mm=facts["measurements"])

    def replay(self, res: Any, log_key: str, config: Path | None) -> None:
        args = ["replay", "--session", self.state[log_key], "--bundle", self.state["store_bundle"],
                "--pubkey", self.state["pubkey"]]
        if config is not None:
            args += ["--config", config]
        t0 = time.monotonic()
        done = self.edge(f"replay-{log_key}", *args, expect_ok=False)
        elapsed = time.monotonic() - t0
        out = done.stdout.strip()
        doc = json.loads(out[out.index("{"):]) if "{" in out else {}
        res.details["replay"] = {k: v for k, v in doc.items() if not isinstance(v, list | dict)}
        self.report.measured[f"replay_{log_key}_hashes_compared"] = doc.get("hashes_compared")
        res.details["replay_exit_code"] = done.returncode
        self.report.measured[f"replay_{log_key}_s"] = round(elapsed, 2)
        check(done.returncode == 0, f"replay failed ({done.returncode}): {(done.stdout + done.stderr)[-1200:]}")
        check(doc.get("matches") is True and doc.get("hash_divergences") == 0 and doc.get("final_hash_matches") is True,
              f"replay does not reproduce the state hashes: {out[:800]}")
        check((doc.get("hashes_compared") or 0) > 100, f"too few state hashes compared: {doc.get('hashes_compared')}")

    def upload_and_summary(self, res: Any) -> None:
        api, sid = self.a(), self.state["session_id"]

        def uploaded() -> dict[str, Any] | None:
            r = api.request("GET", f"{API}/sessions/{sid}", token=self.tok("admin"), expect=None)
            if r.status != 200:
                return None
            doc = r.json()
            return doc if doc.get("status") == "verified" else None

        t0 = time.monotonic()
        try:
            doc = wait_until(uploaded, 90, "the session log upload, verified against its session_ended anchor")
        except AssertionError:
            r = api.request("GET", f"{API}/sessions/{sid}", token=self.tok("admin"), expect=None)
            raise AssertionError(f"session not verified: HTTP {r.status} {r.short()}") from None
        self.report.measured["session_upload_wait_s"] = round(time.monotonic() - t0, 2)
        res.details["session"] = doc
        summary = api.get(f"{API}/sessions/{sid}/plan-summary", self.tok("surgeon"))["summary"]
        removed = (summary.get("removed") or {}).get("volume_mm3")
        distances = [m["value"] for m in summary.get("final_measurements", []) if m.get("kind") == "distance"]
        res.details["plan_summary"] = {k: summary.get(k) for k in ("log_verdict", "ticket_id", "end_reason",
                                                                   "duration_s", "plan", "removed", "actions",
                                                                   "warnings_by_code", "tools_used")}
        res.details["plan_summary"]["distances_mm"] = distances
        local = self.state.get("live_facts")
        check(local is not None, "step 11 did not analyse the live session log")
        check(removed is not None and abs(removed - local["removed_volume_mm3"]) < 1e-9 * max(1.0, removed),
              f"plan summary removed volume {removed} differs from the log ({local['removed_volume_mm3']})")
        check(sorted(round(d, 3) for d in distances) == sorted(local["measurements"]),
              f"plan summary distances {distances} differ from the log ({local['measurements']})")
        check(summary.get("ticket_id") == self.state.get("ticket_id"), "plan summary names another ticket")
        check((summary.get("plan") or {}).get("baseline") and (summary.get("plan") or {}).get("final"),
              "plan summary lacks the baseline or the final plan")
        check((summary.get("warnings_by_code") or {}).get("stop_asserted"), "plan summary does not count the stop")

    def telemetry(self, res: Any) -> None:
        api = self.a()
        device = api.get(f"{API}/devices/{DEVICE}", self.tok("admin"))
        res.details["device"] = {k: device.get(k) for k in ("status", "presence", "last_seen_at", "peripheral")}
        check((device.get("presence") or {}).get("status") == "online", f"presence did not arrive: {device}")
        lat = wait_until(lambda: (api.get(f"{API}/devices/{DEVICE}/telemetry/latency", self.tok("admin")) or {}).get(
            "items"), 45, "latency telemetry in the control plane", interval_s=1.0)
        res.details["latency_items"] = len(lat)
        res.details["latency_last"] = lat[-1]
        self.report.measured["latency_telemetry_last"] = lat[-1]

    def negatives(self, res: Any) -> None:
        api = self.a()
        # 1. a bundle with one altered byte, rejected by the cloud ...
        case = api.post(f"{API}/cases", self.tok("engineer"), {"title": "Tampered bundle (e2e)"}).json()
        cid = case["case_id"]
        api.post(f"{API}/cases/{cid}/source", self.tok("engineer"), {"kind": "synthetic_phantom"},
                 headers={"if-match": self.case_etag(cid)})
        draft, bundle = self.work / "draft-b", self.work / "bundle-tampered"
        self.pipeline("pipeline-phantom-b", "phantom", "--out", draft, "--case-id", cid)
        self.pipeline("pipeline-bundle-b", "bundle", "--in", draft, "--key", self.state["keys"] / "bundle_signing.key",
                      "--out", bundle)
        flip_one_byte(bundle)
        r = api.request("POST", f"{API}/cases/{cid}/bundles", token=self.tok("engineer"), body=bundle_tar(bundle),
                        content_type="application/x-tar", headers={"if-match": self.case_etag(cid)}, expect=None)
        res.details["cloud_tampered"] = {"status": r.status, "body": r.short()[:300]}
        check(400 <= r.status < 500 and "hash" in r.short(), f"the cloud accepted a tampered bundle: {r.status}")
        # ... and by the table
        table_copy = self.work / "store-tampered"
        shutil.copytree(self.state["store_bundle"], table_copy)
        flip_one_byte(table_copy)
        done = self.edge("verify-tampered", "verify-bundle", "--bundle", table_copy, "--pubkey", self.state["pubkey"],
                         expect_ok=False)
        res.details["table_tampered_exit"] = done.returncode
        check(done.returncode != 0, "starkpel-edge verify-bundle accepted a tampered bundle")
        ok = self.edge("verify-intact", "verify-bundle", "--bundle", self.state["store_bundle"], "--pubkey",
                       self.state["pubkey"], expect_ok=False)
        check(ok.returncode == 0, f"verify-bundle rejected the intact bundle: {ok.stdout[-400:]}{ok.stderr[-400:]}")
        # 2. a device of another tenant is refused
        other = self.state["other_device"]
        sha = self.state["manifest_sha"]
        r = api.request("GET", f"{API}/device/bundles/{sha}/manifest.json", token=other["access_token"], expect=None)
        res.details["other_tenant_device_bundle"] = r.status
        check(r.status in (403, 404), f"a device of another tenant read the bundle: HTTP {r.status}")
        r = api.request("GET", f"{API}/device/bundles/{sha}/manifest.json", token=self.state["device"]["access_token"],
                        expect=None)
        check(r.status == 200, f"the assigned device cannot read its bundle: HTTP {r.status}")
        r = api.request("POST", f"{API}/devices/{OTHER_DEVICE}/cases", token=self.tok("engineer"),
                        json_body={"case_id": self.state["case_id"]}, expect=None)
        res.details["publish_to_other_tenant_device"] = r.status
        check(r.status in (403, 404), f"a case was published to a device of another tenant: HTTP {r.status}")

    def headless_run(self, name: str, script: Path) -> tuple[sessionlog.ChainResult, dict[str, Any]]:
        out = self.work / "headless" / f"{name}.jsonl"
        out.parent.mkdir(parents=True, exist_ok=True)
        t0 = time.monotonic()
        self.edge(name, "run", "--headless", "--config", HEADLESS_CONFIG, "--script", script,
                  "--bundle", self.state["store_bundle"], "--pubkey", self.state["pubkey"], "--session-out", out)
        self.report.measured[f"{name}_s"] = round(time.monotonic() - t0, 2)
        chain = sessionlog.verify_chain(out.read_bytes())
        check(chain.verdict == "complete", f"{name} log chain: {chain.summary()}")
        schema_errors = session_log_schema_errors(chain.parsed)
        check(not schema_errors, f"{name}: records that do not validate against session-log-record: "
                                 f"seq {schema_errors[:10]}")
        rejected = [r for r in chain.parsed if r["kind"] == "command" and r["data"].get("status") != "applied"]
        check(not rejected, f"commands rejected in the {name} run: {rejected[:2]}")
        return chain, analyse_log(chain.parsed)

    def headless(self, res: Any) -> None:
        chain, facts = self.headless_run("headless_script", SCRIPT)
        self.state["headless_log"] = self.work / "headless" / "headless_script.jsonl"
        res.details.update(chain=chain.summary(), **{k: facts[k] for k in (
            "removed_volume_mm3", "removed_tet_count", "removals", "measurements", "stop_intervals",
            "stop_with_clutch_pressed", "removed_during_stop", "state_changes_during_stop")})
        check(facts["stop_intervals"] and facts["stop_with_clutch_pressed"],
              f"the headless run has no stop asserted with the clutch pressed: {facts['stop_intervals']}")
        check(facts["removed_during_stop"] == 0 and facts["state_changes_during_stop"] == 0,
              f"the simulation changed during the stop (headless): {facts['removed_during_stop']} tetrahedra, "
              f"{facts['state_changes_during_stop']} state hashes")
        # counterfactual: the same script without the stop must remove tissue inside the stop window,
        # otherwise "nothing removed during the stop" would hold whatever the stop does
        script = json.loads(SCRIPT.read_text(encoding="utf-8"))
        cf_path = self.work / "headless" / "without-stop.input-script.json"
        cf_path.write_text(json.dumps(script_without_stop(script), indent=2), encoding="utf-8")
        _, cf = self.headless_run("headless_without_stop", cf_path)
        start, end = facts["stop_intervals"][0]
        in_window = [(tick, n) for tick, n in cf["removals"] if start < tick <= end]
        res.details["without_stop"] = {k: cf[k] for k in ("removed_tet_count", "removed_volume_mm3", "removals")}
        res.details["without_stop"]["removed_in_stop_window"] = in_window
        self.report.measured["without_stop_extra_tetrahedra"] = (cf["removed_tet_count"] or 0) - (
            facts["removed_tet_count"] or 0)
        check(in_window and (cf["removed_tet_count"] or 0) > (facts["removed_tet_count"] or 0),
              f"without the stop the script removes nothing more inside the stop window {start}..{end} "
              f"({cf['removals']}): the stop check would hold whatever the stop does")
        # the WebSocket player's hand model against the runtime's script adapter
        model = hand.ScriptModel(script, hand.load_canonical_poses(ROOT / "contracts" / "vectors" / "hand-poses.json"))
        worst = 0.0
        frames = [r["data"]["frame"] for r in chain.parsed if r["kind"] == "input_hands"]
        for frame in frames:
            mine = model.hands_at(model.frame_time_ms(frame["frame_id"]))
            check(len(mine) == len(frame["hands"]), f"frame {frame['frame_id']}: hand count differs")
            for a, b in zip(mine, frame["hands"], strict=True):
                for ja, jb in zip(a["joints"], b["joints"], strict=True):
                    worst = max(worst, *(abs(x - y) for x, y in zip(ja, jb, strict=True)))
        res.details["hand_frames_compared"] = len(frames)
        res.details["hand_model_max_abs_diff_m"] = worst
        check(frames and worst <= 1e-6, f"the player's hand model differs from the runtime by {worst} m")

    def screenshot(self, res: Any, png: Path) -> None:
        """The built web simulator against the live runtime (vite preview proxies to it)."""
        if not (SIMULATOR / "dist" / "index.html").exists():
            raise StepSkipped("simulator/dist is not built (make simulator)")
        vite = SIMULATOR / "node_modules" / ".bin" / "vite"
        if not vite.exists() or shutil.which("node") is None:
            raise StepSkipped("node or simulator/node_modules is missing (make setup)")
        addr = self.state.get("edge_live_addr")
        live = self.state.get("edge_live")
        if addr is None or live is None or not live.alive():
            raise StepSkipped("the live runtime is not running (an earlier step failed)")
        preview = self.procs.start("vite-preview", [vite, "preview", "--port", "0", "--strictPort"], cwd=SIMULATOR,
                                   env={"STARKPEL_RUNTIME_URL": f"http://{addr}"})
        url = preview.wait_for(r"Local:\s+(http://127\.0\.0\.1:\d+/)", 30).group(1)
        png.parent.mkdir(parents=True, exist_ok=True)
        done = procs.run(["node", HERE / "scripts" / "screenshot.ts", url, png], self.logs / "screenshot.log",
                         timeout_s=180)
        self.procs.stop(preview)
        line = (done.stdout.strip().splitlines() or ["{}"])[-1]
        doc = json.loads(line) if line.startswith("{") else {"raw": line}
        res.details.update(doc)
        res.details["png"] = str(png)
        check(done.returncode == 0 and doc.get("ok") is True, f"simulator check failed: {line[:600]} "
                                                              f"{done.stderr[-600:]}")


def flip_one_byte(bundle: Path) -> None:
    blob = sorted((bundle / "blobs").iterdir(), key=lambda p: p.stat().st_size)[-1]
    data = bytearray(blob.read_bytes())
    data[len(data) // 2] ^= 0x01
    blob.write_bytes(bytes(data))


#: Upper bound of a stop interval that lasts until the end of the log.
OPEN_END = 1 << 62


def stop_periods(records: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Stop intervals from the ``input_peripheral`` records: ``start`` and ``end`` ticks and whether
    the clutch was still pressed when the stop was asserted (then only the stop can freeze the
    simulation; a released clutch would also end the stroke)."""
    periods: list[dict[str, Any]] = []
    current: dict[str, Any] | None = None
    for r in records:
        if r["kind"] != "input_peripheral":
            continue
        inputs, tick = r["data"]["inputs"], int(r["data"]["tick"])
        asserted = bool(inputs.get("stop_asserted"))
        if asserted and current is None:
            current = {"start": tick, "end": OPEN_END, "clutch_pressed_at_stop": bool(inputs.get("clutch_pressed"))}
        elif not asserted and current is not None:
            current["end"] = tick
            periods.append(current)
            current = None
    if current is not None:
        periods.append(current)
    return periods


def removals(records: list[dict[str, Any]]) -> list[tuple[int, int]]:
    """``(tick, tetrahedra removed since the previous state_hash)`` for every increase."""
    out: list[tuple[int, int]] = []
    prev = 0
    for r in records:
        if r["kind"] == "state_hash":
            removed = int(r["data"]["removed_tet_count"])
            if removed > prev:
                out.append((int(r["data"]["tick"]), removed - prev))
            prev = removed
    return out


def stop_effects(records: list[dict[str, Any]], start: int, end: int) -> tuple[int, int]:
    """What changed across one stop ``[start, end]``: tetrahedra removed and state hashes that differ
    from the state at the stop.

    The reference is the last ``state_hash`` at or before ``start``. Compared with it: every
    ``state_hash`` inside ``(start, end]`` (a frozen simulation writes none, or identical ones) and,
    for the removed count, also the first one after ``end``, which is the state the simulation
    resumes from: a removal applied while the steps were frozen shows up there. Nothing can be
    removed legitimately at that tick because the stop disarms the destructive tool
    (decision P-03), and the reference script releases the stop after the stroke has ended."""
    hashes = [(int(r["data"]["tick"]), int(r["data"]["removed_tet_count"]), r["data"]["sha256"])
              for r in records if r["kind"] == "state_hash"]
    before = [h for h in hashes if h[0] <= start]
    base_removed, base_sha = (before[-1][1], before[-1][2]) if before else (0, None)
    inside = [h for h in hashes if start < h[0] <= end]
    after = next((h for h in hashes if h[0] > end), None)
    seen = inside + ([after] if after is not None else [])
    removed = max((h[1] for h in seen), default=base_removed) - base_removed
    changed = sum(1 for h in inside if h[2] != base_sha)
    return max(0, removed), changed


def analyse_log(records: list[dict[str, Any]]) -> dict[str, Any]:
    """Facts the demonstration asserts on: clutch and stop from the peripheral, removed volume,
    measurements and whether the simulation changed while the stop was asserted."""
    clutch = any(r["kind"] == "input_peripheral" and r["data"]["inputs"].get("clutch_pressed") for r in records)
    periods = stop_periods(records)
    stop_intervals = [[p["start"], p["end"]] for p in periods]
    removed_during_stop = changed_during_stop = 0
    for p in periods:
        removed, changed = stop_effects(records, p["start"], p["end"])
        removed_during_stop += removed
        changed_during_stop += changed
    prev_removed: int | None = None
    for r in records:
        if r["kind"] == "state_hash":
            prev_removed = int(r["data"]["removed_tet_count"])
    volume = None
    for r in records:
        if r["kind"] == "metric" and r["data"].get("name") in ("rehearsal.removed_volume", "sim.removed_volume") \
                and r["data"].get("unit") == "mm3":
            volume = float(r["data"]["value"])
    measurements = [round(float(r["data"]["measurement"]["value"]), 3) for r in records
                    if r["kind"] == "measurement" and r["data"].get("action") == "created"
                    and r["data"]["measurement"].get("kind") == "distance"]
    residual = None
    for r in records:
        if r["kind"] == "metric" and r["data"].get("name") == "rehearsal.axis_residual_thickness":
            residual = round(float(r["data"]["value"]), 3)
    supervisor = [(r["data"].get("from"), r["data"].get("to"), r["data"].get("reasons")) for r in records
                  if r["kind"] == "supervisor"]
    return {"clutch_from_pedal": clutch, "stop_intervals": stop_intervals,
            "stop_with_clutch_pressed": any(p["clutch_pressed_at_stop"] for p in periods),
            "removed_during_stop": removed_during_stop, "state_changes_during_stop": changed_during_stop,
            "removed_volume_mm3": volume, "removed_tet_count": prev_removed, "removals": removals(records),
            "measurements": measurements, "residual_thickness_mm": residual, "supervisor": supervisor,
            "records": len(records)}


def script_without_stop(script: dict[str, Any]) -> dict[str, Any]:
    """The same input script with every ``stop`` level removed (``peripheral`` steps left empty are
    dropped): the counterfactual run that shows what the stop prevented."""
    out = json.loads(json.dumps(script))
    steps = []
    for step in out["steps"]:
        if step["action"] == "peripheral" and "stop" in step:
            del step["stop"]
            if not any(k in step for k in ("clutch", "aux", "connected")):
                continue
        steps.append(step)
    out["steps"] = steps
    out["name"] = f"{script['name']}-without-stop"
    return out


_SCHEMA_VALIDATOR: Any = None


def session_log_schema_errors(records: list[dict[str, Any]]) -> list[int]:
    """``schema_errors`` of ``session-log.md`` section 7.2: the ``seq`` of every record that does not
    validate against ``session-log-record.schema.json``. Replay requires it empty (section 6)."""
    global _SCHEMA_VALIDATOR
    if _SCHEMA_VALIDATOR is None:
        from jsonschema import Draft202012Validator
        from referencing import Registry, Resource

        schemas = sorted((ROOT / "contracts" / "jsonschema").glob("*.schema.json"))
        docs = [json.loads(p.read_text(encoding="utf-8")) for p in schemas]
        registry = Registry().with_resources([(d["$id"], Resource.from_contents(d)) for d in docs])
        schema = next(d for d in docs if d["$id"].endswith(":session-log-record"))
        _SCHEMA_VALIDATOR = Draft202012Validator(schema, registry=registry)
    return [int(r.get("seq", -1)) for r in records if not _SCHEMA_VALIDATOR.is_valid(r)]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--work-dir", type=Path, help="working directory (default: a new temporary directory)")
    parser.add_argument("--report", type=Path, help="report path (default: <work-dir>/e2e-report.json)")
    parser.add_argument("--skip-build", action="store_true", help="reuse edge/target/release/starkpel-edge if present")
    parser.add_argument("--screenshot", type=Path, default=None,
                        help="also capture the web simulator against the live runtime into this PNG")
    args = parser.parse_args()
    work = args.work_dir or Path(tempfile.mkdtemp(prefix="starkpel-e2e-"))
    work.mkdir(parents=True, exist_ok=True)
    if (work.resolve() / "x").is_relative_to(ROOT):
        print("error: the working directory must be outside the repository", file=sys.stderr)
        return 2
    # every endpoint is on loopback: keep proxies from the environment away from the child processes
    for var in ("NO_PROXY", "no_proxy"):
        os.environ[var] = ",".join(filter(None, ["127.0.0.1,localhost,::1", os.environ.get(var)]))
    report_path = args.report or work / "e2e-report.json"
    report = Report(report_path)
    demo = Demo(work, report, args.skip_build)
    print(f"[e2e] working directory: {work}", flush=True)

    def screenshot(r: Any) -> None:
        if args.screenshot is None:
            raise StepSkipped("not requested (--screenshot PATH)")
        demo.screenshot(r, args.screenshot)

    def stop_live_runtime() -> None:
        live = demo.state.get("edge_live")
        if live is not None:
            report.measured["edge_live_exit_code"] = demo.procs.stop(live)

    # (name, required, step, hook run before the step). A failed required step stops the run; the
    # steps after it are reported as skipped with the reason, never as passed.
    plan: list[tuple[str, bool, Callable[[Any], None], Callable[[], None] | None]] = [
        ("1. contracts: validate.py", True, lambda r: demo.contracts(), None),
        ("2. firmware: build and start pedal-node-sim", True, demo.firmware, None),
        ("3. edge: cargo build --release", True, lambda r: demo.edge_build(), None),
        ("4. control plane: broker, migrations, API, MQTT bridge", True, demo.control_plane, None),
        ("5. API: tenants and users (ephemeral identity provider)", True, demo.tenants_and_users, None),
        ("6. pipeline: keys, signing key, case, phantom, bundle, verify", True, demo.pipeline_and_case, None),
        ("7. API: upload bundle, QC, clinical approval", True, demo.upload_and_approve, None),
        ("8. API: enroll devices (CSR), device token, publish case", True, demo.devices, None),
        ("9. table: agent syncs the case (signature and hashes), shadow synced", True, demo.case_sync, None),
        ("10. table: expired ticket refused; ticket session over WebSocket with the pedal node", True, demo.session,
         None),
        ("11. session log: chain, schema, record types, removed volume, stop froze the simulation", False,
         demo.live_log, None),
        ("12. replay of the live session reproduces the state hashes", False,
         lambda r: demo.replay(r, "live_log", demo.state.get("live_config")), None),
        ("13. control plane: session uploaded, plan summary", False, demo.upload_and_summary, None),
        ("14. control plane: presence and latency telemetry", False, demo.telemetry, None),
        ("15. web simulator against the live runtime (Playwright)", False, screenshot, None),
        ("16. negatives: tampered bundle (cloud and table), device of another tenant", False, demo.negatives,
         stop_live_runtime),
        ("17. headless script run, counterfactual without the stop, hand-model cross-check", False, demo.headless,
         None),
        ("18. replay of the headless run", False, lambda r: demo.replay(r, "headless_log", HEADLESS_CONFIG), None),
    ]
    failed = False
    try:
        with demo.procs:
            for name, required, step, hook in plan:
                if failed:
                    report.skip(name, "not run: an earlier required step failed")
                    continue
                if hook is not None:
                    hook()
                try:
                    with report.step(name, required=required) as r:
                        step(r)
                except Exception as exc:  # a required step failed; the remaining steps are not run
                    failed = True
                    print(f"[e2e] stopped: {type(exc).__name__}: {str(exc)[:400]}", flush=True)
    except KeyboardInterrupt:
        failed = True
        print("[e2e] interrupted; every child process was stopped", flush=True)
    counts = report.counts()
    failed = failed or counts["failed"] > 0
    report.write({"work_dir": str(work), "logs": str(demo.logs), "result": "failed" if failed else "passed"})
    print(f"[e2e] steps: {counts['passed']} passed, {counts['failed']} failed, {counts['skipped']} skipped; "
          f"report: {report_path}", flush=True)
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
