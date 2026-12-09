#!/usr/bin/env python3
"""Converts the shared contract vectors (JSON) into a C header.

Input (directory given with --vectors-dir):
    crc16-ccitt-false.json, cobs.json, pedal-frames.json

Output (--output): a C99 header with the vectors as constant tables, used by
tests/test_shared_vectors.c.

Only the Python standard library is used. The script is strict: a missing
key, an unknown name or malformed data aborts with an error instead of
producing a header with fewer vectors, so a change in the format of the
contract cannot turn into a test that passes without checking anything.
"""

import argparse
import json
import os
import sys

REJECT_NAMES = [
    "overflow",
    "cobs_error",
    "too_short",
    "crc_mismatch",
    "unknown_version",
    "unknown_type",
    "bad_length",
    "invalid_field",
]
COUNTER_NAMES = [
    "cobs_errors",
    "length_errors",
    "crc_errors",
    "version_errors",
    "type_errors",
    "field_errors",
]
COBS_ERROR_NAMES = ["empty", "zero_in_data", "truncated_block"]
FRAME_TYPE_NAMES = ["STATUS", "EVENT", "HELLO", "HOST_HEARTBEAT", "HELLO_REQ"]
DIRECTIONS = {"node_to_host": "SV_NODE_TO_HOST", "host_to_node": "SV_HOST_TO_NODE"}
RECEIVERS = {"host": "SV_RECEIVER_HOST", "node": "SV_RECEIVER_NODE"}
# Numeric fields of the frames (absent ones are emitted as 0).
U8_FIELDS = [
    "inputs",
    "flags",
    "led_state",
    "event_code",
    "fw_major",
    "fw_minor",
    "fw_patch",
    "hw_rev",
    "host_state",
    "reserved",
]
U32_FIELDS = ["uptime_ms", "device_serial"]
# Decoded bits (emitted as 1, 0, or -1 when the vector does not give them).
BOOL_FIELDS = [
    "clutch_pressed",
    "stop_asserted",
    "aux_pressed",
    "watchdog_reset",
    "host_timeout",
]


class VectorError(Exception):
    pass


def need(obj, key, where):
    if not isinstance(obj, dict) or key not in obj:
        raise VectorError("%s: missing key '%s'" % (where, key))
    return obj[key]


def need_int(obj, key, where, lo, hi):
    value = need(obj, key, where)
    if isinstance(value, bool) or not isinstance(value, int) or not lo <= value <= hi:
        raise VectorError("%s: '%s' must be an integer in %d..%d" % (where, key, lo, hi))
    return value


def need_hex(obj, key, where):
    value = need(obj, key, where)
    if not isinstance(value, str):
        raise VectorError("%s: '%s' must be a hex string" % (where, key))
    try:
        return bytes.fromhex(value)
    except ValueError:
        raise VectorError("%s: '%s' is not valid hex" % (where, key))


def need_name(obj, where):
    value = need(obj, "name", where)
    if not isinstance(value, str) or not value:
        raise VectorError("%s: 'name' must be a non-empty string" % where)
    for ch in value:
        if not (ch.isalnum() or ch in "_-. "):
            raise VectorError("%s: unexpected character in name %r" % (where, value))
    return value


def need_choice(obj, key, where, choices):
    value = need(obj, key, where)
    if value not in choices:
        raise VectorError("%s: '%s' is %r, expected one of %s" % (where, key, value, sorted(choices)))
    return value


def parse_number(text, where):
    if isinstance(text, bool):
        raise VectorError("%s: expected a number" % where)
    if isinstance(text, int):
        return text
    if isinstance(text, str):
        try:
            return int(text, 0)
        except ValueError:
            pass
    raise VectorError("%s: expected a number, got %r" % (where, text))


class Emitter:
    def __init__(self):
        self.lines = []
        self.blob_count = 0

    def line(self, text=""):
        self.lines.append(text)

    def blob(self, data):
        """Emits a byte array and returns (identifier, length)."""
        if len(data) == 0:
            return "sv_no_bytes", 0
        ident = "sv_blob_%d" % self.blob_count
        self.blob_count += 1
        self.line("static const uint8_t %s[%d] = {" % (ident, len(data)))
        for start in range(0, len(data), 16):
            chunk = data[start : start + 16]
            self.line("    " + " ".join("0x%02X," % b for b in chunk))
        self.line("};")
        return ident, len(data)


