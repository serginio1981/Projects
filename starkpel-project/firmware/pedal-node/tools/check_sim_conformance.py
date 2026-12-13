#!/usr/bin/env python3
"""Contract conformance of pedal-node-sim, checked from outside the firmware.

Everything on the host side is written here from contracts/specs/pedal-protocol.md,
without any code of this component: COBS, a bit-serial CRC-16/CCITT-FALSE and a
receiver with the limit, check order and reject reasons of sections 3 and 5.
This code is first checked against the shared vectors (contracts/vectors/), then
it talks to the simulator over TCP (127.0.0.1, port chosen by the system) and
drives its inputs through stdin. Python 3 standard library only.

    check_sim_conformance.py <pedal-node-sim> <contracts/vectors dir>

Exit status 0 if every check passes, 1 otherwise. Prints PN_SKIPPED and exits 0
if a vector file is missing (CTest reports the test as skipped).
"""
import json
import os
import random
import select
import socket
import subprocess
import sys
import time

FAILS = []
CHECKS = [0]
WAIT_S = 5.0  # upper bound of every wait; the checks themselves are exact


def check(cond, what):
    CHECKS[0] += 1
    if not cond:
        FAILS.append(what)
        print("  FAIL:", what, flush=True)


# --------------------------------------------------------------------------
# Protocol primitives written from the contract
# --------------------------------------------------------------------------
def crc16(data):
    reg = 0xFFFF
    for b in data:
        reg ^= b << 8
        for _ in range(8):
            reg = ((reg << 1) ^ 0x1021) & 0xFFFF if reg & 0x8000 else (reg << 1) & 0xFFFF
    return reg


def cobs_encode(data):
    """Canonical COBS (section 3.2): no trailing 01 after a final full block."""
    out = bytearray()
    block = bytearray()
    open_block = True
    for b in data:
        if not open_block:
            block = bytearray()
            open_block = True
        if b == 0:
            out.append(len(block) + 1)
            out += block
            block = bytearray()
        else:
            block.append(b)
            if len(block) == 254:
                out.append(255)
                out += block
                open_block = False
    if open_block:
        out.append(len(block) + 1)
        out += block
    return bytes(out)


def cobs_decode(enc):
    """Decoded bytes, or the error name of section 3.2 (first defect in byte order)."""
    if not enc:
        return "empty"
    out = bytearray()
    i = 0
    while i < len(enc):
        code = enc[i]
        i += 1
        if code == 0:
            return "zero_in_data"
        avail = enc[i:i + code - 1]
        if 0 in avail:
            return "zero_in_data"
        if len(avail) < code - 1:
            return "truncated_block"
        out += avail
        i += code - 1
        if code != 0xFF and i < len(enc):
            out.append(0)
    return bytes(out)


PAYLOAD_SIZE = {0x01: 8, 0x02: 8, 0x03: 8, 0x10: 2, 0x11: 0}
ACCEPTED_TYPES = {"host": (0x01, 0x02, 0x03), "node": (0x10, 0x11)}
COUNTER = {"overflow": "length_errors", "cobs_error": "cobs_errors",
           "too_short": "length_errors", "crc_mismatch": "crc_errors",
           "unknown_version": "version_errors", "unknown_type": "type_errors",
           "bad_length": "length_errors", "invalid_field": "field_errors"}
COUNTERS = ["cobs_errors", "length_errors", "crc_errors", "version_errors", "type_errors",
            "field_errors"]


def u32(b):
    return b[0] | b[1] << 8 | b[2] << 16 | b[3] << 24


def parse(raw, receiver):
    """("frame", dict) or ("reject", reason); checks in the order of section 5."""
    if len(raw) < 6:
        return ("reject", "too_short")
    if crc16(raw[:-2]) != raw[-2] | raw[-1] << 8:
        return ("reject", "crc_mismatch")
    if raw[0] != 0x01:
        return ("reject", "unknown_version")
    t = raw[1]
    if t not in ACCEPTED_TYPES[receiver]:
        return ("reject", "unknown_type")
    if len(raw) - 6 != PAYLOAD_SIZE[t]:
        return ("reject", "bad_length")
    p = raw[4:-2]
    f = {"type": t, "seq": raw[2] | raw[3] << 8}
    bad = False
    if t == 0x01:
        f.update(uptime=u32(p), inputs=p[4], flags=p[5], led=p[6])
        bad = bool(p[4] & 0xF8 or p[5] & 0xFC or p[6] > 3 or p[7])
    elif t == 0x02:
        f.update(uptime=u32(p), code=p[4], inputs=p[5], flags=p[6])
        bad = bool(not 1 <= p[4] <= 7 or p[5] & 0xF8 or p[6] & 0xFC or p[7])
    elif t == 0x03:
        f.update(fw=(p[0], p[1], p[2]), hw_rev=p[3], serial=u32(p[4:]))
    elif t == 0x10:
        f.update(host_state=p[0])
        bad = bool(p[0] > 3 or p[1])
    if bad:
        return ("reject", "invalid_field")
    return ("frame", f)


