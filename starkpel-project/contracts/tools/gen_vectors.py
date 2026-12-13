#!/usr/bin/env python3
"""Generate the STARKPEL contract test vectors (contracts/vectors/).

Everything is deterministic except vectors/signed-envelope.json: its Ed25519 key pair is
created in memory on every (re)generation and only the PUBLIC key is written. That file is
therefore only written when it is missing or when --renew-signature is given.
vectors/ed25519-small-order-keys.json is deterministic: it lists public keys that must be
rejected and involves no private key.

Usage:
    gen_vectors.py                    write the deterministic vectors (and the signature
                                      vector if it does not exist yet)
    gen_vectors.py --renew-signature  also replace the signature vector with a new key pair
    gen_vectors.py --check            regenerate in memory and compare with the files on
                                      disk; exit code 1 on any difference (writes nothing)

The implementations here are deliberately independent from the ones in validate.py.
Standard library only, plus 'cryptography' for the signature vector.
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import math
import pathlib
import struct
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
VECTORS = ROOT / "vectors"
GENERATED_BY = "contracts/tools/gen_vectors.py"

# --------------------------------------------------------------------------------------
# Deterministic pseudo-random bytes: SplitMix64, 8 little-endian bytes per output word.
# --------------------------------------------------------------------------------------
MASK64 = (1 << 64) - 1


def splitmix64_bytes(seed: int, n: int) -> bytes:
    state = seed & MASK64
    out = bytearray()
    while len(out) < n:
        state = (state + 0x9E3779B97F4A7C15) & MASK64
        z = state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK64
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK64
        z ^= z >> 31
        out += z.to_bytes(8, "little")
    return bytes(out[:n])


PRNG_NOTE = ("SplitMix64: state starts at 'seed'; for every output word: state = (state + "
             "0x9E3779B97F4A7C15) mod 2^64; z = state; z = ((z xor (z >> 30)) * 0xBF58476D1CE4E5B9) mod 2^64; "
             "z = ((z xor (z >> 27)) * 0x94D049BB133111EB) mod 2^64; z = z xor (z >> 31). Each word is "
             "appended as 8 little-endian bytes and the stream is truncated to the requested length.")

# --------------------------------------------------------------------------------------
# CRC-16/CCITT-FALSE, table driven (validate.py uses a bitwise version and binascii).
# --------------------------------------------------------------------------------------


def _crc_table() -> list[int]:
    table = []
    for byte in range(256):
        reg = byte << 8
        for _ in range(8):
            reg = ((reg << 1) ^ 0x1021) & 0xFFFF if reg & 0x8000 else (reg << 1) & 0xFFFF
        table.append(reg)
    return table


_CRC_TABLE = _crc_table()


def crc16_ccitt_false(data: bytes) -> int:
    reg = 0xFFFF
    for b in data:
        reg = ((reg << 8) & 0xFFFF) ^ _CRC_TABLE[(reg >> 8) ^ b]
    return reg


# --------------------------------------------------------------------------------------
# COBS, canonical encoder working block by block (validate.py walks byte by byte).
# --------------------------------------------------------------------------------------


def cobs_encode(data: bytes) -> bytes:
    out = bytearray()
    segments = data.split(b"\x00")  # n zeros -> n + 1 segments (possibly empty)
    for index, segment in enumerate(segments):
        last_segment = index == len(segments) - 1
        offset = 0
        while len(segment) - offset >= 254:
            out.append(0xFF)
            out += segment[offset:offset + 254]
            offset += 254
            if last_segment and offset == len(segment):
                return bytes(out)  # data ended exactly on a full block: no trailing 0x01
        out.append(len(segment) - offset + 1)
        out += segment[offset:]
    return bytes(out)


def cobs_decode(encoded: bytes) -> bytes:
    if not encoded:
        raise ValueError("empty")
    out = bytearray()
    i = 0
    while i < len(encoded):
        code = encoded[i]
        if code == 0:
            raise ValueError("zero_in_data")
        block = encoded[i + 1:i + code]
        # The decoder reports the FIRST error in byte order: a zero byte is reported as zero_in_data even when the
        # block that contains it also announces more bytes than remain (specs/pedal-protocol.md, section 3.2).
        if 0 in block:
            raise ValueError("zero_in_data")
        if len(block) != code - 1:
            raise ValueError("truncated_block")
        out += block
        i += code
        if code != 0xFF and i < len(encoded):
            out.append(0)
    return bytes(out)


# --------------------------------------------------------------------------------------
# Helpers
# --------------------------------------------------------------------------------------


def dump(obj) -> str:
    return json.dumps(obj, indent=2, ensure_ascii=False) + "\n"


def header(description: str) -> dict:
    return {"description": description, "generated_by": GENERATED_BY,
            "notice": "Test vector generated by code. Do not edit by hand; regenerate instead."}


def b64url(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


# --------------------------------------------------------------------------------------
# 1. crc16-ccitt-false.json
# --------------------------------------------------------------------------------------


def gen_crc() -> dict:
    cases = [
        ("check_string_123456789", b"123456789"),
        ("empty", b""),
        ("one_zero_byte", b"\x00"),
        ("two_zero_bytes", b"\x00\x00"),
        ("zeros_12", b"\x00" * 12),
        ("zeros_32", b"\x00" * 32),
        ("one_ff_byte", b"\xff"),
        ("ff_2", b"\xff" * 2),
        ("ff_12", b"\xff" * 12),
        ("ff_32", b"\xff" * 32),
        ("ascii_A", b"A"),
        ("counting_00_to_ff", bytes(range(256))),
    ]
    for seed, length in [(1, 1), (2, 2), (3, 7), (4, 12), (5, 31), (6, 64), (7, 257)]:
        cases.append((f"random_seed{seed}_len{length}", splitmix64_bytes(seed, length)))
    vectors = []
    for name, data in cases:
        crc = crc16_ccitt_false(data)
        vectors.append({"name": name, "input_hex": data.hex(), "length": len(data), "crc": crc,
                        "crc_hex": f"{crc:04x}", "crc_le_bytes_hex": struct.pack("<H", crc).hex()})
    doc = header("CRC-16/CCITT-FALSE vectors. 'crc' is the register value; 'crc_le_bytes_hex' is how the "
                 "peripheral serial protocol stores it on the wire (low byte first).")
    doc["algorithm"] = {"name": "CRC-16/CCITT-FALSE", "width": 16, "poly": "0x1021", "init": "0xFFFF", "refin": False,
                        "refout": False, "xorout": "0x0000", "check_input_ascii": "123456789",
                        "check": f"0x{crc16_ccitt_false(b'123456789'):04X}"}
    doc["prng"] = PRNG_NOTE
    doc["vectors"] = vectors
    return doc


# --------------------------------------------------------------------------------------
# 2. cobs.json
# --------------------------------------------------------------------------------------


def nonzero_run(n: int) -> bytes:
    return bytes((i % 255) + 1 for i in range(n))


def gen_cobs() -> dict:
    cases = [
        ("empty", b""),
        ("one_zero", b"\x00"),
        ("two_zeros", b"\x00\x00"),
        ("four_zeros", b"\x00" * 4),
        ("one_nonzero", b"\x11"),
        ("no_zeros_3", b"\x11\x22\x33"),
        ("zero_in_middle", b"\x11\x22\x00\x33"),
        ("leading_zero", b"\x00\x11\x22"),
        ("trailing_zero", b"\x11\x22\x00"),
        ("zero_run_after_data", b"\x11\x00\x00\x00"),
        ("nonzero_253", nonzero_run(253)),
        ("nonzero_254", nonzero_run(254)),
        ("nonzero_255", nonzero_run(255)),
        ("nonzero_300", nonzero_run(300)),
        ("nonzero_508", nonzero_run(508)),
        ("nonzero_253_then_zero", nonzero_run(253) + b"\x00"),
        ("nonzero_254_then_zero", nonzero_run(254) + b"\x00"),
        ("zero_then_nonzero_254", b"\x00" + nonzero_run(254)),
        ("nonzero_254_zero_nonzero_254", nonzero_run(254) + b"\x00" + nonzero_run(254)),
    ]
    for seed, length in [(11, 1), (12, 14), (13, 64), (14, 300), (15, 600)]:
        cases.append((f"random_seed{seed}_len{length}", splitmix64_bytes(seed, length)))
    for seed, length in [(21, 14), (22, 300), (23, 700)]:
        raw = splitmix64_bytes(seed, 2 * length)
        sparse = bytes(0 if raw[2 * i] % 4 == 0 else raw[2 * i + 1] for i in range(length))
        cases.append((f"random_many_zeros_seed{seed}_len{length}", sparse))
    vectors = []
    for name, data in cases:
        enc = cobs_encode(data)
        assert 0 not in enc and cobs_decode(enc) == data, name
        vectors.append({"name": name, "decoded_length": len(data), "decoded_hex": data.hex(),
                        "encoded_length": len(enc), "encoded_hex": enc.hex(), "framed_hex": enc.hex() + "00"})
    alt = []
    for name, data in [("nonzero_254", nonzero_run(254)), ("nonzero_508", nonzero_run(508))]:
        enc = cobs_encode(data) + b"\x01"
        assert cobs_decode(enc) == data
        alt.append({"name": name + "_with_trailing_01", "encoded_hex": enc.hex(), "decoded_hex": data.hex(),
                    "note": "Non-canonical but valid: some encoders emit a final 0x01 after a full 254-byte block. "
                            "Decoders must accept it; encoders of this project must not produce it."})
    errors = []
    for name, enc, reason in [
        ("empty_input", b"", "empty"),
        ("zero_byte_as_code", b"\x00", "zero_in_data"),
        ("zero_byte_inside_block", b"\x03\x11\x00", "zero_in_data"),
        ("block_longer_than_input", b"\x05\x11\x22", "truncated_block"),
        ("second_block_longer_than_input", b"\x02\x11\x04\x22", "truncated_block"),
        ("full_block_code_with_short_input", b"\xff" + nonzero_run(100), "truncated_block"),
        ("zero_inside_truncated_block", b"\x05\x11\x00", "zero_in_data"),
        ("zero_inside_truncated_full_block", b"\xff\x11\x22\x00\x33", "zero_in_data"),
    ]:
        try:
            cobs_decode(enc)
        except ValueError as exc:
            assert str(exc) == reason, (name, exc)
        else:
            raise AssertionError(name)
        errors.append({"name": name, "encoded_hex": enc.hex(), "error": reason})
    doc = header("COBS (Consistent Overhead Byte Stuffing) vectors. 'encoded_hex' is the canonical encoding without "
                 "the frame delimiter; 'framed_hex' adds the 0x00 delimiter used on the wire.")
    doc["prng"] = PRNG_NOTE
    doc["nonzero_run_rule"] = "nonzero_N is the byte sequence b[i] = (i mod 255) + 1 for i in 0..N-1."
    doc["many_zeros_rule"] = ("random_many_zeros_seedS_lenN: take 2N SplitMix64 bytes r; byte i is 0 when "
                              "r[2i] mod 4 == 0, otherwise r[2i+1].")
    doc["vectors"] = vectors
    doc["decode_also_accepts"] = alt
    doc["decode_errors"] = errors
    return doc


# --------------------------------------------------------------------------------------
# 3. pedal-frames.json
# --------------------------------------------------------------------------------------
PROTO_VERSION = 0x01
FT_STATUS, FT_EVENT, FT_HELLO, FT_HOST_HEARTBEAT, FT_HELLO_REQ = 0x01, 0x02, 0x03, 0x10, 0x11
FT_NAME = {FT_STATUS: "STATUS", FT_EVENT: "EVENT", FT_HELLO: "HELLO", FT_HOST_HEARTBEAT: "HOST_HEARTBEAT",
           FT_HELLO_REQ: "HELLO_REQ"}
PAYLOAD_LEN = {FT_STATUS: 8, FT_EVENT: 8, FT_HELLO: 8, FT_HOST_HEARTBEAT: 2, FT_HELLO_REQ: 0}
ACCEPTED_BY = {"host": (FT_STATUS, FT_EVENT, FT_HELLO), "node": (FT_HOST_HEARTBEAT, FT_HELLO_REQ)}
MAX_ENCODED_FRAME = 32  # receive buffer limit, bytes between two delimiters
EVENT_NAME = {1: "clutch_down", 2: "clutch_up", 3: "stop_asserted", 4: "stop_released", 5: "aux_down", 6: "aux_up",
              7: "boot"}
LED_NAME = {0: "off", 1: "idle", 2: "engaged", 3: "stopped_or_fault"}
HOST_STATE_NAME = {0: "idle", 1: "session_active", 2: "paused", 3: "fault"}
REJECT_COUNTER = {"cobs_error": "cobs_errors", "overflow": "length_errors", "too_short": "length_errors",
                  "crc_mismatch": "crc_errors", "unknown_version": "version_errors", "unknown_type": "type_errors",
                  "bad_length": "length_errors", "invalid_field": "field_errors"}


def raw_frame(frame_type: int, seq: int, payload: bytes, version: int = PROTO_VERSION) -> bytes:
    body = struct.pack("<BBH", version, frame_type, seq) + payload
    return body + struct.pack("<H", crc16_ccitt_false(body))


def wire(raw: bytes) -> bytes:
    return cobs_encode(raw) + b"\x00"


def pl_status(uptime_ms, inputs, flags, led_state, reserved=0):
    return struct.pack("<IBBBB", uptime_ms, inputs, flags, led_state, reserved)


def pl_event(uptime_ms, event_code, inputs, flags, reserved=0):
    return struct.pack("<IBBBB", uptime_ms, event_code, inputs, flags, reserved)


def pl_hello(fw_major, fw_minor, fw_patch, hw_rev, device_serial):
    return struct.pack("<BBBBI", fw_major, fw_minor, fw_patch, hw_rev, device_serial)


def pl_host_heartbeat(host_state, reserved=0):
    return struct.pack("<BB", host_state, reserved)


def inputs_fields(inputs: int) -> dict:
    return {"clutch_pressed": bool(inputs & 1), "stop_asserted": bool(inputs & 2), "aux_pressed": bool(inputs & 4)}


def flags_fields(flags: int) -> dict:
    return {"watchdog_reset": bool(flags & 1), "host_timeout": bool(flags & 2)}


def classify(encoded: bytes, receiver: str):
    """Reference receiver for ONE frame (bytes between delimiters). Returns ('frame', raw) or ('reject', reason)."""
    if len(encoded) > MAX_ENCODED_FRAME:
        return "reject", "overflow"
    try:
        raw = cobs_decode(encoded)
    except ValueError:
        return "reject", "cobs_error"
    if len(raw) < 6:
        return "reject", "too_short"
    if crc16_ccitt_false(raw[:-2]) != struct.unpack("<H", raw[-2:])[0]:
        return "reject", "crc_mismatch"
    version, frame_type = raw[0], raw[1]
    payload = raw[4:-2]
    if version != PROTO_VERSION:
        return "reject", "unknown_version"
    if frame_type not in ACCEPTED_BY[receiver]:
        return "reject", "unknown_type"
    if len(payload) != PAYLOAD_LEN[frame_type]:
        return "reject", "bad_length"
    if frame_type == FT_STATUS:
        _, inputs, flags, led, reserved = struct.unpack("<IBBBB", payload)
        if inputs & 0xF8 or flags & 0xFC or led > 3 or reserved != 0:
            return "reject", "invalid_field"
    elif frame_type == FT_EVENT:
        _, code, inputs, flags, reserved = struct.unpack("<IBBBB", payload)
        if not 1 <= code <= 7 or inputs & 0xF8 or flags & 0xFC or reserved != 0:
            return "reject", "invalid_field"
    elif frame_type == FT_HOST_HEARTBEAT:
        state, reserved = struct.unpack("<BB", payload)
        if state > 3 or reserved != 0:
            return "reject", "invalid_field"
    return "frame", raw


def gen_pedal() -> dict:
    valid = []

    def add(name, frame_type, seq, payload, fields, note=None):
        raw = raw_frame(frame_type, seq, payload)
        direction = "node_to_host" if frame_type in ACCEPTED_BY["host"] else "host_to_node"
        receiver = "host" if direction == "node_to_host" else "node"
        assert classify(cobs_encode(raw), receiver) == ("frame", raw), name
        entry = {"name": name, "direction": direction, "frame_type": frame_type, "frame_type_name": FT_NAME[frame_type],
                 "seq": seq, "fields": fields, "payload_hex": payload.hex(), "crc": crc16_ccitt_false(raw[:-2]),
                 "raw_hex": raw.hex(), "raw_length": len(raw), "wire_hex": wire(raw).hex()}
        if note:
            entry["note"] = note
        valid.append(entry)
        return raw

    def status(name, seq, uptime_ms, inputs, flags, led, note=None):
        f = {"uptime_ms": uptime_ms, "inputs": inputs, **inputs_fields(inputs), "flags": flags, **flags_fields(flags),
             "led_state": led, "led_state_name": LED_NAME[led], "reserved": 0}
        return add(name, FT_STATUS, seq, pl_status(uptime_ms, inputs, flags, led), f, note)

    def event(name, seq, uptime_ms, code, inputs, flags, note=None):
        f = {"uptime_ms": uptime_ms, "event_code": code, "event_name": EVENT_NAME[code], "inputs": inputs,
             **inputs_fields(inputs), "flags": flags, **flags_fields(flags), "reserved": 0}
        return add(name, FT_EVENT, seq, pl_event(uptime_ms, code, inputs, flags), f, note)

    def hello(name, seq, major, minor, patch, hw_rev, serial, note=None):
        f = {"fw_major": major, "fw_minor": minor, "fw_patch": patch, "hw_rev": hw_rev, "device_serial": serial}
        return add(name, FT_HELLO, seq, pl_hello(major, minor, patch, hw_rev, serial), f, note)

    def heartbeat(name, seq, state, note=None):
        f = {"host_state": state, "host_state_name": HOST_STATE_NAME[state], "reserved": 0}
        return add(name, FT_HOST_HEARTBEAT, seq, pl_host_heartbeat(state), f, note)

    status_idle = status("status_idle_session", 2, 40, 0x00, 0x00, 1)
    status("status_no_session_led_off", 3, 60, 0x00, 0x00, 0)
    status_clutch = status("status_clutch_pressed_engaged", 100, 2000, 0x01, 0x00, 2)
    status("status_stop_asserted", 101, 2020, 0x02, 0x00, 3)
    status("status_clutch_and_aux", 102, 2040, 0x05, 0x00, 2)
    status("status_all_inputs", 103, 2060, 0x07, 0x00, 3)
    status("status_watchdog_reset_flag", 4, 80, 0x00, 0x01, 1)
    status("status_host_timeout_flag", 5, 100, 0x00, 0x02, 3)
    status("status_both_flags_stop", 6, 120, 0x02, 0x03, 3)
    status("status_seq_zero_uptime_zero", 0, 0, 0x02, 0x02, 3, "First possible STATUS values: seq 0, uptime 0.")
    status("status_seq_max", 0xFFFF, 1310700, 0x00, 0x00, 1, "seq at its maximum; the next frame of this sender has seq 0.")
    status("status_seq_wrapped_to_zero", 0x0000, 1310720, 0x00, 0x00, 1, "The frame that follows status_seq_max: no frame was lost.")
    status("status_uptime_max", 0x1234, 0xFFFFFFFF, 0x00, 0x00, 1, "uptime_ms at its maximum (about 49.7 days).")
    status("status_uptime_wrapped", 0x1235, 0x00000013, 0x00, 0x00, 1,
           "20 ms after status_uptime_max: uptime_ms wrapped; elapsed = (0x13 - 0xFFFFFFFF) mod 2^32 = 20.")
    # Frames whose CRC contains a zero byte (exercise COBS on the trailer). Found by deterministic search.
    for label, test in [("crc_low_byte_zero", lambda c: c & 0xFF == 0 and c >> 8 != 0),
                        ("crc_high_byte_zero", lambda c: c >> 8 == 0 and c & 0xFF != 0)]:
        for seq in range(0x10000):
            body = struct.pack("<BBH", PROTO_VERSION, FT_STATUS, seq) + pl_status(5000, 0x01, 0x00, 2)
            if test(crc16_ccitt_false(body)):
                status(f"status_{label}", seq, 5000, 0x01, 0x00, 2, "Chosen by search over seq so that one CRC byte is 0x00.")
                break
        else:
            raise AssertionError(label)

    event("event_boot", 1, 1, 7, 0x02, 0x02,
          "Sent right after HELLO at start-up: stop reads as asserted until 50 ms closed, host_timeout set until the first heartbeat.")
    event("event_boot_after_watchdog_reset", 1, 1, 7, 0x02, 0x03)
    event("event_stop_released", 5, 51, 4, 0x00, 0x02)
    event_clutch_down = event("event_clutch_down", 99, 1995, 1, 0x01, 0x00)
    event("event_clutch_up", 150, 3000, 2, 0x00, 0x00)
    event("event_stop_asserted_while_clutch", 160, 3200, 3, 0x03, 0x00)
    event("event_aux_down", 170, 3400, 5, 0x04, 0x00)
    event("event_aux_up", 171, 3420, 6, 0x00, 0x00)
    event("event_seq_max_uptime_max", 0xFFFF, 0xFFFFFFFF, 1, 0x01, 0x00)

    hello_first = hello("hello_fw_0_1_0", 0, 0, 1, 0, 1, 1, "First frame after start-up (seq 0).")
    hello("hello_fw_1_2_3_serial_deadbeef", 700, 1, 2, 3, 2, 0xDEADBEEF)
    hello("hello_all_zero_fields", 701, 0, 0, 0, 0, 0)
    hello("hello_all_max_fields", 0xFFFF, 255, 255, 255, 255, 0xFFFFFFFF)

    hb_idle = heartbeat("host_heartbeat_idle", 0, 0)
    hb_active = heartbeat("host_heartbeat_session_active", 1, 1)
    heartbeat("host_heartbeat_paused", 2, 2)
    heartbeat("host_heartbeat_fault", 0xFFFF, 3)
    hello_req = add("hello_req", FT_HELLO_REQ, 3, b"", {})
    add("hello_req_seq_max", FT_HELLO_REQ, 0xFFFF, b"", {})

    invalid = []

    def bad(name, receiver, encoded, reason, why):
        got = classify(encoded, receiver)
        assert got == ("reject", reason), (name, got)
        entry = {"name": name, "receiver": receiver, "wire_hex": (encoded + b"\x00").hex(), "expected_reject": reason,
                 "counter": REJECT_COUNTER[reason], "why": why}
        try:
            entry["decoded_hex"] = cobs_decode(encoded).hex()
        except ValueError:
            entry["decoded_hex"] = None
        invalid.append(entry)

    def with_crc(body: bytes) -> bytes:
        return body + struct.pack("<H", crc16_ccitt_false(body))

    flipped = bytearray(status_clutch)
    flipped[-1] ^= 0x01
    bad("status_crc_high_byte_bit_flipped", "host", cobs_encode(bytes(flipped)), "crc_mismatch", "One bit of the stored CRC was flipped.")
    flipped = bytearray(status_clutch)
    flipped[8] ^= 0x02
    bad("status_payload_bit_flipped", "host", cobs_encode(bytes(flipped)), "crc_mismatch",
        "Bit 1 of 'inputs' was flipped in transit (clutch frame would read as clutch + stop); the CRC no longer matches.")
    body = status_clutch[:-2]
    bad("status_crc_stored_big_endian", "host", cobs_encode(body + struct.pack(">H", crc16_ccitt_false(body))), "crc_mismatch",
        "The CRC was appended high byte first. It must be little-endian.")
    bad("status_crc_computed_with_zero_init", "host", cobs_encode(body + struct.pack("<H", _crc_xmodem(body))), "crc_mismatch",
        "The CRC was computed with initial value 0x0000 (XMODEM) instead of 0xFFFF.")
    bad("status_version_2_with_bad_crc", "host", cobs_encode(b"\x02" + bytes(flipped[1:])), "crc_mismatch",
        "Unknown version and bad CRC: the CRC is checked first.")
    bad("status_version_2", "host", cobs_encode(with_crc(b"\x02" + status_idle[1:-2])), "unknown_version", "proto_version 0x02 with a valid CRC.")
    bad("status_version_0", "host", cobs_encode(with_crc(b"\x00" + status_idle[1:-2])), "unknown_version", "proto_version 0x00 with a valid CRC.")
    bad("version_2_and_unknown_type", "host", cobs_encode(with_crc(bytes([0x02, 0x7F]) + status_idle[2:-2])), "unknown_version",
        "Unknown version and unknown type: the version is checked before the type.")
    bad("frame_type_0x04", "host", cobs_encode(with_crc(bytes([0x01, 0x04]) + status_idle[2:-2])), "unknown_type", "frame_type 0x04 is not defined in v1.")
    bad("frame_type_0x04_with_odd_length", "host", cobs_encode(with_crc(bytes([0x01, 0x04, 0x09, 0x00, 0xAA]))), "unknown_type",
        "Unknown type and a payload size that matches no type: the type is checked before the size.")
    bad("host_heartbeat_received_by_host", "host", cobs_encode(hb_active), "unknown_type", "A host-to-node frame arriving at the host (for instance a loopback) is not accepted.")
    bad("status_received_by_node", "node", cobs_encode(status_idle), "unknown_type", "A node-to-host frame arriving at the node is not accepted.")
    bad("status_payload_7_bytes", "host", cobs_encode(with_crc(status_idle[:-3])), "bad_length", "STATUS with a 7-byte payload and a valid CRC.")
    bad("status_payload_9_bytes", "host", cobs_encode(with_crc(status_idle[:-2] + b"\x00")), "bad_length", "STATUS with a 9-byte payload and a valid CRC.")
    bad("hello_payload_4_bytes", "host", cobs_encode(with_crc(hello_first[:8])), "bad_length", "HELLO with a 4-byte payload and a valid CRC.")
    bad("hello_req_with_payload", "node", cobs_encode(with_crc(hello_req[:-2] + b"\x01")), "bad_length", "HELLO_REQ must have an empty payload.")
    bad("host_heartbeat_payload_8_bytes", "node", cobs_encode(with_crc(hb_idle[:-2] + b"\x00" * 6)), "bad_length", "HOST_HEARTBEAT with an 8-byte payload.")
    bad("five_bytes", "host", cobs_encode(bytes([0x01, 0x01, 0x00, 0x00, 0x55])), "too_short", "Only 5 bytes: shorter than header plus CRC.")
    bad("one_byte", "host", cobs_encode(b"\x01"), "too_short", "A single byte.")
    bad("status_truncated_in_transit", "host", wire(status_clutch)[:9], "cobs_error",
        "The frame lost its tail and the delimiter of the next frame ended it early; here the last COBS block is longer than the remaining bytes.")
    bad("cobs_block_longer_than_frame", "host", bytes([0x05, 0x11, 0x22]), "cobs_error", "The COBS code byte announces 4 data bytes but only 2 follow.")
    bad("garbage_33_bytes", "host", bytes([0x11] * 33), "overflow", "33 bytes without delimiter exceed the 32-byte receive limit.")
    bad("garbage_32_bytes", "host", bytes([0x20]) + bytes([0x11] * 31), "crc_mismatch", "32 bytes is within the receive limit; the content decodes but fails the CRC.")
    bad("status_reserved_byte_nonzero", "host", cobs_encode(raw_frame(FT_STATUS, 7, pl_status(140, 0, 0, 1, reserved=1))), "invalid_field", "'reserved' must be 0.")
    bad("status_inputs_reserved_bit3", "host", cobs_encode(raw_frame(FT_STATUS, 7, pl_status(140, 0x08, 0, 1))), "invalid_field", "Bits 3..7 of 'inputs' must be 0.")
    bad("status_flags_reserved_bit2", "host", cobs_encode(raw_frame(FT_STATUS, 7, pl_status(140, 0, 0x04, 1))), "invalid_field", "Bits 2..7 of 'flags' must be 0.")
    bad("status_led_state_4", "host", cobs_encode(raw_frame(FT_STATUS, 7, pl_status(140, 0, 0, 4))), "invalid_field", "led_state must be 0..3.")
    bad("event_code_0", "host", cobs_encode(raw_frame(FT_EVENT, 8, pl_event(160, 0, 0, 0))), "invalid_field", "event_code 0x00 is not defined.")
    bad("event_code_8", "host", cobs_encode(raw_frame(FT_EVENT, 8, pl_event(160, 8, 0, 0))), "invalid_field", "event_code 0x08 is not defined.")
    bad("event_reserved_byte_nonzero", "host", cobs_encode(raw_frame(FT_EVENT, 8, pl_event(160, 1, 1, 0, reserved=0x80))), "invalid_field", "'reserved' must be 0.")
    bad("host_heartbeat_state_4", "node", cobs_encode(raw_frame(FT_HOST_HEARTBEAT, 9, pl_host_heartbeat(4))), "invalid_field", "host_state must be 0..3.")
    bad("host_heartbeat_reserved_nonzero", "node", cobs_encode(raw_frame(FT_HOST_HEARTBEAT, 9, pl_host_heartbeat(1, reserved=1))), "invalid_field", "'reserved' must be 0.")

    # Byte streams as seen by a receiver, with the expected sequence of outcomes.
    by_raw = {bytes.fromhex(v["raw_hex"]): v["name"] for v in valid}

    def stream(name, receiver, data, note):
        outcomes = []
        for chunk in data.split(b"\x00")[:-1]:  # bytes after the last delimiter are an unfinished frame
            if not chunk:
                continue  # empty frame: ignored, not counted
            kind, value = classify(chunk, receiver)
            outcomes.append({"result": "frame", "name": by_raw[value]} if kind == "frame" else {"result": "reject", "reason": value})
        return {"name": name, "receiver": receiver, "bytes_hex": data.hex(), "expected": outcomes, "note": note}

    corrupted = bytearray(wire(status_clutch))
    corrupted[6] ^= 0xFF
    streams = [
        stream("clean_startup", "host", wire(hello_first) + wire(bytes.fromhex(valid_by_name(valid, "event_boot"))) + wire(status_idle),
               "HELLO, EVENT(boot) and STATUS back to back."),
        stream("leading_and_repeated_delimiters", "host", b"\x00\x00" + wire(status_idle) + b"\x00" + wire(status_clutch) + b"\x00\x00",
               "Empty frames between delimiters are ignored and not counted."),
        stream("resync_after_partial_frame", "host", wire(status_clutch)[5:] + wire(event_clutch_down) + wire(status_clutch),
               "The receiver starts in the middle of a frame: the partial frame is rejected, the following ones are accepted."),
        stream("corrupted_frame_between_good_ones", "host", wire(status_idle) + bytes(corrupted) + wire(status_clutch),
               "One byte of the middle frame was inverted in transit."),
        stream("overflow_then_recovery", "host", bytes([0x55] * 40) + b"\x00" + wire(status_idle),
               "40 bytes of noise without delimiter overflow the receive limit; the next frame is accepted."),
        stream("unfinished_tail", "host", wire(status_idle) + wire(status_clutch)[:-4],
               "The stream ends in the middle of a frame: nothing is reported for the unfinished tail."),
        stream("overflow_without_delimiter", "host", bytes([0x55] * 40),
               "Overflow pending: the 32-byte limit was exceeded but no delimiter has arrived yet, so nothing is reported. "
               "The single 'overflow' reject is counted when the next delimiter arrives (see overflow_then_recovery)."),
        stream("overflow_exactly_33_bytes_then_delimiter", "host", bytes([0x55] * 33) + b"\x00" + wire(status_idle),
               "33 bytes between delimiters: one 'overflow' reject, counted at the delimiter; the next frame is accepted."),
        stream("long_overflow_counts_once", "host", bytes([0x55] * 100) + b"\x00\x00" + wire(status_clutch),
               "100 bytes of noise are ONE overflow, however long the run is; the empty frame after it is ignored."),
        stream("host_to_node", "node", wire(hb_idle) + wire(hello_req) + wire(hb_active), "Frames as received by the node."),
    ]

    seq_tracking = []
    for name, seqs, note in [
        ("consecutive", [("STATUS", 10), ("STATUS", 11), ("EVENT", 12), ("STATUS", 13)], "No loss: one counter is shared by all frame types of a sender."),
        ("wrap_without_loss", [("STATUS", 65534), ("STATUS", 65535), ("STATUS", 0), ("STATUS", 1)], "seq wraps from 65535 to 0."),
        ("one_frame_lost", [("STATUS", 10), ("STATUS", 12)], "Frame 11 is missing."),
        ("loss_across_wrap", [("STATUS", 65535), ("STATUS", 1)], "Frame 0 is missing."),
        ("three_lost", [("STATUS", 7), ("STATUS", 11)], "Frames 8, 9 and 10 are missing."),
        ("repeated_seq", [("STATUS", 5), ("STATUS", 5)], "Same seq twice: anomaly, nothing lost. The frame is still processed."),
        ("backward_jump", [("STATUS", 100), ("STATUS", 50)], "A jump of 0x8000 or more forward is treated as a backward jump: anomaly."),
        ("node_restart_announced_by_hello", [("STATUS", 300), ("HELLO", 0), ("EVENT", 1), ("STATUS", 2)],
         "HELLO restarts the tracking: no loss and no anomaly are counted for it."),
        ("largest_forward_gap", [("STATUS", 0), ("STATUS", 32767)], "Delta 32767: 32766 frames lost."),
        ("smallest_backward_jump", [("STATUS", 0), ("STATUS", 32768)], "Delta 32768: anomaly."),
        ("anomaly_then_consecutive", [("STATUS", 100), ("STATUS", 50), ("STATUS", 51), ("STATUS", 52)],
         "After an anomaly the tracking continues from the seq of the frame that caused it: 51 and 52 are consecutive "
         "to 50, so exactly one anomaly and no loss (keeping 100 as reference would count three anomalies)."),
        ("repeated_then_next", [("STATUS", 5), ("STATUS", 5), ("STATUS", 6)], "One anomaly for the repetition; 6 follows 5 normally."),
        ("loss_after_anomaly", [("STATUS", 100), ("STATUS", 50), ("STATUS", 53)],
         "One anomaly (100 -> 50), then frames 51 and 52 are missing: the loss is measured from 50."),
    ]:
        lost, anomalies, last = 0, 0, None
        for ftype, seq in seqs:
            if ftype == "HELLO" or last is None:
                last = seq
                continue
            delta = (seq - last) & 0xFFFF
            if delta == 0 or delta >= 0x8000:
                anomalies += 1
            else:
                lost += delta - 1
            last = seq
        seq_tracking.append({"name": name, "frames": [{"frame_type_name": t, "seq": q} for t, q in seqs],
                             "expected_frames_lost": lost, "expected_seq_anomalies": anomalies, "note": note})

    uptime = [{"name": n, "previous_uptime_ms": a, "current_uptime_ms": b, "expected_elapsed_ms": (b - a) & 0xFFFFFFFF}
              for n, a, b in [("plain", 1000, 1020), ("across_wrap", 0xFFFFFFF0, 0x00000004), ("max_to_zero", 0xFFFFFFFF, 0),
                              ("no_change", 77, 77)]]

    doc = header("Peripheral node serial protocol v1 (specs/pedal-protocol.md): valid frames with their fields, raw bytes "
                 "and wire bytes (COBS + 0x00 delimiter); invalid frames with the expected reject reason; byte streams; "
                 "seq tracking and uptime wrap cases.")
    doc["protocol"] = {
        "proto_version": PROTO_VERSION, "byte_order": "little-endian", "crc": "CRC-16/CCITT-FALSE over raw bytes 0..len-3, stored little-endian",
        "framing": "COBS, each frame followed by one 0x00 delimiter", "max_encoded_frame": MAX_ENCODED_FRAME,
        "frame_types": {FT_NAME[t]: {"code": t, "payload_length": PAYLOAD_LEN[t], "raw_length": 6 + PAYLOAD_LEN[t]} for t in FT_NAME},
        "check_order": ["overflow", "cobs_error", "too_short", "crc_mismatch", "unknown_version", "unknown_type", "bad_length", "invalid_field"],
        "reject_counter": REJECT_COUNTER,
    }
    doc["valid"] = valid
    doc["invalid"] = invalid
    doc["streams"] = streams
    doc["seq_tracking"] = seq_tracking
    doc["uptime_elapsed"] = uptime
    return doc


def valid_by_name(valid: list, name: str) -> str:
    return next(v["raw_hex"] for v in valid if v["name"] == name)


def _crc_xmodem(data: bytes) -> int:
    reg = 0
    for b in data:
        reg = ((reg << 8) & 0xFFFF) ^ _CRC_TABLE[(reg >> 8) ^ b]
    return reg


# --------------------------------------------------------------------------------------
# 4. ws-binary-frames.json
# --------------------------------------------------------------------------------------
WS_MAGIC = b"SPK1"
MT_PARTICLE_POSITIONS, MT_SURFACE_TOPOLOGY = 1, 2


def ws_header(msg_type, tick, count, version, flags=0, magic=WS_MAGIC):
    return magic + struct.pack("<HHQII", msg_type, flags, tick, count, version)


def gen_ws_binary() -> dict:
    valid = []

    def positions(name, tick, version, pts, note=None):
        payload = b"".join(struct.pack("<fff", *p) for p in pts)
        frame = ws_header(MT_PARTICLE_POSITIONS, tick, len(pts), version) + payload
        entry = {"name": name, "msg_type": MT_PARTICLE_POSITIONS, "msg_type_name": "PARTICLE_POSITIONS", "flags": 0,
                 "tick": tick, "count": len(pts), "version": version, "positions": [list(p) for p in pts],
                 "header_hex": frame[:24].hex(), "payload_hex": payload.hex(), "frame_hex": frame.hex(), "frame_length": len(frame)}
        if note:
            entry["note"] = note
        valid.append(entry)
        return frame

    def topology(name, tick, version, indices, note=None):
        payload = struct.pack(f"<{len(indices)}I", *indices)
        frame = ws_header(MT_SURFACE_TOPOLOGY, tick, len(indices), version) + payload
        entry = {"name": name, "msg_type": MT_SURFACE_TOPOLOGY, "msg_type_name": "SURFACE_TOPOLOGY", "flags": 0,
                 "tick": tick, "count": len(indices), "version": version, "indices": list(indices),
                 "header_hex": frame[:24].hex(), "payload_hex": payload.hex(), "frame_hex": frame.hex(), "frame_length": len(frame)}
        if note:
            entry["note"] = note
        valid.append(entry)
        return frame

    tet = [(0.0, 0.0, 0.0), (0.5, 0.0, 0.0), (0.0, 0.25, 0.0), (0.0, 0.0, -0.125)]
    pos4 = positions("positions_4_particles", 120, 0, tet, "All values are exactly representable in binary32.")
    positions("positions_1_particle_inexact_decimals", 121, 0, [(0.1, -0.2, 0.3)],
              "Decimal values are converted to binary32 with round-to-nearest-even before serialisation.")
    positions("positions_0_particles", 0, 0, [], "Header only: a frame with count 0 is valid.")
    positions("positions_tick_max_version_max", (1 << 53) - 1, 0xFFFFFFFF, [(1.5, -1.5, 0.0)],
              "Largest tick this protocol uses (2^53 - 1) and largest version.")
    topo4 = topology("topology_tetrahedron_surface", 120, 0, [0, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3], "Four triangles over particles 0..3.")
    topology("topology_after_cut", 480, 1, [0, 2, 1, 0, 1, 3], "Version 1: the surface changed.")
    topology("topology_empty", 600, 2, [], "Header only: everything was removed.")

    invalid = []

    def bad(name, frame, action, reason, why, context=None):
        entry = {"name": name, "frame_hex": frame.hex(), "frame_length": len(frame), "expected_action": action, "reason": reason, "why": why}
        if context:
            entry["context"] = context
        invalid.append(entry)

    bad("bad_magic", b"SPK2" + pos4[4:], "discard", "bad_magic", "The first four bytes are not ASCII 'SPK1'.")
    bad("truncated_header_23_bytes", pos4[:23], "discard", "truncated_header", "Shorter than the 24-byte header.")
    bad("empty_frame", b"", "discard", "truncated_header", "A zero-length binary frame.")
    bad("positions_payload_short", pos4[:-4], "discard", "length_mismatch", "count is 4 (48 payload bytes expected) but 44 follow.")
    bad("positions_payload_long", pos4 + b"\x00\x00\x00\x00", "discard", "length_mismatch", "count is 4 (48 payload bytes expected) but 52 follow.")
    bad("topology_payload_short", topo4[:-1], "discard", "length_mismatch", "count is 12 (48 payload bytes expected) but 47 follow.")
    bad("nonzero_flags", ws_header(MT_PARTICLE_POSITIONS, 120, 4, 0, flags=1) + pos4[24:], "discard", "nonzero_flags", "flags must be 0 in v1.")
    bad("unknown_msg_type_3", ws_header(3, 120, 0, 0), "ignore", "unknown_msg_type", "Unknown msg_type: ignored without counting an error, for forward compatibility.")
    bad("topology_count_not_multiple_of_3", ws_header(MT_SURFACE_TOPOLOGY, 120, 4, 0) + struct.pack("<4I", 0, 1, 2, 3), "discard",
        "count_not_multiple_of_3", "A triangle list needs a count divisible by 3.")
    bad("positions_with_nan", ws_header(MT_PARTICLE_POSITIONS, 120, 1, 0) + struct.pack("<fff", 0.0, float("nan"), 0.0), "discard",
        "non_finite_position", "Positions must be finite.")
    bad("positions_with_infinity", ws_header(MT_PARTICLE_POSITIONS, 120, 1, 0) + struct.pack("<fff", float("inf"), 0.0, 0.0), "discard",
        "non_finite_position", "Positions must be finite.")
    bad("topology_index_out_of_range", ws_header(MT_SURFACE_TOPOLOGY, 120, 3, 0) + struct.pack("<3I", 0, 1, 4), "discard",
        "index_out_of_range", "Index 4 with 4 particles.", {"particle_count": 4})
    bad("positions_count_differs_from_particle_count", pos4, "discard", "count_mismatch",
        "The frame is well formed but carries 4 particles while scene_state.sim.particle_count is 5.", {"particle_count": 5})

    doc = header("Binary WebSocket frames of the runtime-to-viewer protocol v1 (specs/ws-protocol.md).")
    doc["header_layout"] = [
        {"offset": 0, "size": 4, "field": "magic", "type": "4 ASCII bytes", "value": "SPK1"},
        {"offset": 4, "size": 2, "field": "msg_type", "type": "u16 LE"},
        {"offset": 6, "size": 2, "field": "flags", "type": "u16 LE", "value": 0},
        {"offset": 8, "size": 8, "field": "tick", "type": "u64 LE"},
        {"offset": 16, "size": 4, "field": "count", "type": "u32 LE"},
        {"offset": 20, "size": 4, "field": "version", "type": "u32 LE"},
    ]
    doc["check_order"] = ["truncated_header", "bad_magic", "nonzero_flags", "unknown_msg_type", "length_mismatch",
                          "count_not_multiple_of_3", "non_finite_position", "count_mismatch", "index_out_of_range"]
    doc["valid"] = valid
    doc["invalid"] = invalid
    return doc


# --------------------------------------------------------------------------------------
# 5. hand-poses.json  (parametric right hand; see specs/coordinate-frames.md)
# --------------------------------------------------------------------------------------
JOINT_NAMES = ["palm", "wrist", "thumb_metacarpal", "thumb_proximal", "thumb_distal", "thumb_tip",
               "index_metacarpal", "index_proximal", "index_intermediate", "index_distal", "index_tip",
               "middle_metacarpal", "middle_proximal", "middle_intermediate", "middle_distal", "middle_tip",
               "ring_metacarpal", "ring_proximal", "ring_intermediate", "ring_distal", "ring_tip",
               "little_metacarpal", "little_proximal", "little_intermediate", "little_distal", "little_tip"]
FINGERS = ["index", "middle", "ring", "little"]
HAND_MODEL = {
    "wrist": [0.0, 0.0, 0.062],
    "thumb": {"metacarpal_joint": [-0.026, -0.006, 0.040], "lengths": [0.044, 0.032, 0.028],
              "curl_towards": [0.8, -0.6, 0.0], "ik_pole": [-1.0, 0.2, 0.0]},
    "fingers": {
        "index": {"metacarpal_joint": [-0.016, 0.0, 0.034], "proximal_joint": [-0.026, -0.002, -0.032], "lengths": [0.040, 0.024, 0.022]},
        "middle": {"metacarpal_joint": [0.0, 0.0, 0.033], "proximal_joint": [0.0, 0.0, -0.033], "lengths": [0.044, 0.028, 0.023]},
        "ring": {"metacarpal_joint": [0.014, 0.0, 0.034], "proximal_joint": [0.020, -0.001, -0.027], "lengths": [0.041, 0.026, 0.023]},
        "little": {"metacarpal_joint": [0.027, 0.0, 0.036], "proximal_joint": [0.037, -0.004, -0.016], "lengths": [0.032, 0.019, 0.021]},
    },
}
FIST = {"index": (-3, (80, 100, 70)), "middle": (0, (82, 102, 70)), "ring": (3, (84, 100, 70)), "little": (6, (86, 98, 68))}
POSES = {
    "open": {"fingers": {"index": (-12, (4, 4, 3)), "middle": (-2, (4, 4, 3)), "ring": (8, (4, 4, 3)), "little": (20, (4, 4, 3))},
             "thumb": {"abduction": 55, "drop": 10, "flex": (8, 5)}},
    "flat": {"fingers": {"index": (-3, (0, 0, 0)), "middle": (0, (0, 0, 0)), "ring": (3, (0, 0, 0)), "little": (6, (0, 0, 0))},
             "thumb": {"abduction": 18, "drop": 4, "flex": (4, 4)}},
    "fist": {"fingers": FIST, "thumb": {"abduction": 30, "drop": 45, "flex": (45, 60)}},
    "point": {"fingers": {**FIST, "index": (-2, (3, 3, 2))}, "thumb": {"abduction": 30, "drop": 45, "flex": (45, 60)}},
    "pinch": {"fingers": {"index": (-6, (50, 50, 30)), "middle": (0, (22, 28, 18)), "ring": (4, (24, 28, 18)), "little": (9, (26, 28, 18))},
              "thumb": {"abduction": 20, "drop": 50, "ik_gap_m": 0.006}},
}


def v_add(a, b): return [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
def v_sub(a, b): return [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
def v_scale(a, k): return [a[0] * k, a[1] * k, a[2] * k]
def v_dot(a, b): return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
def v_cross(a, b): return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
def v_len(a): return math.sqrt(v_dot(a, a))
def v_unit(a): return v_scale(a, 1.0 / v_len(a))
def v_reject(a, axis): return v_sub(a, v_scale(axis, v_dot(a, axis)))  # component of a orthogonal to unit axis


def chain(start, d0, curl, lengths, cumulative_deg):
    """Planar chain: segment k points along cos(phi_k) d0 + sin(phi_k) curl."""
    pts, p = [], start
    for length, phi in zip(lengths, cumulative_deg):
        r = math.radians(phi)
        p = v_add(p, v_scale(v_add(v_scale(d0, math.cos(r)), v_scale(curl, math.sin(r))), length))
        pts.append(p)
    return pts


def build_right_hand(pose: dict) -> list:
    joints = {"palm": [0.0, 0.0, 0.0], "wrist": HAND_MODEL["wrist"]}
    down = [0.0, -1.0, 0.0]  # fingers curl towards the palm side
    for name in FINGERS:
        model = HAND_MODEL["fingers"][name]
        splay, flex = pose["fingers"][name]
        d0 = [math.sin(math.radians(splay)), 0.0, -math.cos(math.radians(splay))]
        cumulative = [flex[0], flex[0] + flex[1], flex[0] + flex[1] + flex[2]]
        inter, distal, tip = chain(model["proximal_joint"], d0, down, model["lengths"], cumulative)
        joints[f"{name}_metacarpal"] = model["metacarpal_joint"]
        joints[f"{name}_proximal"] = model["proximal_joint"]
        joints[f"{name}_intermediate"], joints[f"{name}_distal"], joints[f"{name}_tip"] = inter, distal, tip
    thumb, tp = HAND_MODEL["thumb"], pose["thumb"]
    a, b = math.radians(tp["abduction"]), math.radians(tp["drop"])
    t0 = [-math.sin(a) * math.cos(b), -math.sin(b), -math.cos(a) * math.cos(b)]
    l1, l2, l3 = thumb["lengths"]
    cmc = thumb["metacarpal_joint"]
    mcp = v_add(cmc, v_scale(t0, l1))
    if "ik_gap_m" in tp:  # two-link analytic IK so that the thumb tip stops ik_gap_m short of the index tip
        index_tip = joints["index_tip"]
        target = v_add(index_tip, v_scale(v_unit(v_sub(mcp, index_tip)), tp["ik_gap_m"]))
        reach = v_len(v_sub(target, mcp))
        assert abs(l2 - l3) < reach < l2 + l3, "pinch target out of thumb reach"
        e = v_unit(v_sub(target, mcp))
        pole = v_unit(v_reject(thumb["ik_pole"], e))
        cos_phi = (l2 * l2 + reach * reach - l3 * l3) / (2.0 * l2 * reach)
        sin_phi = math.sqrt(1.0 - cos_phi * cos_phi)
        ip = v_add(mcp, v_scale(v_add(v_scale(e, cos_phi), v_scale(pole, sin_phi)), l2))
        tip = target
    else:
        curl = v_unit(v_reject(thumb["curl_towards"], t0))
        f1, f2 = tp["flex"]
        ip, tip = chain(mcp, t0, curl, [l2, l3], [f1, f1 + f2])
    joints["thumb_metacarpal"], joints["thumb_proximal"], joints["thumb_distal"], joints["thumb_tip"] = cmc, mcp, ip, tip
    return [[round(c, 6) + 0.0 for c in joints[n]] for n in JOINT_NAMES]


def palm_normal(joints: list, handedness: str) -> list:
    u, v = v_sub(joints[7], joints[1]), v_sub(joints[22], joints[1])
    return v_unit(v_cross(u, v) if handedness == "right" else v_cross(v, u))


def hand_features(joints: list, handedness: str) -> dict:
    def r6(x): return round(x, 6) + 0.0
    feats = {"pinch_aperture_m": r6(v_len(v_sub(joints[5], joints[10]))),
             "palm_normal": [r6(c) for c in palm_normal(joints, handedness)],
             "tip_to_palm_m": {}, "extension_ratio": {}}
    for name, base in [("thumb", 2), ("index", 6), ("middle", 11), ("ring", 16), ("little", 21)]:
        first = base + 1  # proximal joint (knuckle); thumb: 3
        last = base + (3 if name == "thumb" else 4)
        bones = sum(v_len(v_sub(joints[k + 1], joints[k])) for k in range(first, last))
        feats["tip_to_palm_m"][name] = r6(v_len(joints[last]))
        feats["extension_ratio"][name] = r6(v_len(v_sub(joints[last], joints[first])) / bones)
    return feats


def mirror(joints: list) -> list:
    return [[-p[0] + 0.0, p[1], p[2]] for p in joints]


def gen_hand_poses() -> dict:
    doc = header("Canonical synthetic right hand in five poses: 26 joints in metres, palm joint at the origin. Plausible "
                 "geometry from a simple parametric model; it is NOT anatomical data and was not fitted to any person.")
    doc["units"] = "m"
    doc["joint_names"] = JOINT_NAMES
    doc["canonical_frame"] = ("Right-handed. Origin at the palm joint (index 0). Palm faces -Y, the back of the hand faces +Y, "
                              "extended fingers point to -Z, the thumb of the RIGHT hand is on the -X side. With the identity "
                              "orientation these axes coincide with the table frame axes: palm down, fingers away from the operator.")
    doc["left_hand_rule"] = ("The canonical LEFT hand is the mirror image of the right hand across the YZ plane: "
                             "(x, y, z) -> (-x, y, z) for every joint, keeping joint indices. To pose a left hand in the "
                             "table frame, mirror first (in the canonical frame), then rotate, then translate.")
    doc["palm_normal_rule"] = ("u = joint[7] - joint[1] (index_proximal - wrist), v = joint[22] - joint[1] (little_proximal - wrist). "
                               "Right hand: n = normalize(u x v). Left hand: n = normalize(v x u). n points out of the palm.")
    doc["feature_definitions"] = {
        "pinch_aperture_m": "distance between thumb_tip (5) and index_tip (10)",
        "tip_to_palm_m": "distance from each fingertip to the palm joint (0)",
        "extension_ratio": "straight distance from the knuckle (proximal joint) to the tip divided by the summed bone lengths between them; 1 = fully straight",
    }
    doc["model"] = {"parameters": HAND_MODEL, "poses": {k: {"fingers": {f: {"splay_deg": s, "flex_deg": list(fl)} for f, (s, fl) in p["fingers"].items()},
                                                             "thumb": {kk: (list(vv) if isinstance(vv, tuple) else vv) for kk, vv in p["thumb"].items()}}
                                                         for k, p in POSES.items()},
                    "note": "Finger direction at the knuckle: (sin splay, 0, -cos splay); flexion angles accumulate along the finger and "
                            "rotate each bone towards -Y. Thumb direction: (-sin a cos d, -sin d, -cos a cos d) with a = abduction, d = drop; "
                            "its two distal bones flex towards 'curl_towards', or are placed by two-link inverse kinematics in the pinch pose. "
                            "Coordinates are rounded to 1e-6 m."}
    doc["right"] = {}
    for name in ["open", "pinch", "fist", "point", "flat"]:
        joints = build_right_hand(POSES[name])
        doc["right"][name] = {"joints": joints, "features": hand_features(joints, "right")}
    left = mirror(doc["right"]["pinch"]["joints"])
    doc["left_check"] = {"pose": "pinch", "joints": left, "features": hand_features(left, "left"),
                         "note": "Left hand obtained with left_hand_rule from right.pinch; provided to test implementations of the rule."}
    return doc


# --------------------------------------------------------------------------------------
# 6. state-hash.json
# --------------------------------------------------------------------------------------


def state_hash_preimage(positions: list, tet_count: int, removed: list) -> bytes:
    data = b"".join(struct.pack("<fff", *p) for p in positions)
    bitmap = bytearray((tet_count + 7) // 8)
    for t in removed:
        bitmap[t // 8] |= 1 << (t % 8)
    return data + bytes(bitmap)


def gen_state_hash() -> dict:
    cases = [
        ("no_simulation_state", [], 0, []),
        ("one_tetrahedron_intact", [(0.0, 0.0, 0.0), (0.5, 0.0, 0.0), (0.0, 0.25, 0.0), (0.0, 0.0, -0.125)], 1, []),
        ("ten_tetrahedra_three_removed", [(0.0, 0.0, 0.0), (0.01, 0.0, 0.0), (0.0, 0.01, 0.0), (0.0, 0.0, 0.01), (0.01, 0.01, 0.01)], 10, [0, 3, 9]),
        ("eight_tetrahedra_all_removed", [(1.0, 2.0, 3.0)], 8, list(range(8))),
        ("nine_tetrahedra_last_removed", [(-0.0, 0.1, -0.2)], 9, [8]),
    ]
    vectors = []
    for name, positions, tet_count, removed in cases:
        pre = state_hash_preimage(positions, tet_count, removed)
        vectors.append({"name": name, "positions": [list(p) for p in positions], "particle_count": len(positions),
                        "tet_count": tet_count, "removed_tets": removed, "bitmap_hex": pre[12 * len(positions):].hex(),
                        "preimage_hex": pre.hex(), "preimage_length": len(pre), "sha256": hashlib.sha256(pre).hexdigest()})
    doc = header("state_hash of the session log (specs/session-log.md): SHA-256 over the particle positions (x, y, z as binary32 "
                 "little-endian, in particle order) followed by the removed-tetrahedra bitmap (ceil(tet_count / 8) bytes; "
                 "tetrahedron i is bit (i mod 8) of byte floor(i / 8), least significant bit first; 1 = removed; unused bits 0).")
    doc["note"] = "The hash is over raw bit patterns: -0.0 and 0.0 hash differently (see the last case)."
    doc["vectors"] = vectors
    return doc


# --------------------------------------------------------------------------------------
# 7. session-log-chain.jsonl (+ .expected.json, .truncated.jsonl, .tampered.jsonl)
# --------------------------------------------------------------------------------------
GENESIS = "0" * 64


# Values shared by the session-log vector and the signed ticket vector, so that both describe the same fictitious session.
DEMO_TENANT = "demo-tenant"
DEMO_DEVICE = "table-0001"
DEMO_CASE_ID = "0f8b6a52-7c1d-4e0a-b1b4-0c5a8f1d2e3f"
DEMO_TICKET_ID = "7a1b5c1e-58b1-4a39-8c53-0e6f2f0a9d11"
DEMO_MANIFEST_SHA256 = hashlib.sha256(b"example manifest bytes").hexdigest()
DEMO_USERS = [{"user_id": "user-0001", "role": "surgeon"}, {"user_id": "user-0002", "role": "case_engineer"}]
# Non-ASCII characters on purpose: hashes and signatures are computed over the exact UTF-8 bytes.
DEMO_SCOPE_NOTE = "Modelo válido para ensayar la resección septal; no usar para medir el anillo."


RESULT_FIELDS_NOTE = (
    "Result of verifying a log file (specs/session-log.md, section 7). verdict: complete | incomplete | broken | invalid. "
    "records: number of leading complete lines that passed every check. last_record_sha256: SHA-256 of the last of those "
    "lines, null when records is 0. truncated_tail_bytes: bytes after the last line feed. first_broken_seq: only for "
    "'broken'. line (zero-based index of the offending complete line, null for empty_file and no_complete_record) and "
    "reason: only for 'invalid'. schema_errors: seq of the verified records that do not validate against "
    "session-log-record.schema.json; it never changes the verdict.")
INVALID_REASONS = ["empty_file", "no_complete_record", "record_after_session_end", "line_too_long", "not_json", "seq", "t_ns",
                   "first_not_session_start"]


def _log_result(verdict, records, last_sha, tail=0, first_broken_seq=None, line=None, reason=None, schema_errors=()):
    assert verdict in ("complete", "incomplete", "broken", "invalid")
    assert (first_broken_seq is not None) == (verdict == "broken")
    assert (reason is not None) == (verdict == "invalid") and (reason is None or reason in INVALID_REASONS)
    return {"verdict": verdict, "records": records, "last_record_sha256": last_sha, "truncated_tail_bytes": tail,
            "first_broken_seq": first_broken_seq, "line": line, "reason": reason, "schema_errors": list(schema_errors)}


def _chain_lines(items) -> list:
    """Builds log lines. An item is a dict (seq, t_ns, kind, data and optionally prev), bytes (a verbatim line) or a
    function prev -> bytes. Unless overridden, 'prev' is the SHA-256 of the previous line exactly as written."""
    lines, prev = [], GENESIS
    for item in items:
        if isinstance(item, bytes):
            line = item
        elif callable(item):
            line = item(prev)
        else:
            line = json.dumps({"seq": item["seq"], "t_ns": item["t_ns"], "kind": item["kind"], "data": item["data"],
                               "prev": item.get("prev", prev)}, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
        assert b"\n" not in line
        lines.append(line)
        prev = hashlib.sha256(line).hexdigest()
    return lines


def gen_session_log_cases(sh: dict) -> list:
    """Small log files (four short records) and the exact verification result expected for each. The expectations are
    written by hand here, case by case; tools/validate.py recomputes them with its own verifier."""
    def rec(seq, t_ns, kind, data, **extra):
        return {"seq": seq, "t_ns": t_ns, "kind": kind, "data": data, **extra}

    start = {"log_format": 1, "session_id": "9d2f7c40-1a6b-4e9d-8c11-52b0a7e3f6d4", "started_at": "2026-01-15T15:00:00Z",
             "runtime": {"name": "starkpel-edge", "version": "0.1.0", "target": "x86_64-unknown-linux-gnu"},
             "device": None, "tick_rate_hz": 120, "start_tick": 1200, "sim": {"quality": "medium", "substeps": 4},
             "mode": "function", "tool": "navigate",
             "case": {"case_id": DEMO_CASE_ID, "case_version": 1, "manifest_sha256": DEMO_MANIFEST_SHA256},
             "case_signature_verified": True, "case_identity_confirmed": True, "hands_source": "sim.script",
             "peripheral_source": "sim_script", "operator": DEMO_USERS[0]["user_id"], "authorized_users": DEMO_USERS,
             "ticket_id": None, "scope_note": None}
    inputs = {"tick": 1200, "inputs": {"connected": True, "clutch_pressed": False, "stop_asserted": False, "aux_pressed": False}}
    command = {"tick": 1202, "origin": "script", "command": {"name": "set_tool", "params": {"tool": "measure"}},
               "status": "applied", "reason": None}

    def end(count):
        return {"tick": 1320, "reason": "completed", "ended_at": "2026-01-15T15:00:01Z", "record_count": count,
                "final_state_sha256": sh["sha256"]}

    r0 = rec(0, 10000000000, "session_start", start)
    r1 = rec(1, 10000000000, "input_peripheral", inputs)
    r2 = rec(2, 10016666667, "command", command)
    r3 = rec(3, 11000000000, "session_end", end(4))
    good = _chain_lines([r0, r1, r2, r3])
    sha = lambda line: hashlib.sha256(line).hexdigest()
    join = lambda lines: b"".join(line + b"\n" for line in lines)
    compact = lambda obj: json.dumps(obj, separators=(",", ":"), ensure_ascii=False)
    cases = []

    def case(name, why, content, expected):
        cases.append({"name": name, "why": why, "content_length": len(content), "content_hex": content.hex(), "expected": expected})

    case("complete_minimal", "Four records with a correct chain, closed by session_end.", join(good),
         _log_result("complete", 4, sha(good[3])))
    case("incomplete_no_session_end", "The file ends right after a line feed and has no session_end (power cut between records).",
         join(good[:3]), _log_result("incomplete", 3, sha(good[2])))
    case("incomplete_tail_after_session_end", "A complete log followed by bytes without a final line feed: the tail is not part "
         "of the chain, and its presence makes the log incomplete.", join(good) + b'{"seq":4', _log_result("incomplete", 4, sha(good[3]), tail=8))
    case("empty_file", "Zero bytes.", b"", _log_result("invalid", 0, None, reason="empty_file"))
    case("only_truncated_tail", "The first record has no line feed: there is no complete line, however complete the JSON looks.",
         good[0], _log_result("invalid", 0, None, tail=len(good[0]), reason="no_complete_record"))
    lines = _chain_lines([rec(0, 10000000000, "input_peripheral", inputs), rec(1, 10016666667, "command", command)])
    case("first_not_session_start", "The chain is correct but record 0 is not session_start.", join(lines),
         _log_result("invalid", 0, None, line=0, reason="first_not_session_start"))
    lines = _chain_lines([r0, r2, r3])
    case("seq_gap", "Record 1 was removed and the chain recomputed: line 1 carries seq 2.", join(lines),
         _log_result("invalid", 1, sha(lines[0]), line=1, reason="seq"))
    lines = _chain_lines([r0, lambda prev: ('{"seq":1.0,"t_ns":10000000000,"kind":"input_peripheral","data":%s,"prev":"%s"}'
                                           % (compact(inputs), prev)).encode("utf-8"), r2, r3])
    case("seq_written_as_float", "seq of line 1 is written 1.0. seq and t_ns must be JSON integer literals (no fraction, no "
         "exponent): parsers disagree on such numbers, so the line is invalid.", join(lines),
         _log_result("invalid", 1, sha(lines[0]), line=1, reason="seq"))
    lines = _chain_lines([r0, r1, rec(2, 9999999999, "command", command), r3])
    case("t_ns_decreasing", "t_ns of record 2 is lower than t_ns of record 1; the chain is correct.", join(lines),
         _log_result("invalid", 2, sha(lines[1]), line=2, reason="t_ns"))
    lines = _chain_lines([r0, r1, b'{"seq":2,"t_ns":10016666667,"kind":"command","data":{', r3])
    case("not_json_line", "Line 2 is not JSON (cut and then terminated by a line feed).", join(lines),
         _log_result("invalid", 2, sha(lines[1]), line=2, reason="not_json"))
    lines = _chain_lines([r0, b"[1,2,3]"])
    case("line_is_not_an_object", "Line 1 is valid JSON but not an object.", join(lines),
         _log_result("invalid", 1, sha(lines[0]), line=1, reason="not_json"))
    lines = _chain_lines([r0, lambda prev: ('{"seq":7,"seq":1,"t_ns":10000000000,"kind":"input_peripheral","data":%s,"prev":"%s"}'
                                           % (compact(inputs), prev)).encode("utf-8"), r2, r3])
    case("duplicate_key", "Line 1 has the key 'seq' twice (7, then 1). Parsers resolve duplicates differently (first wins, last "
         "wins, error): a line with duplicate keys at any level is invalid.", join(lines),
         _log_result("invalid", 1, sha(lines[0]), line=1, reason="not_json"))
    lines = _chain_lines([r0, lambda prev: (compact({"seq": 1, "t_ns": 10000000000, "kind": "input_peripheral", "data": inputs,
                                                     "prev": prev}).replace('"tick":1200', '"tick":NaN')).encode("utf-8")])
    case("nan_literal", "Line 1 contains the literal NaN, which is not JSON even though some parsers accept it.", join(lines),
         _log_result("invalid", 1, sha(lines[0]), line=1, reason="not_json"))
    lines = _chain_lines([r0, lambda prev: (compact({"seq": 1, "t_ns": 10000000000, "kind": "input_peripheral", "data": inputs,
                                                     "prev": prev}).encode("utf-8").replace(b"input_peripheral", b"input_\xffperipheral"))])
    case("invalid_utf8", "Line 1 contains the byte 0xFF inside a string: the line is not UTF-8.", join(lines),
         _log_result("invalid", 1, sha(lines[0]), line=1, reason="not_json"))
    case("bom_at_start", "A UTF-8 byte order mark precedes the first record: line 0 is not strict JSON.", b"\xef\xbb\xbf" + join(good),
         _log_result("invalid", 0, None, line=0, reason="not_json"))
    lines = _chain_lines([r0, r1, r2, r3, rec(4, 11000000001, "input_peripheral", inputs)])
    case("record_after_session_end", "A record follows session_end; seq, t_ns and chain are otherwise correct.", join(lines),
         _log_result("invalid", 4, sha(lines[3]), line=4, reason="record_after_session_end"))
    tampered = list(good)
    assert b'"tool":"measure"' in tampered[2]
    tampered[2] = tampered[2].replace(b'"tool":"measure"', b'"tool":"incise"')
    case("tampered_without_rechaining", "Record 2 was edited (tool measure -> incise) and the chain was not recomputed: the "
         "break shows at record 3.", join(tampered), _log_result("broken", 3, sha(tampered[2]), first_broken_seq=3))
    lines = [good[0], good[1].replace(b'"clutch_pressed":false', b'"clutch_pressed":true'), good[2], b"not json at all"]
    case("tampered_then_not_json", "Record 1 was edited without recomputing the chain and line 3 is garbage. Checks run in "
         "file order and stop at the first failure: the verdict is 'broken' at record 2, not 'invalid'.", join(lines),
         _log_result("broken", 2, sha(lines[1]), first_broken_seq=2))
    crlf = b"".join(line + b"\r\n" for line in good)
    case("crlf_line_endings", "The file was converted to CR LF. The carriage return is part of each line and of its hash, so "
         "the prev of record 1 no longer matches.", crlf, _log_result("broken", 1, sha(good[0] + b"\r"), first_broken_seq=1))
    lines = _chain_lines([r0, lambda prev: compact({"seq": 1, "t_ns": 10000000000, "kind": "input_peripheral", "data": inputs,
                                                    "prev": prev.upper()}).encode("utf-8"), r2, r3])
    assert lines[1] != good[1]
    case("prev_in_uppercase_hex", "prev of record 1 is the right hash written in upper case. prev is compared as an exact "
         "lower-case string.", join(lines), _log_result("broken", 1, sha(lines[0]), first_broken_seq=1))
    lines = _chain_lines([r0, r1, rec(2, 10016666667, "future_kind", {"tick": 1202, "anything": True}), r3])
    case("unknown_kind_valid_chain", "Record 2 has a kind that log_format 1 does not define. The chain is verified with it; "
         "the record is reported in schema_errors and the log cannot be replayed.", join(lines),
         _log_result("complete", 4, sha(lines[3]), schema_errors=[2]))
    lines = _chain_lines([r0, r1, r2, rec(3, 11000000000, "session_end", end(9))])
    case("record_count_mismatch_valid_chain", "session_end declares record_count 9 in a 4-record file. The chain verdict does "
         "not depend on the content: it is 'complete'. The mismatch violates structure rule 3 of section 3 and must be "
         "reported by whoever interprets the log (replayer, control plane).", join(lines), _log_result("complete", 4, sha(lines[3])))
    names = [c["name"] for c in cases]
    assert len(names) == len(set(names))
    return cases


def gen_session_log(hand_poses: dict, state_hash: dict) -> dict:
    open_hand = hand_poses["right"]["open"]["joints"]
    hand_in_table = [[round(p[0] + 0.05, 6), round(p[1] + 0.20, 6), round(p[2] + 0.10, 6)] for p in open_hand]
    sh = state_hash["vectors"][1]
    # 120 Hz fixed step. The session starts 5 s after the runtime (tick 600) and is closed by an orderly shutdown.
    bodies = [
        (5000000000, "session_start", {
            "log_format": 1, "session_id": "5b0e0c1e-3f6a-4c58-9a51-7d7a1c2f9e10", "started_at": "2026-01-15T14:30:00Z",
            "runtime": {"name": "starkpel-edge", "version": "0.1.0", "target": "x86_64-unknown-linux-gnu"},
            "device": {"tenant_id": DEMO_TENANT, "device_id": DEMO_DEVICE},
            "tick_rate_hz": 120, "start_tick": 600, "sim": {"quality": "high", "substeps": 8}, "mode": "function", "tool": "navigate",
            "case": {"case_id": DEMO_CASE_ID, "case_version": 1, "manifest_sha256": DEMO_MANIFEST_SHA256},
            "case_signature_verified": True, "case_identity_confirmed": True,
            "hands_source": "sim.script", "peripheral_source": "sim_script", "operator": DEMO_USERS[0]["user_id"],
            "authorized_users": DEMO_USERS, "ticket_id": DEMO_TICKET_ID, "scope_note": DEMO_SCOPE_NOTE}),
        (5000000000, "input_peripheral", {"tick": 600, "inputs": {"connected": True, "clutch_pressed": False, "stop_asserted": False, "aux_pressed": False}}),
        (5008333333, "input_hands", {"tick": 601, "frame": {"frame_id": 0, "t_capture_ns": 5006000000, "source": "sim.script",
                                                            "hands": [{"handedness": "right", "confidence": 1.0, "joints": hand_in_table}]}}),
        (5016666667, "command", {"tick": 602, "origin": "script", "command": {"name": "set_mode", "params": {"mode": "rehearsal"}},
                                 "status": "applied", "reason": None}),
        (6000000000, "state_hash", {"tick": 720, "sha256": sh["sha256"], "particle_count": sh["particle_count"], "tet_count": sh["tet_count"],
                                    "removed_tet_count": len(sh["removed_tets"]), "topology_version": 0}),
        (7000000000, "session_end", {"tick": 840, "reason": "shutdown", "ended_at": "2026-01-15T14:30:02Z", "record_count": 6,
                                     "final_state_sha256": sh["sha256"]}),
    ]
    lines, hashes, prev = [], [], GENESIS
    for seq, (t_ns, kind, data) in enumerate(bodies):
        line = json.dumps({"seq": seq, "t_ns": t_ns, "kind": kind, "data": data, "prev": prev},
                          separators=(",", ":"), ensure_ascii=False).encode("utf-8")
        assert b"\n" not in line and b"\r" not in line
        prev = hashlib.sha256(line).hexdigest()
        lines.append(line)
        hashes.append(prev)
    chain_bytes = b"".join(line + b"\n" for line in lines)
    cut = len(lines[-1]) // 2
    truncated = b"".join(line + b"\n" for line in lines[:-1]) + lines[-1][:cut]
    tampered_lines = list(lines)
    assert b'"mode":"rehearsal"' in tampered_lines[3]
    tampered_lines[3] = tampered_lines[3].replace(b'"mode":"rehearsal"', b'"mode":"function"')
    tampered = b"".join(line + b"\n" for line in tampered_lines)
    expected = header("Expected values for session-log-chain.jsonl and its two negative variants.")
    expected.update({
        "hash": "SHA-256 of the exact UTF-8 bytes of each line, excluding the line feed", "genesis_prev": GENESIS,
        "file": "session-log-chain.jsonl", "file_sha256": hashlib.sha256(chain_bytes).hexdigest(), "file_length": len(chain_bytes),
        "records": [{"seq": i, "kind": bodies[i][1], "line_length": len(lines[i]), "prev": GENESIS if i == 0 else hashes[i - 1],
                     "line_sha256": hashes[i]} for i in range(len(lines))],
        "last_record_sha256": hashes[-1],
        "result_fields": RESULT_FIELDS_NOTE,
        "expected": _log_result("complete", 6, hashes[5]),
        "negative": {
            "truncated": {"file": "session-log-chain.truncated.jsonl", "why": "The file ends in the middle of the last record (no line feed), as after a crash.",
                          "expected_complete_records": 5, "expected_truncated_tail_bytes": cut, "expected_last_record_sha256": hashes[4],
                          "expected_verdict": "chain valid for the 5 complete records; log incomplete (truncated tail, no session_end)",
                          "expected": _log_result("incomplete", 5, hashes[4], tail=cut)},
            "tampered": {"file": "session-log-chain.tampered.jsonl", "why": "Record 3 was edited after the fact (mode rehearsal -> function) without recomputing the chain.",
                         "tampered_seq": 3, "expected_first_broken_seq": 4,
                         "expected_verdict": "chain broken at record 4: its prev does not equal the SHA-256 of line 3; records 0..3 cannot be told apart from an honest prefix",
                         "expected": _log_result("broken", 4, hashlib.sha256(tampered_lines[3]).hexdigest(), first_broken_seq=4)},
        },
        "cases": gen_session_log_cases(sh),
    })
    return {"session-log-chain.jsonl": chain_bytes, "session-log-chain.truncated.jsonl": truncated,
            "session-log-chain.tampered.jsonl": tampered, "session-log-chain.expected.json": dump(expected).encode("utf-8")}


# --------------------------------------------------------------------------------------
# 8. signed-envelope.json (non-deterministic: fresh key pair, private key never stored)
# --------------------------------------------------------------------------------------
TEST_KEY_ID = "test-vector-key-not-for-production"


def gen_signed_envelope() -> dict:
    from cryptography.hazmat.primitives import serialization
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

    private_key = Ed25519PrivateKey.generate()  # lives only in this process
    other_key = Ed25519PrivateKey.generate()
    raw = lambda k: k.public_key().public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw)
    ticket = {"ticket_format": 1, "ticket_id": DEMO_TICKET_ID, "tenant_id": DEMO_TENANT, "device_id": DEMO_DEVICE,
              "case_id": DEMO_CASE_ID, "case_version": 1, "manifest_sha256": DEMO_MANIFEST_SHA256,
              "authorized_users": DEMO_USERS, "scope_note": DEMO_SCOPE_NOTE,
              "not_before": "2026-01-15T08:00:00Z", "not_after": "2026-01-16T08:00:00Z", "issued_at": "2026-01-14T17:00:00Z"}
    ota = {"ota_format": 1, "release_id": "c2d1b7a0-9f3e-4b7c-8a55-3e1f0d9c8b7a", "component": "starkpel-edge", "channel": "beta", "version": "0.2.0",
           "target": "x86_64-unknown-linux-gnu",
           "artifacts": [{"name": "starkpel-edge-0.2.0.bin", "url": "https://updates.example.invalid/starkpel-edge/0.2.0/starkpel-edge-0.2.0.bin",
                          "size_bytes": 1048576, "sha256": hashlib.sha256(b"example artifact bytes").hexdigest()}],
           "min_current_version": "0.1.0", "allow_downgrade": False, "issued_at": "2026-01-10T12:00:00Z", "not_after": "2026-04-10T12:00:00Z"}
    # The ticket is serialised with indentation and with its non-ASCII characters as raw UTF-8, and the OTA manifest
    # compactly, on purpose: the signature covers the exact bytes, whatever their formatting. Re-serialising a payload
    # before verifying breaks the signature.
    documents = []
    for name, doc_type, payload in [("rehearsal_ticket", "rehearsal-ticket", json.dumps(ticket, indent=2, ensure_ascii=False).encode("utf-8")),
                                    ("ota_manifest", "ota-manifest", json.dumps(ota, separators=(",", ":")).encode("utf-8"))]:
        sig = private_key.sign(payload)
        documents.append({"name": name, "payload_schema": doc_type, "payload_utf8": payload.decode("utf-8"), "payload_hex": payload.hex(),
                          "payload_sha256": hashlib.sha256(payload).hexdigest(), "signature_hex": sig.hex(),
                          "envelope": {"payload": b64url(payload), "sig": b64url(sig), "key_id": TEST_KEY_ID}})
    detached_message = b'{"bundle_format":1,"note":"stand-in for the exact bytes of a manifest.json"}\n'
    detached_sig = private_key.sign(detached_message)
    good = documents[0]
    payload, sig = bytes.fromhex(good["payload_hex"]), bytes.fromhex(good["signature_hex"])
    tampered_payload = payload.replace(b'"case_version": 1', b'"case_version": 2')
    assert tampered_payload != payload
    bad_sig = bytes([sig[0] ^ 0x01]) + sig[1:]
    reserialised = json.dumps(json.loads(payload), separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    assert reserialised != payload
    invalid = [
        {"name": "payload_field_changed", "why": "case_version was changed from 1 to 2 after signing.",
         "envelope": {"payload": b64url(tampered_payload), "sig": good["envelope"]["sig"], "key_id": TEST_KEY_ID}, "public_key_hex": raw(private_key).hex()},
        {"name": "payload_reserialised", "why": "Same JSON value, re-serialised compactly: the bytes differ, so the signature does not verify.",
         "envelope": {"payload": b64url(reserialised), "sig": good["envelope"]["sig"], "key_id": TEST_KEY_ID}, "public_key_hex": raw(private_key).hex()},
        {"name": "signature_bit_flipped", "why": "The lowest bit of the first signature byte was flipped.",
         "envelope": {"payload": good["envelope"]["payload"], "sig": b64url(bad_sig), "key_id": TEST_KEY_ID}, "public_key_hex": raw(private_key).hex()},
        {"name": "wrong_public_key", "why": "Untouched envelope checked against a different public key.",
         "envelope": good["envelope"], "public_key_hex": raw(other_key).hex()},
    ]
    doc = header("Ed25519 signed-document vectors (specs/signed-documents.md). The key pair was generated in memory when this file was "
                 "created; only the PUBLIC key is stored and the private key no longer exists. Test material: never trust this key.")
    doc["notice"] = ("PUBLIC TEST VECTOR generated by code. Do not edit by hand. Regenerating with --renew-signature produces a new key "
                     "and new signatures; examples that embed these envelopes must then be regenerated too (tools/gen_examples.py).")
    doc["algorithm"] = "Ed25519 (pure, no pre-hash, no context) over the exact message bytes"
    doc["key_id"] = TEST_KEY_ID
    doc["public_key_hex"] = raw(private_key).hex()
    doc["public_key_base64url"] = b64url(raw(private_key))
    doc["documents"] = documents
    doc["detached"] = {"description": "Detached signature as used for manifest.sig: 64 raw bytes over the exact file bytes.",
                       "message_utf8": detached_message.decode("utf-8"), "message_hex": detached_message.hex(), "signature_hex": detached_sig.hex()}
    doc["must_fail"] = invalid
    return doc


# --------------------------------------------------------------------------------------
# Driver
# --------------------------------------------------------------------------------------


# --------------------------------------------------------------------------------------
# Ed25519 small-order public keys (deterministic; no private key involved)
# --------------------------------------------------------------------------------------
ED_P = 2**255 - 19
ED_D = (-121665 * pow(121666, -1, ED_P)) % ED_P
ED_L = 2**252 + 27742317777372353535851937790883648493
ED_IDENTITY = (0, 1)


def ed_add(a, b):
    """Affine addition on the twisted Edwards curve -x^2 + y^2 = 1 + d x^2 y^2 (complete formula)."""
    (x1, y1), (x2, y2) = a, b
    t = ED_D * x1 * x2 * y1 * y2 % ED_P
    return ((x1 * y2 + x2 * y1) * pow(1 + t, -1, ED_P) % ED_P, (y1 * y2 + x1 * x2) * pow(1 - t, -1, ED_P) % ED_P)


def ed_mul(k: int, point):
    result = ED_IDENTITY
    while k:
        if k & 1:
            result = ed_add(result, point)
        point = ed_add(point, point)
        k >>= 1
    return result


def ed_x_from_y(y: int):
    """The x with even parity for this y, or None when y is not the ordinate of a curve point."""
    x2 = (y * y - 1) * pow(ED_D * y * y + 1, -1, ED_P) % ED_P
    x = pow(x2, (ED_P + 3) // 8, ED_P)
    if (x * x - x2) % ED_P:
        x = x * pow(2, (ED_P - 1) // 4, ED_P) % ED_P
    if (x * x - x2) % ED_P:
        return None
    return x if x % 2 == 0 else ED_P - x


def ed_encode(y_field: int, sign: int) -> bytes:
    return (y_field | (sign << 255)).to_bytes(32, "little")


def ed_order(point) -> int:
    for order in (1, 2, 4, 8):
        if ed_mul(order, point) == ED_IDENTITY:
            return order
    raise AssertionError("not a small-order point")


def gen_small_order_keys() -> dict:
    # A point of order 8: [L]Q removes the prime-order component of Q; the first Q whose torsion part has order 8 is used.
    y = 2
    while True:
        x = ed_x_from_y(y)
        if x is not None:
            torsion = ed_mul(ED_L, (x, y))
            if ed_mul(4, torsion) != ED_IDENTITY:
                break
        y += 1
    points = [ed_mul(k, torsion) for k in range(8)]
    assert len(set(points)) == 8
    keys = []
    for px, py in sorted(points, key=lambda q: (ed_order(q), q[1], q[0])):
        order = ed_order((px, py))
        encodings = [(py, px & 1, True)]
        if px == 0:
            encodings.append((py, 1, False))            # x = 0 with the sign bit set
        if py + ED_P < 2**255:
            signs = (0, 1) if px == 0 else (px & 1,)
            encodings += [(py + ED_P, sgn, False) for sgn in signs]   # ordinate not reduced modulo p
        for y_field, sign, canonical in encodings:
            keys.append({"public_key_hex": ed_encode(y_field, sign).hex(), "order": order, "canonical_encoding": canonical})
    keys.sort(key=lambda k: (k["order"], not k["canonical_encoding"], k["public_key_hex"]))
    for i, key in enumerate(keys):
        key["name"] = f"order_{key['order']}_{'canonical' if key['canonical_encoding'] else 'non_canonical'}_{i}"
    assert len(keys) == 14 and len({k["public_key_hex"] for k in keys}) == 14
    not_on_curve_y = next(v for v in range(2, 100) if ed_x_from_y(v) is None)
    base_y = 4 * pow(5, -1, ED_P) % ED_P
    identity_hex = ed_encode(1, 0).hex()
    doc = header("Ed25519 public keys that a trust store must reject when it loads them (specs/signed-documents.md, section 4): "
                 "every encoding of the eight points of small order, plus one encoding that is not a curve point. Deterministic: "
                 "no private key is involved.")
    doc.update({
        "curve": {"name": "edwards25519", "p": "2^255 - 19", "equation": "-x^2 + y^2 = 1 + d x^2 y^2", "d": "-121665/121666 mod p",
                  "encoding": "32 bytes little-endian: bits 0..254 hold y, bit 255 holds the parity of x"},
        "rule": "Reject a public key P when it does not decode to a curve point or when [8]P is the identity. A decoder that also "
                "rejects non-canonical encodings (y >= p, or x = 0 with the sign bit set) satisfies the rule for those entries.",
        "must_reject": keys,
        "must_reject_not_on_curve": [{"name": "y_without_x", "public_key_hex": ed_encode(not_on_curve_y, 0).hex(),
                                      "note": f"y = {not_on_curve_y} is not the ordinate of any curve point."}],
        "must_accept": [{"name": "base_point", "public_key_hex": ed_encode(base_y, 0).hex(),
                         "note": "The standard base point (y = 4/5): prime order, a valid public key as far as this rule goes."}],
        "lenient_signature": {
            "public_key_hex": identity_hex,
            "signature_hex": identity_hex + "00" * 32,
            "messages_hex": ["", "00", b"any message".hex()],
            "note": "R is the identity and S is 0. A verifier that only checks [S]B = R + [k]A accepts this signature for EVERY "
                    "message when A is the identity, because [0]B = identity + [k]identity. Strict verifiers reject it. Under "
                    "this contract the key is rejected when it is loaded, so the signature is never evaluated.",
        },
    })
    return doc


def build_deterministic() -> dict:
    hand_poses = gen_hand_poses()
    state_hash = gen_state_hash()
    files = {
        "crc16-ccitt-false.json": dump(gen_crc()).encode("utf-8"),
        "cobs.json": dump(gen_cobs()).encode("utf-8"),
        "pedal-frames.json": dump(gen_pedal()).encode("utf-8"),
        "ws-binary-frames.json": dump(gen_ws_binary()).encode("utf-8"),
        "hand-poses.json": dump(hand_poses).encode("utf-8"),
        "state-hash.json": dump(state_hash).encode("utf-8"),
        "ed25519-small-order-keys.json": dump(gen_small_order_keys()).encode("utf-8"),
    }
    files.update(gen_session_log(hand_poses, state_hash))
    return files


def approx_equal(a, b, tol) -> bool:
    if isinstance(a, float) or isinstance(b, float):
        return isinstance(a, (int, float)) and isinstance(b, (int, float)) and abs(a - b) <= tol
    if isinstance(a, dict) and isinstance(b, dict):
        return a.keys() == b.keys() and all(approx_equal(a[k], b[k], tol) for k in a)
    if isinstance(a, list) and isinstance(b, list):
        return len(a) == len(b) and all(approx_equal(x, y, tol) for x, y in zip(a, b))
    return a == b


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--check", action="store_true", help="compare with the files on disk instead of writing")
    parser.add_argument("--renew-signature", action="store_true", help="replace vectors/signed-envelope.json with a new key pair")
    parser.add_argument("--out", type=pathlib.Path, default=VECTORS, help="output directory (default: contracts/vectors)")
    args = parser.parse_args()
    files = build_deterministic()
    if args.check:
        problems = []
        for name, data in files.items():
            path = args.out / name
            if not path.is_file():
                problems.append(f"{name}: missing")
            elif path.read_bytes() != data:
                # Trigonometric results may differ in the last bit between C libraries; hand poses are compared with a tolerance.
                if name == "hand-poses.json" and approx_equal(json.loads(path.read_bytes()), json.loads(data), 2e-6):
                    continue
                problems.append(f"{name}: differs from regenerated content")
        if not (args.out / "signed-envelope.json").is_file():
            problems.append("signed-envelope.json: missing")
        for p in problems:
            print("MISMATCH", p)
        print(f"gen_vectors --check: {len(files)} deterministic files compared, {len(problems)} problem(s)")
        return 1 if problems else 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, data in files.items():
        (args.out / name).write_bytes(data)
        print("wrote", name, len(data), "bytes")
    sig_path = args.out / "signed-envelope.json"
    if args.renew_signature or not sig_path.is_file():
        sig_path.write_bytes(dump(gen_signed_envelope()).encode("utf-8"))
        print("wrote signed-envelope.json (new in-memory key pair; private key discarded)")
    else:
        print("kept signed-envelope.json (use --renew-signature to replace it)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