def reject_id(name):
    return "SV_REJECT_" + name.upper()


def counter_id(name):
    return "SV_COUNTER_" + name.upper()


def emit_crc(em, doc):
    where = "crc16-ccitt-false.json"
    algorithm = need(doc, "algorithm", where)
    poly = parse_number(need(algorithm, "poly", where), where + " algorithm.poly")
    init = parse_number(need(algorithm, "init", where), where + " algorithm.init")
    xorout = parse_number(need(algorithm, "xorout", where), where + " algorithm.xorout")
    check = parse_number(need(algorithm, "check", where), where + " algorithm.check")
    check_input = need(algorithm, "check_input_ascii", where)
    if need(algorithm, "refin", where) is not False or need(algorithm, "refout", where) is not False:
        raise VectorError(where + ": refin/refout are expected to be false")
    if need(algorithm, "width", where) != 16:
        raise VectorError(where + ": width is expected to be 16")
    if not isinstance(check_input, str) or not check_input.isalnum():
        raise VectorError(where + ": unexpected check_input_ascii")

    vectors = need(doc, "vectors", where)
    if not isinstance(vectors, list) or not vectors:
        raise VectorError(where + ": 'vectors' must be a non-empty list")
    rows = []
    for index, vec in enumerate(vectors):
        vwhere = "%s vectors[%d]" % (where, index)
        name = need_name(vec, vwhere)
        data = need_hex(vec, "input_hex", vwhere)
        if need_int(vec, "length", vwhere, 0, 1 << 20) != len(data):
            raise VectorError(vwhere + ": 'length' does not match input_hex")
        crc = need_int(vec, "crc", vwhere, 0, 0xFFFF)
        le = need_hex(vec, "crc_le_bytes_hex", vwhere)
        if len(le) != 2:
            raise VectorError(vwhere + ": crc_le_bytes_hex must be 2 bytes")
        ident, length = em.blob(data)
        rows.append('    {"%s", %s, %du, 0x%04Xu, {0x%02Xu, 0x%02Xu}},' % (name, ident, length, crc, le[0], le[1]))

    em.line()
    em.line("#define SV_CRC_POLY 0x%04Xu" % poly)
    em.line("#define SV_CRC_INIT 0x%04Xu" % init)
    em.line("#define SV_CRC_XOROUT 0x%04Xu" % xorout)
    em.line("#define SV_CRC_CHECK 0x%04Xu" % check)
    em.line('static const char sv_crc_check_input[] = "%s";' % check_input)
    em.line("static const sv_crc_t sv_crc[] = {")
    for row in rows:
        em.line(row)
    em.line("};")
    em.line("#define SV_CRC_COUNT %du" % len(rows))


