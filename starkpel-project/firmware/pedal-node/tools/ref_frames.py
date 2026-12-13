#!/usr/bin/env python3
"""Independent reference for the expected bytes used in tests/test_protocol.c
and for the start-up bytes used in tests/test_node.c.

This script does not share any code with the C implementation:

- the CRC comes from the Python standard library (binascii.crc_hqx with an
  initial value of 0xFFFF is CRC-16/CCITT-FALSE) and is cross-checked here
  against a bit-by-bit computation written from the parameters of the CRC;
- COBS is written from its definition (split the data at the zero bytes and
  emit blocks of at most 254 data bytes).

Usage:
    python3 tools/ref_frames.py          print the reference frames as hex
    python3 tools/ref_frames.py --c      print them as C array initializers

Standard library only.
"""

import binascii
import struct
import sys

PROTO_VERSION = 0x01


def crc16_ccitt_false(data: bytes) -> int:
    crc = binascii.crc_hqx(data, 0xFFFF)
    if crc != _crc16_bitwise(data):
        raise AssertionError("the two CRC computations disagree")
    return crc


def _crc16_bitwise(data: bytes) -> int:
    reg = 0xFFFF
    for byte in data:
        for bit in range(7, -1, -1):
            feedback = ((reg >> 15) & 1) ^ ((byte >> bit) & 1)
            reg = (reg << 1) & 0xFFFF
            if feedback:
                reg ^= 0x1021
    return reg


def cobs_encode(data: bytes) -> bytes:
    out = bytearray()
    segments = data.split(b"\x00")
    for index, segment in enumerate(segments):
        last = index == len(segments) - 1
        full_blocks = 0
        while len(segment) >= 254:
            out.append(0xFF)
            out += segment[:254]
            segment = segment[254:]
            full_blocks += 1
        if last and not segment and full_blocks:
            # The data ended exactly at the end of a full block.
            break
        out.append(len(segment) + 1)
        out += segment
    if 0 in out:
        raise AssertionError("COBS output contains a zero")
    return bytes(out)


def frame(frame_type: int, seq: int, payload: bytes) -> bytes:
    body = struct.pack("<BBH", PROTO_VERSION, frame_type, seq) + payload
    return body + struct.pack("<H", crc16_ccitt_false(body))


def reference_frames():
    return [
        (
            "status",
            "STATUS seq=0x1234 uptime_ms=0x01020304 inputs=0x05 flags=0x02 led_state=2",
            frame(0x01, 0x1234, struct.pack("<IBBBB", 0x01020304, 0x05, 0x02, 0x02, 0x00)),
        ),
        (
            "status_zeros",
            "STATUS seq=0 uptime_ms=0 inputs=0 flags=0 led_state=0",
            frame(0x01, 0x0000, struct.pack("<IBBBB", 0, 0, 0, 0, 0)),
        ),
        (
            "event",
            "EVENT seq=0xFFFF uptime_ms=0xFFFFFFFE event_code=0x03 inputs=0x02 flags=0x01",
            frame(0x02, 0xFFFF, struct.pack("<IBBBB", 0xFFFFFFFE, 0x03, 0x02, 0x01, 0x00)),
        ),
        (
            "hello",
            "HELLO seq=0 fw=0.1.0 hw_rev=2 device_serial=0x89ABCDEF",
            frame(0x03, 0x0000, struct.pack("<BBBBI", 0, 1, 0, 2, 0x89ABCDEF)),
        ),
        (
            "event_boot",
            "EVENT seq=1 uptime_ms=0 event_code=0x07 (boot) inputs=0x02 flags=0x02",
            frame(0x02, 0x0001, struct.pack("<IBBBB", 0, 0x07, 0x02, 0x02, 0x00)),
        ),
        (
            "event_boot_wdt",
            "EVENT seq=1 uptime_ms=0 event_code=0x07 (boot) inputs=0x02 flags=0x03",
            frame(0x02, 0x0001, struct.pack("<IBBBB", 0, 0x07, 0x02, 0x03, 0x00)),
        ),
        (
            "host_heartbeat",
            "HOST_HEARTBEAT seq=0x00FF host_state=1",
            frame(0x10, 0x00FF, struct.pack("<BB", 0x01, 0x00)),
        ),
        (
            "hello_req",
            "HELLO_REQ seq=0x0100",
            frame(0x11, 0x0100, b""),
        ),
    ]


def c_array(name: str, data: bytes) -> str:
    body = ", ".join("0x%02X" % b for b in data)
    return "static const uint8_t %s[%d] = {%s};" % (name, len(data), body)


def main(argv):
    as_c = "--c" in argv[1:]
    check = crc16_ccitt_false(b"123456789")
    print("%s CRC-16/CCITT-FALSE(\"123456789\") = 0x%04X %s"
          % ("/*" if as_c else "#", check, "*/" if as_c else ""))
    for name, description, raw in reference_frames():
        wire = cobs_encode(raw) + b"\x00"
        if as_c:
            print("/* %s */" % description)
            print(c_array("ref_%s_raw" % name, raw))
            print(c_array("ref_%s_wire" % name, wire))
        else:
            print("# %s" % description)
            print("raw : %s" % raw.hex(" "))
            print("wire: %s" % wire.hex(" "))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