class Receiver:
    """Section 3.3: at most 32 bytes between delimiters, one overflow per run."""

    def __init__(self, role):
        self.role = role
        self.buf = bytearray()
        self.overflow = False

    def push(self, data):
        results = []
        for b in data:
            if b != 0:
                if not self.overflow:
                    if len(self.buf) >= 32:
                        self.overflow = True
                    else:
                        self.buf.append(b)
                continue
            enc, overflow = bytes(self.buf), self.overflow
            self.buf, self.overflow = bytearray(), False
            if overflow:
                results.append(("reject", "overflow", enc))
            elif enc:
                raw = cobs_decode(enc)
                if isinstance(raw, str):
                    results.append(("reject", "cobs_error", enc))
                else:
                    results.append(parse(raw, self.role) + (enc,))
        return results


def wire(frame_type, seq, payload):
    raw = bytes([0x01, frame_type, seq & 0xFF, seq >> 8 & 0xFF]) + bytes(payload)
    crc = crc16(raw)
    return cobs_encode(raw + bytes([crc & 0xFF, crc >> 8])) + b"\x00"


def led_rule(inputs, host_timeout, host_state):
    """Section 8.4, evaluated in order."""
    if inputs & 0x02 or host_timeout or host_state == 3:
        return 3
    if host_state == 0:
        return 0
    if inputs & 0x01 and host_state == 1:
        return 2
    return 1


# --------------------------------------------------------------------------
# The primitives against the shared vectors
# --------------------------------------------------------------------------
def check_primitives(vdir):
    crc = json.load(open(os.path.join(vdir, "crc16-ccitt-false.json")))
    for v in crc["vectors"]:
        check(crc16(bytes.fromhex(v["input_hex"])) == v["crc"], "crc vector " + v["name"])
    check(crc16(b"123456789") == 0x29B1, "CRC check value")
    cobs = json.load(open(os.path.join(vdir, "cobs.json")))
    for v in cobs["vectors"]:
        dec = bytes.fromhex(v["decoded_hex"])
        check(cobs_decode(bytes.fromhex(v["encoded_hex"])) == dec, "cobs decode " + v["name"])
        check(cobs_encode(dec) == bytes.fromhex(v["encoded_hex"]), "cobs encode " + v["name"])
    for v in cobs["decode_also_accepts"]:
        check(cobs_decode(bytes.fromhex(v["encoded_hex"])) == bytes.fromhex(v["decoded_hex"]),
              "cobs also accepts " + v["name"])
    for v in cobs["decode_errors"]:
        check(cobs_decode(bytes.fromhex(v["encoded_hex"])) == v["error"],
              "cobs error " + v["name"])
    frames = json.load(open(os.path.join(vdir, "pedal-frames.json")))
    by_wire = {}
    for v in frames["valid"]:
        role = "host" if v["direction"] == "node_to_host" else "node"
        got = Receiver(role).push(bytes.fromhex(v["wire_hex"]))
        check(len(got) == 1 and got[0][0] == "frame", "valid frame " + v["name"])
        raw = bytes.fromhex(v["raw_hex"])
        check(wire(raw[1], v["seq"], bytes.fromhex(v["payload_hex"])) ==
              bytes.fromhex(v["wire_hex"]), "frame encoding " + v["name"])
        by_wire[bytes.fromhex(v["wire_hex"])[:-1]] = v["name"]
    for v in frames["invalid"]:
        got = Receiver(v["receiver"]).push(bytes.fromhex(v["wire_hex"]))
        check(len(got) == 1 and got[0][:2] == ("reject", v["expected_reject"]),
              "invalid frame " + v["name"])
        check(COUNTER[v["expected_reject"]] == v["counter"], "counter of " + v["name"])
    for s in frames["streams"]:
        got = []
        for r in Receiver(s["receiver"]).push(bytes.fromhex(s["bytes_hex"])):
            got.append(("frame", by_wire.get(r[2], "?")) if r[0] == "frame" else r[:2])
        exp = [("frame", e["name"]) if e["result"] == "frame" else ("reject", e["reason"])
               for e in s["expected"]]
        check(got == exp, "stream %s: %s, expected %s" % (s["name"], got, exp))
    return frames