def emit_cobs(em, doc):
    where = "cobs.json"
    vectors = need(doc, "vectors", where)
    also = need(doc, "decode_also_accepts", where)
    errors = need(doc, "decode_errors", where)
    for key, value in (("vectors", vectors), ("decode_also_accepts", also), ("decode_errors", errors)):
        if not isinstance(value, list) or not value:
            raise VectorError("%s: '%s' must be a non-empty list" % (where, key))

    rows = []
    for index, vec in enumerate(vectors):
        vwhere = "%s vectors[%d]" % (where, index)
        name = need_name(vec, vwhere)
        decoded = need_hex(vec, "decoded_hex", vwhere)
        encoded = need_hex(vec, "encoded_hex", vwhere)
        framed = need_hex(vec, "framed_hex", vwhere)
        if need_int(vec, "decoded_length", vwhere, 0, 1 << 20) != len(decoded):
            raise VectorError(vwhere + ": 'decoded_length' does not match decoded_hex")
        if need_int(vec, "encoded_length", vwhere, 0, 1 << 20) != len(encoded):
            raise VectorError(vwhere + ": 'encoded_length' does not match encoded_hex")
        d_id, d_len = em.blob(decoded)
        e_id, e_len = em.blob(encoded)
        f_id, f_len = em.blob(framed)
        rows.append('    {"%s", %s, %du, %s, %du, %s, %du},' % (name, d_id, d_len, e_id, e_len, f_id, f_len))
    also_rows = []
    for index, vec in enumerate(also):
        vwhere = "%s decode_also_accepts[%d]" % (where, index)
        name = need_name(vec, vwhere)
        d_id, d_len = em.blob(need_hex(vec, "decoded_hex", vwhere))
        e_id, e_len = em.blob(need_hex(vec, "encoded_hex", vwhere))
        also_rows.append('    {"%s", %s, %du, %s, %du, sv_no_bytes, 0u},' % (name, d_id, d_len, e_id, e_len))
    error_rows = []
    for index, vec in enumerate(errors):
        vwhere = "%s decode_errors[%d]" % (where, index)
        name = need_name(vec, vwhere)
        error = need_choice(vec, "error", vwhere, COBS_ERROR_NAMES)
        e_id, e_len = em.blob(need_hex(vec, "encoded_hex", vwhere))
        error_rows.append('    {"%s", %s, %du, SV_COBS_ERROR_%s},' % (name, e_id, e_len, error.upper()))

    em.line()
    em.line("static const sv_cobs_t sv_cobs[] = {")
    for row in rows:
        em.line(row)
    em.line("};")
    em.line("#define SV_COBS_COUNT %du" % len(rows))
    em.line("static const sv_cobs_t sv_cobs_also_accepts[] = {")
    for row in also_rows:
        em.line(row)
    em.line("};")
    em.line("#define SV_COBS_ALSO_ACCEPTS_COUNT %du" % len(also_rows))
    em.line("static const sv_cobs_error_t sv_cobs_errors[] = {")
    for row in error_rows:
        em.line(row)
    em.line("};")
    em.line("#define SV_COBS_ERRORS_COUNT %du" % len(error_rows))