# --------------------------------------------------------------------------
# The simulator
# --------------------------------------------------------------------------
class Sim:
    def __init__(self, exe, *args):
        self.proc = subprocess.Popen([exe, "0", *args], stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.out = b""
        line = self._line()
        if not line.startswith("LISTENING 127.0.0.1 "):
            raise RuntimeError("simulator did not start: %r" % line)
        self.port = int(line.split()[2])
        self.sock = None
        self.rx = Receiver("host")
        self.frames = []
        self.rejects = []
        self.bytes = bytearray()

    def _line(self):
        deadline = time.monotonic() + WAIT_S
        while b"\n" not in self.out:
            left = deadline - time.monotonic()
            if left <= 0:
                raise RuntimeError("no answer from the simulator on stdout")
            ready, _, _ = select.select([self.proc.stdout], [], [], left)
            if ready:
                chunk = os.read(self.proc.stdout.fileno(), 4096)
                if not chunk:
                    raise RuntimeError("the simulator closed its stdout")
                self.out += chunk
        line, self.out = self.out.split(b"\n", 1)
        return line.decode()

    def connect(self):
        self.sock = socket.create_connection(("127.0.0.1", self.port), timeout=WAIT_S)
        self.sock.setblocking(False)

    def pump(self, seconds):
        """Reads frames for `seconds`; with 0, reads only what is already there."""
        end = time.monotonic() + seconds
        while True:
            left = end - time.monotonic()
            ready, _, _ = select.select([self.sock], [], [], max(left, 0))
            if not ready:
                if left <= 0:
                    return
                continue
            try:
                data = self.sock.recv(4096)
            except BlockingIOError:
                continue
            if not data:
                return
            self.bytes += data
            for r in self.rx.push(data):
                if r[0] == "frame":
                    self.frames.append(r[1])
                else:
                    self.rejects.append(r[1])

    def wait(self, predicate):
        """Pumps until predicate(frames) is true or WAIT_S passes."""
        end = time.monotonic() + WAIT_S
        while not predicate(self.frames):
            if time.monotonic() > end:
                return False
            self.pump(0.01)
        return True

    def command(self, text):
        self.proc.stdin.write((text + "\n").encode())
        self.proc.stdin.flush()
        lines = []
        while True:
            line = self._line()
            lines.append(line)
            if line.startswith("OK") or line.startswith("ERR"):
                return lines

    def stats(self):
        line = [x for x in self.command("stats") if x.startswith("STATS ")][0]
        return {k: int(v) for k, v in (kv.split("=") for kv in line.split()[1:])}

    def wait_stats(self, before, handled):
        """Waits until the node has handled `handled` more frames (accepted or rejected)."""
        end = time.monotonic() + WAIT_S
        while True:
            self.pump(0.005)
            st = self.stats()
            done = st["rx_frames"] - before["rx_frames"] + \
                sum(st[k] - before[k] for k in COUNTERS)
            if done >= handled or time.monotonic() > end:
                return st

    def close(self):
        try:
            if self.proc.poll() is None:
                self.command("quit")
                self.proc.wait(timeout=WAIT_S)
        finally:
            if self.proc.poll() is None:
                self.proc.kill()
                self.proc.wait()
            if self.sock is not None:
                self.sock.close()


def statuses(frames):
    return [f for f in frames if f["type"] == 0x01]


def events(frames):
    return [f for f in frames if f["type"] == 0x02]


def run_main_session(exe, frames_json):
    valid = {v["name"]: v for v in frames_json["valid"]}
    sim = Sim(exe, "--hw-rev", "1", "--serial", "1", "--uptime-offset-ms", "1")
    try:
        sim.connect()
        # Start-up (section 8.2): bytes compared with the vectors. With the
        # counter starting at 1 the boot EVENT is exactly vector event_boot.
        check(sim.wait(lambda fr: any(e.get("code") == 4 for e in events(fr))),
              "stop_released after start-up")
        sim.pump(0.05)
        expected = b"\x00" + bytes.fromhex(valid["hello_fw_0_1_0"]["wire_hex"]) + \
            bytes.fromhex(valid["event_boot"]["wire_hex"])
        head = bytes(sim.bytes[:len(expected)])
        check(head == expected, "start-up bytes: %s, expected %s" % (head.hex(), expected.hex()))
        st = statuses(sim.frames)
        check(st and st[0]["uptime"] == 21, "first STATUS 20 ms after start-up")
        check(all(b["uptime"] - a["uptime"] == 20 for a, b in zip(st, st[1:])),
              "STATUS every 20 ms: %s" % [f["uptime"] for f in st])
        rel = [e for e in events(sim.frames) if e["code"] == 4]
        check(len(rel) == 1 and rel[0]["uptime"] == 51 and rel[0]["inputs"] == 0,
              "stop_released 50 ms after start-up: %s" % rel)
        for f in st:
            check(f["inputs"] == (0x02 if f["uptime"] < 51 else 0) and f["flags"] == 0x02 and
                  f["led"] == 3, "STATUS without a host: %s" % f)

        # LED rule (section 8.4) for each host_state, clutch released and pressed.
        seq = 0
        for clutch in (0, 1):
            sim.command("clutch %d" % clutch)
            check(sim.wait(lambda fr, c=clutch: statuses(fr)[-1]["inputs"] == c),
                  "clutch %d reported" % clutch)
            for host_state in (0, 1, 2, 3):
                sim.pump(0)
                mark = len(sim.frames)
                sim.sock.sendall(wire(0x10, seq, [host_state, 0]))
                seq += 1
                # The third STATUS sent after the heartbeat is at least 40 ms
                # later on the node clock: the heartbeat was handled before it.
                check(sim.wait(lambda fr, m=mark: len(statuses(fr[m:])) >= 3),
                      "STATUS after a heartbeat")
                last = statuses(sim.frames)[-1]
                check(last["flags"] == 0 and last["inputs"] == clutch and
                      last["led"] == led_rule(clutch, False, host_state),
                      "LED with host_state %d and clutch %d: %s" % (host_state, clutch, last))
        sim.command("clutch 0")
        check(sim.wait(lambda fr: statuses(fr)[-1]["inputs"] == 0), "clutch released")

        # host_timeout (section 4.7): 500 ms or more without a valid heartbeat.
        sim.pump(0)
        mark = len(sim.frames)
        sim.sock.sendall(wire(0x10, seq, [1, 0]))
        seq += 1
        check(sim.wait(lambda fr, m=mark: any(f["flags"] & 2 for f in statuses(fr[m:]))),
              "host_timeout comes back")
        after = statuses(sim.frames[mark:])
        clear = [f for f in after if not f["flags"] & 2]
        late = [f for f in after if f["flags"] & 2]
        if clear and late:
            gap = (late[0]["uptime"] - clear[0]["uptime"]) % 2**32
            # The first STATUS without the flag left the node at most 20 ms
            # after the heartbeat was handled (a few ms before, if it was
            # already on its way): the flag must appear 500 ms after the
            # heartbeat, in the STATUS that follows.
            check(480 <= gap <= 540, "host_timeout %d ms after the heartbeat" % gap)
            check(late[0]["led"] == 3, "LED under host_timeout")

        # One HELLO per HELLO_REQ (section 8.3), identity of the options.
        for n in (1, 3, 8):
            mark = len(sim.frames)
            sim.sock.sendall(b"".join(wire(0x11, seq + i, []) for i in range(n)))
            seq += n
            sim.wait(lambda fr, m=mark, k=n: sum(f["type"] == 3 for f in fr[m:]) >= k)
            sim.pump(0.1)
            hello = [f for f in sim.frames[mark:] if f["type"] == 3]
            check(len(hello) == n and all(h["fw"] == (0, 1, 0) and h["hw_rev"] == 1 and
                                          h["serial"] == 1 for h in hello),
                  "%d HELLO for %d HELLO_REQ" % (len(hello), n))

        # Rejects by cause (section 5) as seen by the node: every invalid frame
        # of the vectors and every stream, compared with this receiver in the
        # node role.
        cases = [(v["name"], bytes.fromhex(v["wire_hex"])) for v in frames_json["invalid"]]
        cases += [(s["name"], b"\x00" + bytes.fromhex(s["bytes_hex"]) + b"\x00")
                  for s in frames_json["streams"]]
        for name, data in cases:
            expect = Receiver("node").push(data)
            want = {k: 0 for k in COUNTERS}
            accepted = 0
            for r in expect:
                if r[0] == "frame":
                    accepted += 1
                else:
                    want[COUNTER[r[1]]] += 1
            before = sim.stats()
            sim.sock.sendall(data)
            after = sim.wait_stats(before, len(expect))
            got = {k: after[k] - before[k] for k in COUNTERS}
            check(got == want and after["rx_frames"] - before["rx_frames"] == accepted,
                  "node receiver, %s: rejects %s accepted %d, expected %s and %d" %
                  (name, got, after["rx_frames"] - before["rx_frames"], want, accepted))

        # Noise, then a delimiter and a heartbeat: resynchronized.
        rng = random.Random(20261212)
        sim.sock.sendall(bytes(rng.randrange(256) for _ in range(3000)))
        sim.pump(0.1)
        before = sim.stats()
        sim.sock.sendall(b"\x00" + wire(0x10, seq, [1, 0]))
        seq += 1
        after = sim.wait_stats(before, 1)
        check(after["rx_frames"] - before["rx_frames"] == 1, "heartbeat accepted after noise")

        # EVENT per change (section 8.3), inputs after each event.
        mark = len(sim.frames)
        for cmd, code in (("stop 1", 3), ("clutch 1", 1), ("aux 1", 5), ("stop 0", 4),
                          ("aux 0", 6), ("clutch 0", 2)):
            sim.command(cmd)
            check(sim.wait(lambda fr, m=mark, c=code: any(e["code"] == c
                                                          for e in events(fr[m:]))),
                  "EVENT %d after '%s'" % (code, cmd))
        got = [(e["code"], e["inputs"]) for e in events(sim.frames[mark:])]
        check(got == [(3, 2), (1, 3), (5, 7), (4, 5), (6, 1), (2, 0)], "EVENT sequence %s" % got)

        # Whole session: no reject on the host side, seq +1 on every frame,
        # reserved bits 0 (also checked by parse()).
        check(sim.rejects == [], "rejects seen by the host: %s" % sim.rejects)
        seqs = [f["seq"] for f in sim.frames]
        check(seqs[:1] == [0] and all((b - a) % 65536 == 1 for a, b in zip(seqs, seqs[1:])),
              "seq starts at 0 and grows by one")
    finally:
        sim.close()


def run_wrap_session(exe):
    """uptime_ms across 2^32 (section 7)."""
    start = 2**32 - 70
    sim = Sim(exe, "--uptime-offset-ms", str(start))
    try:
        sim.connect()
        check(sim.wait(lambda fr: len(statuses(fr)) >= 6), "STATUS across the wrap")
        up = [f["uptime"] for f in statuses(sim.frames)]
        check(any(u < 1000 for u in up) and any(u > 2**32 - 100 for u in up),
              "the counter wrapped: %s" % up[:6])
        check(all((b - a) % 2**32 == 20 for a, b in zip(up, up[1:])),
              "STATUS every 20 ms across the wrap: %s" % up[:6])
        rel = [e for e in events(sim.frames) if e["code"] == 4]
        check(len(rel) == 1 and rel[0]["uptime"] == (start + 50) % 2**32,
              "stop_released across the wrap: %s" % rel)
    finally:
        sim.close()


def run_byte_order_session(exe):
    """Multi-byte fields in little endian (section 3.1) with four distinct bytes."""
    serial, offset = 0x12345678, 0x01020304
    sim = Sim(exe, "--hw-rev", "7", "--serial", str(serial), "--uptime-offset-ms", str(offset))
    try:
        sim.connect()
        check(sim.wait(lambda fr: len(statuses(fr)) >= 2), "STATUS with a large uptime")
        hello = [f for f in sim.frames if f["type"] == 3]
        check(len(hello) == 1 and hello[0]["serial"] == serial and hello[0]["hw_rev"] == 7,
              "HELLO serial and hw_rev: %s" % hello)
        boot = [e for e in events(sim.frames) if e["code"] == 7]
        check(len(boot) == 1 and boot[0]["uptime"] == offset, "boot EVENT uptime: %s" % boot)
        up = [f["uptime"] for f in statuses(sim.frames)]
        check(up[:2] == [offset + 20, offset + 40], "STATUS uptime: %s" % up[:2])
    finally:
        sim.close()


def main():
    if len(sys.argv) != 3:
        print(__doc__)
        return 2
    exe, vdir = sys.argv[1], sys.argv[2]
    for name in ("crc16-ccitt-false.json", "cobs.json", "pedal-frames.json"):
        if not os.path.isfile(os.path.join(vdir, name)):
            print("PN_SKIPPED: missing vector file %s" % os.path.join(vdir, name))
            return 0
    frames_json = check_primitives(vdir)
    print("receiver of this script against the vectors: %d checks, %d failures" %
          (CHECKS[0], len(FAILS)), flush=True)
    if not FAILS:
        run_main_session(exe, frames_json)
        run_wrap_session(exe)
        run_byte_order_session(exe)
    print("%d checks, %d failures" % (CHECKS[0], len(FAILS)))
    print("RESULT: %s" % ("FAILED" if FAILS else "PASSED"))
    return 1 if FAILS else 0


if __name__ == "__main__":
    sys.exit(main())