def emit_pedal(em, doc):
    where = "pedal-frames.json"
    protocol = need(doc, "protocol", where)
    proto_version = need_int(protocol, "proto_version", where + " protocol", 0, 255)
    max_encoded = need_int(protocol, "max_encoded_frame", where + " protocol", 1, 65535)

    frame_types = need(protocol, "frame_types", where + " protocol")
    if not isinstance(frame_types, dict) or sorted(frame_types) != sorted(FRAME_TYPE_NAMES):
        raise VectorError(where + ": protocol.frame_types does not list exactly %s" % FRAME_TYPE_NAMES)
    type_rows = []
    for name in FRAME_TYPE_NAMES:
        twhere = "%s protocol.frame_types.%s" % (where, name)
        entry = frame_types[name]
        type_rows.append(
            '    {"%s", %du, %du, %du},'
            % (
                name,
                need_int(entry, "code", twhere, 0, 255),
                need_int(entry, "payload_length", twhere, 0, 255),
                need_int(entry, "raw_length", twhere, 0, 255),
            )
        )

    check_order = need(protocol, "check_order", where + " protocol")
    if not isinstance(check_order, list) or sorted(check_order) != sorted(REJECT_NAMES):
        raise VectorError(where + ": protocol.check_order does not list exactly %s" % REJECT_NAMES)
    reject_counter = need(protocol, "reject_counter", where + " protocol")
    if not isinstance(reject_counter, dict) or sorted(reject_counter) != sorted(REJECT_NAMES):
        raise VectorError(where + ": protocol.reject_counter does not cover exactly %s" % REJECT_NAMES)
    for reason, counter in reject_counter.items():
        if counter not in COUNTER_NAMES:
            raise VectorError(where + ": unknown counter %r for reject %r" % (counter, reason))

    # Valid frames.
    valid = need(doc, "valid", where)
    if not isinstance(valid, list) or not valid:
        raise VectorError(where + ": 'valid' must be a non-empty list")
    valid_rows = []
    valid_index = {}
    for index, vec in enumerate(valid):
        vwhere = "%s valid[%d]" % (where, index)
        name = need_name(vec, vwhere)
        if name in valid_index:
            raise VectorError(vwhere + ": duplicated name %r" % name)
        valid_index[name] = index
        direction = need_choice(vec, "direction", vwhere, DIRECTIONS)
        frame_type = need_int(vec, "frame_type", vwhere, 0, 255)
        seq = need_int(vec, "seq", vwhere, 0, 0xFFFF)
        crc = need_int(vec, "crc", vwhere, 0, 0xFFFF)
        raw = need_hex(vec, "raw_hex", vwhere)
        wire = need_hex(vec, "wire_hex", vwhere)
        payload = need_hex(vec, "payload_hex", vwhere)
        if need_int(vec, "raw_length", vwhere, 0, 255) != len(raw):
            raise VectorError(vwhere + ": 'raw_length' does not match raw_hex")
        fields = need(vec, "fields", vwhere)
        if not isinstance(fields, dict):
            raise VectorError(vwhere + ": 'fields' must be an object")
        for key, value in fields.items():
            known = key in U8_FIELDS or key in U32_FIELDS or key in BOOL_FIELDS or key.endswith("_name")
            if not known:
                raise VectorError(vwhere + ": unknown field %r" % key)
            if key in BOOL_FIELDS and not isinstance(value, bool):
                raise VectorError(vwhere + ": field %r must be true or false" % key)
        u8 = [need_int(fields, key, vwhere, 0, 255) if key in fields else 0 for key in U8_FIELDS]
        u32 = [need_int(fields, key, vwhere, 0, 0xFFFFFFFF) if key in fields else 0 for key in U32_FIELDS]
        bools = [(1 if fields[key] else 0) if key in fields else -1 for key in BOOL_FIELDS]
        r_id, r_len = em.blob(raw)
        w_id, w_len = em.blob(wire)
        p_id, p_len = em.blob(payload)
        valid_rows.append(
            '    {"%s", %s, %du, %du, 0x%04Xu, %s, %du, %s, %du, %s, %du, %s, %s, %s},'
            % (
                name,
                DIRECTIONS[direction],
                frame_type,
                seq,
                crc,
                r_id,
                r_len,
                w_id,
                w_len,
                p_id,
                p_len,
                ", ".join("%du" % value for value in u32),
                ", ".join("%du" % value for value in u8),
                ", ".join("%d" % value for value in bools),
            )
        )

    # Invalid frames.
    invalid = need(doc, "invalid", where)
    if not isinstance(invalid, list) or not invalid:
        raise VectorError(where + ": 'invalid' must be a non-empty list")
    invalid_rows = []
    for index, vec in enumerate(invalid):
        vwhere = "%s invalid[%d]" % (where, index)
        name = need_name(vec, vwhere)
        receiver = need_choice(vec, "receiver", vwhere, RECEIVERS)
        reason = need_choice(vec, "expected_reject", vwhere, REJECT_NAMES)
        counter = need_choice(vec, "counter", vwhere, COUNTER_NAMES)
        wire = need_hex(vec, "wire_hex", vwhere)
        if len(wire) == 0 or wire[-1] != 0 or 0 in wire[:-1]:
            raise VectorError(vwhere + ": wire_hex must hold exactly one frame ending in 0x00")
        decoded = need_hex(vec, "decoded_hex", vwhere) if vec.get("decoded_hex") is not None else None
        w_id, w_len = em.blob(wire)
        if decoded is None:
            d_id, d_len, has_decoded = "sv_no_bytes", 0, 0
        else:
            d_id, d_len = em.blob(decoded)
            has_decoded = 1
        invalid_rows.append(
            '    {"%s", %s, %s, %du, %s, %s, %d, %s, %du},'
            % (name, RECEIVERS[receiver], w_id, w_len, reject_id(reason), counter_id(counter), has_decoded, d_id, d_len)
        )

    # Byte streams.
    streams = need(doc, "streams", where)
    if not isinstance(streams, list) or not streams:
        raise VectorError(where + ": 'streams' must be a non-empty list")
    stream_rows = []
    for index, vec in enumerate(streams):
        vwhere = "%s streams[%d]" % (where, index)
        name = need_name(vec, vwhere)
        receiver = need_choice(vec, "receiver", vwhere, RECEIVERS)
        data = need_hex(vec, "bytes_hex", vwhere)
        expected = need(vec, "expected", vwhere)
        if not isinstance(expected, list):
            raise VectorError(vwhere + ": 'expected' must be a list")
        ident = "sv_stream_expected_%d" % index
        em.line("static const sv_stream_result_t %s[%d] = {" % (ident, max(len(expected), 1)))
        if not expected:
            em.line("    {0, 0u, SV_REJECT_OVERFLOW},")
        for eindex, item in enumerate(expected):
            ewhere = "%s expected[%d]" % (vwhere, eindex)
            result = need_choice(item, "result", ewhere, ["frame", "reject"])
            if result == "frame":
                ref = need(item, "name", ewhere)
                if ref not in valid_index:
                    raise VectorError(ewhere + ": refers to unknown valid frame %r" % ref)
                em.line("    {1, %du, SV_REJECT_OVERFLOW}," % valid_index[ref])
            else:
                reason = need_choice(item, "reason", ewhere, REJECT_NAMES)
                em.line("    {0, 0u, %s}," % reject_id(reason))
        em.line("};")
        b_id, b_len = em.blob(data)
        stream_rows.append('    {"%s", %s, %s, %du, %s, %du},' % (name, RECEIVERS[receiver], b_id, b_len, ident, len(expected)))

    # Host-side sections: only counted (the firmware has nothing to check).
    seq_tracking = need(doc, "seq_tracking", where)
    uptime_elapsed = need(doc, "uptime_elapsed", where)
    if not isinstance(seq_tracking, list) or not isinstance(uptime_elapsed, list):
        raise VectorError(where + ": 'seq_tracking' and 'uptime_elapsed' must be lists")

    em.line()
    em.line("#define SV_PEDAL_PROTO_VERSION %du" % proto_version)
    em.line("#define SV_PEDAL_MAX_ENCODED_FRAME %du" % max_encoded)
    em.line("static const sv_frame_type_t sv_frame_types[] = {")
    for row in type_rows:
        em.line(row)
    em.line("};")
    em.line("#define SV_FRAME_TYPE_COUNT %du" % len(type_rows))
    em.line("static const sv_reject_t sv_check_order[] = {")
    em.line("    " + " ".join(reject_id(name) + "," for name in check_order))
    em.line("};")
    em.line("#define SV_CHECK_ORDER_COUNT %du" % len(check_order))
    em.line("static const sv_reject_counter_t sv_reject_counters[] = {")
    for reason in REJECT_NAMES:
        em.line("    {%s, %s}," % (reject_id(reason), counter_id(reject_counter[reason])))
    em.line("};")
    em.line("#define SV_REJECT_COUNTER_COUNT %du" % len(REJECT_NAMES))
    em.line("static const sv_valid_t sv_valid[] = {")
    for row in valid_rows:
        em.line(row)
    em.line("};")
    em.line("#define SV_VALID_COUNT %du" % len(valid_rows))
    em.line("static const sv_invalid_t sv_invalid[] = {")
    for row in invalid_rows:
        em.line(row)
    em.line("};")
    em.line("#define SV_INVALID_COUNT %du" % len(invalid_rows))
    em.line("static const sv_stream_t sv_streams[] = {")
    for row in stream_rows:
        em.line(row)
    em.line("};")
    em.line("#define SV_STREAM_COUNT %du" % len(stream_rows))
    em.line("#define SV_HOST_ONLY_SEQ_TRACKING_COUNT %du" % len(seq_tracking))
    em.line("#define SV_HOST_ONLY_UPTIME_ELAPSED_COUNT %du" % len(uptime_elapsed))


PROLOGUE = """\
/*
 * Generated by tools/gen_vectors_header.py from the shared contract vectors.
 * Do not edit: regenerate instead.
 */
#ifndef PN_SHARED_VECTORS_H
#define PN_SHARED_VECTORS_H

#include <stddef.h>
#include <stdint.h>

typedef enum {
    SV_REJECT_OVERFLOW,
    SV_REJECT_COBS_ERROR,
    SV_REJECT_TOO_SHORT,
    SV_REJECT_CRC_MISMATCH,
    SV_REJECT_UNKNOWN_VERSION,
    SV_REJECT_UNKNOWN_TYPE,
    SV_REJECT_BAD_LENGTH,
    SV_REJECT_INVALID_FIELD
} sv_reject_t;

typedef enum {
    SV_COUNTER_COBS_ERRORS,
    SV_COUNTER_LENGTH_ERRORS,
    SV_COUNTER_CRC_ERRORS,
    SV_COUNTER_VERSION_ERRORS,
    SV_COUNTER_TYPE_ERRORS,
    SV_COUNTER_FIELD_ERRORS
} sv_counter_t;

typedef enum {
    SV_COBS_ERROR_EMPTY,
    SV_COBS_ERROR_ZERO_IN_DATA,
    SV_COBS_ERROR_TRUNCATED_BLOCK
} sv_cobs_error_kind_t;

typedef enum { SV_NODE_TO_HOST, SV_HOST_TO_NODE } sv_direction_t;
typedef enum { SV_RECEIVER_HOST, SV_RECEIVER_NODE } sv_receiver_t;

typedef struct {
    const char *name;
    const uint8_t *input;
    size_t input_len;
    uint16_t crc;
    uint8_t crc_le[2];
} sv_crc_t;

typedef struct {
    const char *name;
    const uint8_t *decoded;
    size_t decoded_len;
    const uint8_t *encoded;
    size_t encoded_len;
    const uint8_t *framed;
    size_t framed_len;
} sv_cobs_t;

typedef struct {
    const char *name;
    const uint8_t *encoded;
    size_t encoded_len;
    sv_cobs_error_kind_t error;
} sv_cobs_error_t;

typedef struct {
    const char *name;
    unsigned code;
    unsigned payload_length;
    unsigned raw_length;
} sv_frame_type_t;

typedef struct {
    sv_reject_t reject;
    sv_counter_t counter;
} sv_reject_counter_t;

typedef struct {
    const char *name;
    sv_direction_t direction;
    unsigned frame_type;
    unsigned seq;
    uint16_t crc;
    const uint8_t *raw;
    size_t raw_len;
    const uint8_t *wire;
    size_t wire_len;
    const uint8_t *payload;
    size_t payload_len;
    /* Numeric fields; 0 when the frame type does not have the field. */
"""

PROLOGUE_END = """\
} sv_valid_t;

typedef struct {
    const char *name;
    sv_receiver_t receiver;
    const uint8_t *wire;
    size_t wire_len;
    sv_reject_t expected_reject;
    sv_counter_t counter;
    int has_decoded;
    const uint8_t *decoded;
    size_t decoded_len;
} sv_invalid_t;

typedef struct {
    int is_frame;       /* 1: a valid frame; 0: a reject */
    size_t valid_index; /* index in sv_valid when is_frame */
    sv_reject_t reject; /* reason when not is_frame */
} sv_stream_result_t;

typedef struct {
    const char *name;
    sv_receiver_t receiver;
    const uint8_t *bytes;
    size_t bytes_len;
    const sv_stream_result_t *expected;
    size_t expected_count;
} sv_stream_t;

static const uint8_t sv_no_bytes[1] = {0};
"""


def generate(vectors_dir):
    docs = {}
    for name in ("crc16-ccitt-false.json", "cobs.json", "pedal-frames.json"):
        path = os.path.join(vectors_dir, name)
        try:
            with open(path, "r", encoding="utf-8") as handle:
                docs[name] = json.load(handle)
        except (OSError, ValueError) as exc:
            raise VectorError("%s: cannot read: %s" % (path, exc))

    em = Emitter()
    for text in PROLOGUE.splitlines():
        em.line(text)
    for key in U32_FIELDS:
        em.line("    uint32_t %s;" % key)
    for key in U8_FIELDS:
        em.line("    uint8_t %s;" % key)
    em.line("    /* Decoded bits: 1, 0, or -1 when the vector does not give them. */")
    for key in BOOL_FIELDS:
        em.line("    int %s;" % key)
    for text in PROLOGUE_END.splitlines():
        em.line(text)
    emit_crc(em, docs["crc16-ccitt-false.json"])
    emit_cobs(em, docs["cobs.json"])
    emit_pedal(em, docs["pedal-frames.json"])
    em.line()
    em.line("#endif /* PN_SHARED_VECTORS_H */")
    return "\n".join(em.lines) + "\n"


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--vectors-dir", required=True, help="directory with the JSON vector files")
    parser.add_argument("--output", required=True, help="C header to write")
    args = parser.parse_args(argv)
    try:
        text = generate(args.vectors_dir)
    except VectorError as exc:
        sys.stderr.write("gen_vectors_header.py: error: %s\n" % exc)
        return 1
    tmp_path = args.output + ".tmp"
    with open(tmp_path, "w", encoding="ascii", newline="\n") as handle:
        handle.write(text)
    os.replace(tmp_path, args.output)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
