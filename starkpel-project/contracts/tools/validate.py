#!/usr/bin/env python3
"""Validate the STARKPEL contracts: schemas, examples and test vectors.

Checks performed (exit code 1 if any of them fails):

  1. schemas   every jsonschema/*.schema.json is a valid Draft 2020-12 schema, has the expected
               URN $id, only has references that resolve, and is strict (closed objects).
  2. examples  every examples/valid/<schema>/*.json validates; every examples/invalid/<schema>/*.json
               fails, and fails for the reason recorded in expectations.json; every schema has at
               least two valid and two invalid examples; every invalid example is listed in README.md.
  3. vectors   every file in vectors/ is recomputed with the reference implementations in this
               file, which are written independently from tools/gen_vectors.py (bitwise CRC,
               byte-by-byte COBS, streaming frame receiver, forward kinematics of the hand model,
               Edwards-curve arithmetic for the small-order public keys).
  4. signatures the Ed25519 test signatures verify with the public test key, the must-fail
               cases fail, and the strict base64url decoder rejects the non-canonical forms.
  5. hash chain the session-log verifier of specs/session-log.md section 7 is run on the vector
               log, on its truncated and tampered variants and on every file of 'cases'; the
               whole result (verdict, reason, line, counts) must match, field by field.
  6. generators tools/gen_vectors.py --check and tools/gen_examples.py --check report no difference.

Usage:  validate.py [--skip-generators] [-v]
"""
from __future__ import annotations

import argparse
import base64
import binascii
import hashlib
import json
import math
import pathlib
import re
import struct
import subprocess
import sys

from jsonschema import Draft202012Validator
from referencing import Registry, Resource

ROOT = pathlib.Path(__file__).resolve().parent.parent
SCHEMAS = ROOT / "jsonschema"
EXAMPLES = ROOT / "examples"
VECTORS = ROOT / "vectors"
URN = "urn:starkpel:contracts:v1:"
CHECK_STRING_CRC = 0x29B1


class Report:
    def __init__(self, verbose: bool) -> None:
        self.verbose = verbose
        self.sections: list[tuple[str, int, int]] = []
        self.failures: list[str] = []
        self.notes: list[str] = []
        self._name = ""
        self._ok = 0
        self._bad = 0

    def start(self, name: str) -> None:
        self._name, self._ok, self._bad = name, 0, 0

    def check(self, condition: bool, label: str) -> bool:
        if condition:
            self._ok += 1
            if self.verbose:
                print(f"  ok    {label}")
        else:
            self._bad += 1
            self.failures.append(f"[{self._name}] {label}")
            print(f"  FAIL  [{self._name}] {label}")
        return bool(condition)

    def end(self) -> None:
        self.sections.append((self._name, self._ok, self._bad))


# --------------------------------------------------------------------------------------
# Reference implementations (independent from gen_vectors.py)
# --------------------------------------------------------------------------------------


def crc16_bitwise(data: bytes) -> int:
    """CRC-16/CCITT-FALSE, one bit at a time."""
    reg = 0xFFFF
    for byte in data:
        reg ^= byte << 8
        for _ in range(8):
            if reg & 0x8000:
                reg = ((reg << 1) ^ 0x1021) & 0xFFFF
            else:
                reg = (reg << 1) & 0xFFFF
    return reg


def crc16_stdlib(data: bytes) -> int:
    """Same CRC through the standard library (binascii.crc_hqx is CRC-CCITT with a caller-given initial value)."""
    return binascii.crc_hqx(data, 0xFFFF)


def splitmix64_stream(seed: int, n: int) -> bytes:
    mask = 0xFFFFFFFFFFFFFFFF
    out = bytearray()
    x = seed & mask
    while len(out) < n:
        x = (x + 0x9E3779B97F4A7C15) & mask
        z = x
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & mask
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & mask
        z = z ^ (z >> 31)
        for shift in range(0, 64, 8):
            out.append((z >> shift) & 0xFF)
    return bytes(out[:n])


def cobs_encode_bytewise(data: bytes) -> bytes:
    """Canonical COBS encoder that walks the input one byte at a time."""
    out = bytearray([0])
    code_index = 0
    code = 1
    pending_block = True  # a code byte is reserved at code_index and still open
    for position, byte in enumerate(data):
        if not pending_block:
            code_index = len(out)
            out.append(0)
            code = 1
            pending_block = True
        if byte == 0:
            out[code_index] = code
            code_index = len(out)
            out.append(0)
            code = 1
        else:
            out.append(byte)
            code += 1
            if code == 0xFF:
                out[code_index] = code
                pending_block = False
                if position == len(data) - 1:
                    return bytes(out)  # ended exactly on a full block: no trailing code
    if pending_block:
        out[code_index] = code
    return bytes(out)


class CobsError(Exception):
    pass


def cobs_decode_bytewise(encoded: bytes) -> bytes:
    if len(encoded) == 0:
        raise CobsError("empty")
    out = bytearray()
    index = 0
    while index < len(encoded):
        code = encoded[index]
        if code == 0:
            raise CobsError("zero_in_data")
        index += 1
        for _ in range(code - 1):
            if index >= len(encoded):
                raise CobsError("truncated_block")
            if encoded[index] == 0:
                raise CobsError("zero_in_data")
            out.append(encoded[index])
            index += 1
        if code != 0xFF and index < len(encoded):
            out.append(0)
    return bytes(out)


# Peripheral protocol constants, restated from specs/pedal-protocol.md.
PEDAL_PAYLOAD = {0x01: 8, 0x02: 8, 0x03: 8, 0x10: 2, 0x11: 0}
PEDAL_ACCEPTS = {"host": {0x01, 0x02, 0x03}, "node": {0x10, 0x11}}
PEDAL_COUNTER = {"overflow": "length_errors", "cobs_error": "cobs_errors", "too_short": "length_errors",
                 "crc_mismatch": "crc_errors", "unknown_version": "version_errors", "unknown_type": "type_errors",
                 "bad_length": "length_errors", "invalid_field": "field_errors"}
PEDAL_RX_LIMIT = 32


def pedal_check_decoded(raw: bytes, receiver: str) -> str | None:
    """Checks 3..8 of the receive procedure. Returns the reject reason or None."""
    if len(raw) < 6:
        return "too_short"
    stored = raw[-2] | (raw[-1] << 8)
    if crc16_bitwise(raw[:-2]) != stored:
        return "crc_mismatch"
    if raw[0] != 0x01:
        return "unknown_version"
    frame_type = raw[1]
    if frame_type not in PEDAL_ACCEPTS[receiver]:
        return "unknown_type"
    payload = raw[4:-2]
    if len(payload) != PEDAL_PAYLOAD[frame_type]:
        return "bad_length"
    if frame_type == 0x01:
        if payload[4] & 0xF8 or payload[5] & 0xFC or payload[6] > 3 or payload[7] != 0:
            return "invalid_field"
    elif frame_type == 0x02:
        if not 1 <= payload[4] <= 7 or payload[5] & 0xF8 or payload[6] & 0xFC or payload[7] != 0:
            return "invalid_field"
    elif frame_type == 0x10:
        if payload[0] > 3 or payload[1] != 0:
            return "invalid_field"
    return None


def pedal_receive_stream(data: bytes, receiver: str) -> list[tuple[str, bytes | str]]:
    """Streaming receiver: one byte at a time, as a firmware or driver would do it."""
    results: list[tuple[str, bytes | str]] = []
    buffer = bytearray()
    overflow = False
    for byte in data:
        if byte == 0x00:
            if overflow:
                results.append(("reject", "overflow"))
            elif buffer:
                try:
                    raw = cobs_decode_bytewise(bytes(buffer))
                except CobsError:
                    results.append(("reject", "cobs_error"))
                else:
                    reason = pedal_check_decoded(raw, receiver)
                    results.append(("reject", reason) if reason else ("frame", raw))
            buffer.clear()
            overflow = False
        elif overflow:
            continue
        elif len(buffer) == PEDAL_RX_LIMIT:
            overflow = True
            buffer.clear()
        else:
            buffer.append(byte)
    return results


def pedal_build_raw(entry: dict) -> bytes:
    f = entry["fields"]
    body = bytearray([0x01, entry["frame_type"]]) + entry["seq"].to_bytes(2, "little")
    kind = entry["frame_type"]
    if kind == 0x01:
        body += f["uptime_ms"].to_bytes(4, "little") + bytes([f["inputs"], f["flags"], f["led_state"], f["reserved"]])
    elif kind == 0x02:
        body += f["uptime_ms"].to_bytes(4, "little") + bytes([f["event_code"], f["inputs"], f["flags"], f["reserved"]])
    elif kind == 0x03:
        body += bytes([f["fw_major"], f["fw_minor"], f["fw_patch"], f["hw_rev"]]) + f["device_serial"].to_bytes(4, "little")
    elif kind == 0x10:
        body += bytes([f["host_state"], f["reserved"]])
    crc = crc16_bitwise(bytes(body))
    return bytes(body) + bytes([crc & 0xFF, crc >> 8])


def ws_binary_classify(frame: bytes, particle_count: int | None) -> tuple[str, str | None]:
    """Client-side validation of a binary frame, in the order of specs/ws-protocol.md section 8."""
    if len(frame) < 24:
        return "discard", "truncated_header"
    if frame[0:4] != b"SPK1":
        return "discard", "bad_magic"
    msg_type = int.from_bytes(frame[4:6], "little")
    flags = int.from_bytes(frame[6:8], "little")
    count = int.from_bytes(frame[16:20], "little")
    payload = frame[24:]
    if flags != 0:
        return "discard", "nonzero_flags"
    if msg_type not in (1, 2):
        return "ignore", "unknown_msg_type"
    expected = count * (12 if msg_type == 1 else 4)
    if len(payload) != expected:
        return "discard", "length_mismatch"
    if msg_type == 2 and count % 3 != 0:
        return "discard", "count_not_multiple_of_3"
    if msg_type == 1:
        values = struct.unpack(f"<{count * 3}f", payload)
        if any(math.isnan(v) or math.isinf(v) for v in values):
            return "discard", "non_finite_position"
        if particle_count is not None and count != particle_count:
            return "discard", "count_mismatch"
    else:
        indices = struct.unpack(f"<{count}I", payload)
        if particle_count is not None and any(i >= particle_count for i in indices):
            return "discard", "index_out_of_range"
    return "accept", None


LOG_GENESIS = "0" * 64
LOG_MAX_LINE = 1_048_576
MAX_SAFE_INTEGER = (1 << 53) - 1


class _DuplicateKey(ValueError):
    pass


def _no_duplicates(pairs: list) -> dict:
    out: dict = {}
    for key, value in pairs:
        if key in out:
            raise _DuplicateKey(key)
        out[key] = value
    return out


def _no_constant(name: str):
    raise ValueError(f"{name} is not JSON")


def strict_json_loads(raw: bytes):
    """Strict JSON as required by the contracts: UTF-8 without BOM, no duplicate keys at any level, no NaN/Infinity.
    Raises ValueError (UnicodeDecodeError and json.JSONDecodeError are subclasses of it)."""
    text = raw.decode("utf-8")  # a leading BOM survives the decoding and is then rejected by json.loads(str)
    return json.loads(text, object_pairs_hook=_no_duplicates, parse_constant=_no_constant)


def _is_plain_integer(value) -> bool:
    # json.loads yields int only for integer literals without fraction or exponent; bool is a subclass of int.
    return type(value) is int


def verify_log(data: bytes) -> dict:
    """Session-log verification of specs/session-log.md section 7. Checks run line by line in file order and, within a
    line, in the order of the specification; the first failing check decides the verdict and stops the verification."""
    result = {"verdict": None, "records": 0, "last_record_sha256": None, "truncated_tail_bytes": 0,
              "first_broken_seq": None, "line": None, "reason": None, "hashes": [], "kinds": [], "parsed": []}

    def invalid(reason: str, line: int | None) -> dict:
        result.update(verdict="invalid", reason=reason, line=line)
        return result

    if len(data) == 0:
        return invalid("empty_file", None)
    parts = data.split(b"\n")
    tail = parts.pop()  # bytes after the last line feed (empty when the file ends with LF): never part of the chain
    result["truncated_tail_bytes"] = len(tail)
    if not parts:
        return invalid("no_complete_record", None)
    prev = LOG_GENESIS
    last_t = 0
    ended = False
    for n, line in enumerate(parts):
        if ended:
            return invalid("record_after_session_end", n)
        if len(line) > LOG_MAX_LINE:
            return invalid("line_too_long", n)
        try:
            record = strict_json_loads(line)
        except ValueError:
            return invalid("not_json", n)
        if not isinstance(record, dict):
            return invalid("not_json", n)
        if not _is_plain_integer(record.get("seq")) or record["seq"] != n:
            return invalid("seq", n)
        t_ns = record.get("t_ns")
        if not _is_plain_integer(t_ns) or not 0 <= t_ns <= MAX_SAFE_INTEGER or t_ns < last_t:
            return invalid("t_ns", n)
        if n == 0 and record.get("kind") != "session_start":
            return invalid("first_not_session_start", n)
        if record.get("prev") != prev:
            result.update(verdict="broken", first_broken_seq=n)
            return result
        last_t = t_ns
        prev = hashlib.sha256(line).hexdigest()
        result["hashes"].append(prev)
        result["kinds"].append(record.get("kind"))
        result["parsed"].append(record)
        result["records"] = n + 1
        result["last_record_sha256"] = prev
        ended = record.get("kind") == "session_end"
    result["verdict"] = "complete" if ended and not tail else "incomplete"
    return result


_B64URL_ALPHABET = frozenset("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_")


def b64url_decode(text: str) -> bytes:
    """Strict decoder (specs/signed-documents.md, section 3): base64url alphabet only, no padding, canonical form.
    The permissive decoders of the standard library accept '=', '+', '/', stray characters and non-zero spare bits."""
    if not isinstance(text, str) or any(ch not in _B64URL_ALPHABET for ch in text):
        raise ValueError("not base64url: character outside A-Z a-z 0-9 - _")
    if len(text) % 4 == 1:
        raise ValueError("not base64url: impossible length")
    raw = base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))
    if base64.urlsafe_b64encode(raw).rstrip(b"=").decode("ascii") != text:
        raise ValueError("not canonical base64url: spare bits are not zero")
    return raw


def ed25519_verify(public_key: bytes, message: bytes, signature: bytes) -> bool:
    from cryptography.exceptions import InvalidSignature
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

    try:
        Ed25519PublicKey.from_public_bytes(public_key).verify(signature, message)
    except InvalidSignature:
        return False
    return True


# --------------------------------------------------------------------------------------
# 1. Schemas
# --------------------------------------------------------------------------------------


def load_schemas(rep: Report) -> tuple[dict, Registry]:
    rep.start("schemas")
    docs: dict[str, dict] = {}
    for path in sorted(SCHEMAS.glob("*.schema.json")):
        name = path.name[: -len(".schema.json")]
        try:
            doc = json.loads(path.read_text(encoding="utf-8"))
        except json.JSONDecodeError as exc:
            rep.check(False, f"{path.name}: not JSON ({exc})")
            continue
        try:
            Draft202012Validator.check_schema(doc)
            rep.check(True, f"{name}: valid Draft 2020-12 schema")
        except Exception as exc:  # jsonschema.SchemaError
            rep.check(False, f"{name}: invalid schema: {exc}")
        rep.check(doc.get("$schema") == "https://json-schema.org/draft/2020-12/schema", f"{name}: $schema is Draft 2020-12")
        rep.check(doc.get("$id") == URN + name, f"{name}: $id is {URN + name}")
        rep.check(isinstance(doc.get("description"), str) and len(doc["description"]) > 20, f"{name}: has a description")
        docs[name] = doc
    registry = Registry().with_resources([(URN + n, Resource.from_contents(d)) for n, d in docs.items()])

    def walk(node, base: str, path: tuple) -> None:
        if isinstance(node, dict):
            ref = node.get("$ref")
            if isinstance(ref, str):
                try:
                    registry.resolver(base).lookup(ref)
                    ok = True
                except Exception:
                    ok = False
                rep.check(ok, f"{base[len(URN):]}: $ref {ref} resolves (at /{'/'.join(map(str, path))})")
            in_condition = bool(path) and path[-1] in ("if", "contains", "not", "propertyNames")
            if node.get("type") == "object" and "properties" in node and not in_condition:
                rep.check("additionalProperties" in node and "required" in node,
                          f"{base[len(URN):]}: object at /{'/'.join(map(str, path))} declares additionalProperties and required")
            for key, value in node.items():
                if key in ("const", "enum", "default", "examples"):
                    continue
                walk(value, base, path + (key,))
        elif isinstance(node, list):
            for i, value in enumerate(node):
                walk(value, base, path + (i,))

    for name, doc in docs.items():
        walk(doc, URN + name, ())
    rep.end()
    return docs, registry


# --------------------------------------------------------------------------------------
# 2. Examples
# --------------------------------------------------------------------------------------


def validator_for(schema_name: str, file_name: str, docs: dict, registry: Registry) -> Draft202012Validator | None:
    """Validator for an example. Files under 'common' name the definition they exercise: <def>.<label>.json."""
    if schema_name not in docs:
        return None
    if schema_name == "common":
        definition = file_name.split(".", 1)[0]
        if definition not in docs["common"].get("$defs", {}):
            return None
        return Draft202012Validator({"$ref": f"{URN}common#/$defs/{definition}"}, registry=registry)
    return Draft202012Validator(docs[schema_name], registry=registry)


def leaf_errors(error):
    if error.context:
        for child in error.context:
            yield from leaf_errors(child)
    else:
        yield error


def pointer_of(error) -> str:
    return "".join("/" + str(p) for p in error.absolute_path)


def keyword_of(error) -> str:
    # A boolean `false` subschema has no keyword of its own: the library reports validator None,
    # at the object that holds the forbidden member. The expectations call that keyword "false".
    return error.validator if error.validator is not None else "false"


def _closest_on_segment(p, a, b):
    ab = [y - x for x, y in zip(a, b)]
    denom = sum(c * c for c in ab)
    t = 0.0 if denom == 0.0 else max(0.0, min(1.0, sum((x - y) * c for x, y, c in zip(p, a, ab)) / denom))
    return [x + t * c for x, c in zip(a, ab)]


def closest_point_on_landmark(p, geometry) -> list:
    """Closest point of a landmark geometry to p (specs/case-bundle.md, section 4). A sphere is solid: a point inside
    it is its own closest point."""
    if geometry["type"] == "point":
        return list(geometry["position"])
    if geometry["type"] == "sphere":
        d = math.dist(p, geometry["center"])
        if d <= geometry["radius_m"]:
            return list(p)
        return [c + (x - c) * geometry["radius_m"] / d for x, c in zip(p, geometry["center"])]
    points = geometry["points"]
    segments = list(zip(points, points[1:])) + ([(points[-1], points[0])] if geometry["closed"] else [])
    return min((_closest_on_segment(p, a, b) for a, b in segments), key=lambda q: math.dist(p, q))


def check_examples(rep: Report, docs: dict, registry: Registry) -> None:
    rep.start("examples")
    seen_valid = {name: 0 for name in docs}
    seen_invalid = {name: 0 for name in docs}
    for kind in ("valid", "invalid"):
        base = EXAMPLES / kind
        for directory in sorted(p for p in base.glob("*") if p.is_dir()):
            schema_name = directory.name
            if not rep.check(schema_name in docs, f"examples/{kind}/{schema_name}: a schema with this name exists"):
                continue
            expectations = {}
            readme_text = ""
            if kind == "invalid":
                exp_path = directory / "expectations.json"
                readme = directory / "README.md"
                if rep.check(exp_path.is_file(), f"invalid/{schema_name}: expectations.json exists"):
                    expectations = json.loads(exp_path.read_text(encoding="utf-8"))
                if rep.check(readme.is_file(), f"invalid/{schema_name}: README.md exists"):
                    readme_text = readme.read_text(encoding="utf-8")
            for path in sorted(directory.glob("*.json")):
                if path.name == "expectations.json":
                    continue
                label = f"{kind}/{schema_name}/{path.name}"
                try:
                    instance = json.loads(path.read_text(encoding="utf-8"))
                except json.JSONDecodeError as exc:
                    rep.check(False, f"{label}: not JSON ({exc})")
                    continue
                validator = validator_for(schema_name, path.name, docs, registry)
                if not rep.check(validator is not None, f"{label}: a validator can be selected"):
                    continue
                errors = list(validator.iter_errors(instance))
                if kind == "valid":
                    seen_valid[schema_name] += 1
                    detail = "; ".join(f"{pointer_of(e)}: {e.message[:120]}" for e in errors[:3])
                    rep.check(not errors, f"{label}: validates" + (f" -> {detail}" if errors else ""))
                else:
                    seen_invalid[schema_name] += 1
                    rep.check(bool(errors), f"{label}: is rejected")
                    expected = expectations.get(path.name)
                    if rep.check(expected is not None, f"{label}: has an entry in expectations.json"):
                        leaves = {(pointer_of(e), keyword_of(e)) for err in errors for e in leaf_errors(err)}
                        rep.check((expected["pointer"], expected["keyword"]) in leaves,
                                  f"{label}: violates '{expected['keyword']}' at '{expected['pointer']}'")
                    rep.check(path.name in readme_text, f"{label}: is described in README.md")
            if kind == "invalid":
                listed = set(expectations) - {p.name for p in directory.glob("*.json")}
                rep.check(not listed, f"invalid/{schema_name}: expectations.json has no entry without a file ({sorted(listed)})")
    for name in sorted(docs):
        rep.check(seen_valid[name] >= 2, f"{name}: at least 2 valid examples (found {seen_valid[name]})")
        rep.check(seen_invalid[name] >= 2, f"{name}: at least 2 invalid examples (found {seen_invalid[name]})")
    rep.end()

    rep.start("example-consistency")
    # Constraints that JSON Schema cannot express, checked on the valid examples (specs/case-bundle.md 7.A,
    # specs/ws-protocol.md 9) so that the examples do not teach a wrong shape.
    for path in sorted((EXAMPLES / "valid" / "case-manifest").glob("*.json")):
        manifest = json.loads(path.read_text(encoding="utf-8"))
        blobs = manifest["blobs"]
        named = set()
        for surface in manifest["anatomy"]["surfaces"]:
            named |= {surface["positions"], surface["indices"]}
            pos = blobs.get(surface["positions"], {})
            rep.check(pos.get("dtype") == "f32" and len(pos.get("shape", [])) == 3
                      and pos["shape"][0] == manifest["anatomy"]["cycle"]["phase_count"] and pos["shape"][2] == 3,
                      f"{path.name}: positions blob of surface {surface['id']} has shape [phase_count, n, 3]")
        region = manifest["sim_region"]
        if region:
            named |= {region["nodes"], region["tetrahedra"], region["fixed_nodes"]}
            rep.check(region["rest_phase_index"] < manifest["anatomy"]["cycle"]["phase_count"], f"{path.name}: rest_phase_index < phase_count")
            rep.check(manifest["procedure_template"]["rehearsal"]["recommended_phase_index"] == region["rest_phase_index"],
                      f"{path.name}: recommended_phase_index equals rest_phase_index")
        rep.check(named == set(blobs), f"{path.name}: blobs named in the manifest == entries of 'blobs'")
        for name, blob in blobs.items():
            rep.check(blob["path"] == f"blobs/{name}.bin", f"{path.name}: blob {name} path")
            rep.check(blob["byte_length"] == 4 * math.prod(blob["shape"]), f"{path.name}: blob {name} byte_length == 4 * prod(shape)")
    # Measurements: the value is the length of the segment between the two points, and a distance_to_landmark ends
    # at the closest point of the landmark geometry (specs/case-bundle.md, section 4).
    landmarks = {}
    phantom = EXAMPLES / "valid" / "case-manifest" / "synthetic-phantom.json"
    if phantom.is_file():
        landmarks = {lm["id"]: lm for lm in json.loads(phantom.read_text(encoding="utf-8"))["landmarks"]}
    for path in sorted((EXAMPLES / "valid" / "common").glob("measurement.*.json")):
        m = json.loads(path.read_text(encoding="utf-8"))
        if m["kind"] == "volume":
            continue
        start, end = m["points"]
        rep.check(abs(m["value"] - 1000.0 * math.dist(start, end)) <= 1e-3, f"{path.name}: value (mm) is the distance between its two points")
        if m["kind"] == "distance_to_landmark":
            lm = landmarks.get(m["landmark_id"])
            if rep.check(lm is not None, f"{path.name}: landmark {m['landmark_id']} exists in the synthetic-phantom example"):
                closest = closest_point_on_landmark(start, lm["geometry"])
                rep.check(math.dist(end, closest) <= 2e-6, f"{path.name}: ends at the closest point of the landmark geometry")
    for path in sorted((EXAMPLES / "valid" / "view-set-description").glob("*.json")):
        vs = json.loads(path.read_text(encoding="utf-8"))
        n = vs["params"]["view_count"]
        rep.check(len(vs["views"]) == n and [v["index"] for v in vs["views"]] == list(range(n)), f"{path.name}: views has view_count ordered entries")
        rep.check(len(vs["observer_zone_edges_rad"]) == n + 1, f"{path.name}: observer_zone_edges_rad has view_count + 1 entries")
        rep.check(vs["params"]["near_m"] <= vs["params"]["focal_distance_m"] <= vs["params"]["far_m"], f"{path.name}: near <= focal <= far")
        quilt = vs["quilt"]
        if quilt:
            qp = quilt["params"]
            rep.check(qp["view_count"] == n <= qp["columns"] * qp["rows"] and len(quilt["view_rects"]) == n, f"{path.name}: quilt view_count")
            rep.check(quilt["tile_width_px"] * qp["columns"] == qp["width_px"] and quilt["tile_height_px"] * qp["rows"] == qp["height_px"], f"{path.name}: tile size")
            same_corner = qp["order"] == quilt["pixel_origin"]
            for i, rect in enumerate(quilt["view_rects"]):
                col, row = i % qp["columns"], i // qp["columns"]
                y_row = row if same_corner else qp["rows"] - 1 - row
                rep.check(rect == {"x": col * quilt["tile_width_px"], "y": y_row * quilt["tile_height_px"],
                                   "width": quilt["tile_width_px"], "height": quilt["tile_height_px"]}, f"{path.name}: rectangle of view {i}")
    rep.end()


# --------------------------------------------------------------------------------------
# 3. Vectors
# --------------------------------------------------------------------------------------


def load_vector(name: str) -> dict:
    return json.loads((VECTORS / name).read_text(encoding="utf-8"))


def check_crc_vectors(rep: Report) -> None:
    rep.start("vectors/crc16-ccitt-false")
    doc = load_vector("crc16-ccitt-false.json")
    rep.check(crc16_bitwise(b"123456789") == CHECK_STRING_CRC, "bitwise CRC of ASCII 123456789 is 0x29B1")
    rep.check(crc16_stdlib(b"123456789") == CHECK_STRING_CRC, "binascii.crc_hqx(…, 0xFFFF) of ASCII 123456789 is 0x29B1")
    rep.check(doc["algorithm"]["check"] == "0x29B1", "vector file records check value 0x29B1")
    names = {v["name"] for v in doc["vectors"]}
    for required in ("check_string_123456789", "empty"):
        rep.check(required in names, f"vector '{required}' present")
    rep.check(any(n.startswith("zeros_") for n in names) and any(n.startswith("ff_") for n in names)
              and any(n.startswith("random_seed") for n in names), "zeros, 0xFF runs and seeded random inputs present")
    for v in doc["vectors"]:
        data = bytes.fromhex(v["input_hex"])
        ok = (len(data) == v["length"] and crc16_bitwise(data) == v["crc"] == crc16_stdlib(data)
              and v["crc_hex"] == f"{v['crc']:04x}" and bytes.fromhex(v["crc_le_bytes_hex"]) == bytes([v["crc"] & 0xFF, v["crc"] >> 8]))
        m = re.fullmatch(r"random_seed(\d+)_len(\d+)", v["name"])
        if m:
            ok = ok and data == splitmix64_stream(int(m.group(1)), int(m.group(2)))
        rep.check(ok, f"crc vector {v['name']}")
    rep.end()


def check_cobs_vectors(rep: Report) -> None:
    rep.start("vectors/cobs")
    doc = load_vector("cobs.json")
    lengths = {v["decoded_length"] for v in doc["vectors"]}
    rep.check({0, 253, 254, 255, 300} <= lengths, "lengths 0, 253, 254, 255 and 300 are covered")
    for v in doc["vectors"]:
        data, enc = bytes.fromhex(v["decoded_hex"]), bytes.fromhex(v["encoded_hex"])
        ok = (cobs_encode_bytewise(data) == enc and cobs_decode_bytewise(enc) == data and 0 not in enc
              and len(data) == v["decoded_length"] and len(enc) == v["encoded_length"] and v["framed_hex"] == v["encoded_hex"] + "00")
        m = re.fullmatch(r"random_seed(\d+)_len(\d+)", v["name"])
        if m:
            ok = ok and data == splitmix64_stream(int(m.group(1)), int(m.group(2)))
        m = re.fullmatch(r"random_many_zeros_seed(\d+)_len(\d+)", v["name"])
        if m:
            n = int(m.group(2))
            r = splitmix64_stream(int(m.group(1)), 2 * n)
            ok = ok and data == bytes(0 if r[2 * i] % 4 == 0 else r[2 * i + 1] for i in range(n))
        m = re.fullmatch(r"nonzero_(\d+)", v["name"])
        if m:
            ok = ok and data == bytes((i % 255) + 1 for i in range(int(m.group(1))))
        rep.check(ok, f"cobs vector {v['name']}")
    for v in doc["decode_also_accepts"]:
        rep.check(cobs_decode_bytewise(bytes.fromhex(v["encoded_hex"])) == bytes.fromhex(v["decoded_hex"]), f"cobs alternative {v['name']} decodes")
    for v in doc["decode_errors"]:
        try:
            cobs_decode_bytewise(bytes.fromhex(v["encoded_hex"]))
            got = None
        except CobsError as exc:
            got = str(exc)
        rep.check(got == v["error"], f"cobs error {v['name']}: expected {v['error']}, got {got}")
    rep.end()


def check_pedal_vectors(rep: Report) -> None:
    rep.start("vectors/pedal-frames")
    doc = load_vector("pedal-frames.json")
    by_raw = {}
    types_seen = set()
    for v in doc["valid"]:
        raw = pedal_build_raw(v)
        receiver = "host" if v["direction"] == "node_to_host" else "node"
        wire = bytes.fromhex(v["wire_hex"])
        f = v["fields"]
        ok = (raw.hex() == v["raw_hex"] and len(raw) == v["raw_length"] == 6 + PEDAL_PAYLOAD[v["frame_type"]]
              and raw[4:-2].hex() == v["payload_hex"] and crc16_bitwise(raw[:-2]) == v["crc"] == crc16_stdlib(raw[:-2])
              and wire == cobs_encode_bytewise(raw) + b"\x00" and pedal_receive_stream(wire, receiver) == [("frame", raw)])
        if "inputs" in f:
            ok = ok and (f["clutch_pressed"], f["stop_asserted"], f["aux_pressed"]) == (bool(f["inputs"] & 1), bool(f["inputs"] & 2), bool(f["inputs"] & 4))
            ok = ok and (f["watchdog_reset"], f["host_timeout"]) == (bool(f["flags"] & 1), bool(f["flags"] & 2))
        by_raw[raw] = v["name"]
        types_seen.add(v["frame_type"])
        rep.check(ok, f"pedal frame {v['name']}")
    rep.check(types_seen == set(PEDAL_PAYLOAD), "every frame type has valid vectors")
    seqs = {v["seq"] for v in doc["valid"]}
    uptimes = {v["fields"].get("uptime_ms") for v in doc["valid"]}
    rep.check({0, 0xFFFF} <= seqs and {0, 0xFFFFFFFF} <= uptimes, "seq and uptime_ms limits are covered")
    reasons_seen = set()
    for v in doc["invalid"]:
        got = pedal_receive_stream(bytes.fromhex(v["wire_hex"]), v["receiver"])
        reasons_seen.add(v["expected_reject"])
        rep.check(got == [("reject", v["expected_reject"])] and PEDAL_COUNTER[v["expected_reject"]] == v["counter"],
                  f"pedal invalid {v['name']}: expected {v['expected_reject']}, got {got}")
    rep.check(reasons_seen == set(PEDAL_COUNTER), "every reject reason has an invalid vector")
    rep.check(doc["protocol"]["check_order"] == list(PEDAL_COUNTER), "check order matches the specification")
    for v in doc["streams"]:
        got = pedal_receive_stream(bytes.fromhex(v["bytes_hex"]), v["receiver"])
        normal = [{"result": "frame", "name": by_raw.get(x)} if k == "frame" else {"result": "reject", "reason": x} for k, x in got]
        rep.check(normal == v["expected"], f"pedal stream {v['name']}")
    stream_by_name = {v["name"]: v for v in doc["streams"]}
    pending = stream_by_name.get("overflow_without_delimiter")
    rep.check(pending is not None and pending["expected"] == [] and len(bytes.fromhex(pending["bytes_hex"])) > PEDAL_RX_LIMIT
              and 0 not in bytes.fromhex(pending["bytes_hex"]), "an overflow without delimiter reports nothing (it is counted at the delimiter)")
    once = stream_by_name.get("long_overflow_counts_once")
    rep.check(once is not None and [e for e in once["expected"] if e["result"] == "reject"] == [{"result": "reject", "reason": "overflow"}],
              "a long run without delimiter is one overflow")
    seq_names = {v["name"] for v in doc["seq_tracking"]}
    rep.check({"anomaly_then_consecutive", "repeated_then_next", "loss_after_anomaly"} <= seq_names,
              "seq tracking covers the frame that follows an anomaly")
    for v in doc["seq_tracking"]:
        lost = anomalies = 0
        last = None
        for frame in v["frames"]:
            if last is None or frame["frame_type_name"] == "HELLO":
                last = frame["seq"]
                continue
            delta = (frame["seq"] - last) % 65536
            if delta == 0 or delta >= 32768:
                anomalies += 1
            else:
                lost += delta - 1
            last = frame["seq"]
        rep.check((lost, anomalies) == (v["expected_frames_lost"], v["expected_seq_anomalies"]), f"seq tracking {v['name']}")
    for v in doc["uptime_elapsed"]:
        rep.check((v["current_uptime_ms"] - v["previous_uptime_ms"]) % (1 << 32) == v["expected_elapsed_ms"], f"uptime elapsed {v['name']}")
    rep.end()


def check_ws_binary_vectors(rep: Report) -> None:
    rep.start("vectors/ws-binary-frames")
    doc = load_vector("ws-binary-frames.json")
    for v in doc["valid"]:
        header = (b"SPK1" + v["msg_type"].to_bytes(2, "little") + v["flags"].to_bytes(2, "little") + v["tick"].to_bytes(8, "little")
                  + v["count"].to_bytes(4, "little") + v["version"].to_bytes(4, "little"))
        if v["msg_type"] == 1:
            payload = b"".join(struct.pack("<f", c) for p in v["positions"] for c in p)
            particle_count = v["count"]
        else:
            payload = b"".join(i.to_bytes(4, "little") for i in v["indices"])
            particle_count = max(v["indices"]) + 1 if v["indices"] else 0
        frame = header + payload
        rep.check(len(header) == 24 and header.hex() == v["header_hex"] and payload.hex() == v["payload_hex"] and frame.hex() == v["frame_hex"]
                  and len(frame) == v["frame_length"] and ws_binary_classify(frame, particle_count) == ("accept", None), f"ws binary {v['name']}")
    for v in doc["invalid"]:
        frame = bytes.fromhex(v["frame_hex"])
        context = v.get("context", {}).get("particle_count")
        got = ws_binary_classify(frame, context)
        rep.check(got == (v["expected_action"], v["reason"]) and len(frame) == v["frame_length"], f"ws binary invalid {v['name']}: got {got}")
    rep.end()


def _unit(v):
    n = math.sqrt(sum(c * c for c in v))
    return [c / n for c in v]


def _dist(a, b):
    return math.sqrt(sum((x - y) ** 2 for x, y in zip(a, b)))


def _forward_chain(start, direction, curl, lengths, angles_deg):
    points, current, total = [], list(start), 0.0
    for length, angle in zip(lengths, angles_deg):
        total += angle
        c, s = math.cos(math.radians(total)), math.sin(math.radians(total))
        current = [current[i] + length * (c * direction[i] + s * curl[i]) for i in range(3)]
        points.append(current)
    return points


def check_hand_pose_vectors(rep: Report) -> None:
    rep.start("vectors/hand-poses")
    doc = load_vector("hand-poses.json")
    tol = 2e-6
    names = doc["joint_names"]
    rep.check(len(names) == 26 and names[0] == "palm" and names[1] == "wrist" and names[5] == "thumb_tip" and names[10] == "index_tip" and names[25] == "little_tip",
              "26 joint names in contract order")
    rep.check(set(doc["right"]) == {"open", "pinch", "fist", "point", "flat"}, "poses open, pinch, fist, point, flat present")
    params = doc["model"]["parameters"]
    finger_base = {"index": 6, "middle": 11, "ring": 16, "little": 21}
    for pose_name, pose in doc["right"].items():
        joints = pose["joints"]
        spec = doc["model"]["poses"][pose_name]
        ok = len(joints) == 26 and all(len(j) == 3 for j in joints) and joints[0] == [0.0, 0.0, 0.0] and _dist(joints[1], params["wrist"]) < tol
        for finger, base in finger_base.items():
            model, fs = params["fingers"][finger], spec["fingers"][finger]
            splay = math.radians(fs["splay_deg"])
            expected = [model["metacarpal_joint"], model["proximal_joint"]] + _forward_chain(
                model["proximal_joint"], [math.sin(splay), 0.0, -math.cos(splay)], [0.0, -1.0, 0.0], model["lengths"], fs["flex_deg"])
            ok = ok and all(_dist(joints[base + k], expected[k]) < tol for k in range(5))
        thumb, ts = params["thumb"], spec["thumb"]
        a, d = math.radians(ts["abduction"]), math.radians(ts["drop"])
        t0 = [-math.sin(a) * math.cos(d), -math.sin(d), -math.cos(a) * math.cos(d)]
        l1, l2, l3 = thumb["lengths"]
        mcp = [thumb["metacarpal_joint"][i] + l1 * t0[i] for i in range(3)]
        ok = ok and _dist(joints[2], thumb["metacarpal_joint"]) < tol and _dist(joints[3], mcp) < tol
        if "ik_gap_m" in ts:
            ok = ok and abs(_dist(joints[4], joints[3]) - l2) < 2 * tol and abs(_dist(joints[5], joints[4]) - l3) < 2 * tol
            ok = ok and abs(_dist(joints[5], joints[10]) - ts["ik_gap_m"]) < 2 * tol
        else:
            towards = thumb["curl_towards"]
            along = sum(towards[i] * t0[i] for i in range(3))
            curl = _unit([towards[i] - along * t0[i] for i in range(3)])
            ip, tip = _forward_chain(mcp, t0, curl, [l2, l3], ts["flex"])
            ok = ok and _dist(joints[4], ip) < tol and _dist(joints[5], tip) < tol
        rep.check(ok, f"hand pose {pose_name}: joints follow the parametric model")
        feats = pose["features"]
        u = [joints[7][i] - joints[1][i] for i in range(3)]
        v = [joints[22][i] - joints[1][i] for i in range(3)]
        normal = _unit([u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]])
        fok = abs(feats["pinch_aperture_m"] - _dist(joints[5], joints[10])) < tol and _dist(feats["palm_normal"], normal) < 1e-5 and normal[1] < -0.9
        for finger, base in [("thumb", 2), ("index", 6), ("middle", 11), ("ring", 16), ("little", 21)]:
            first, last = base + 1, base + (3 if finger == "thumb" else 4)
            bones = sum(_dist(joints[k + 1], joints[k]) for k in range(first, last))
            fok = fok and abs(feats["tip_to_palm_m"][finger] - _dist(joints[last], joints[0])) < tol
            fok = fok and abs(feats["extension_ratio"][finger] - _dist(joints[last], joints[first]) / bones) < 1e-5
        rep.check(fok, f"hand pose {pose_name}: features recomputed")
    ext = {p: doc["right"][p]["features"]["extension_ratio"] for p in doc["right"]}
    ap = {p: doc["right"][p]["features"]["pinch_aperture_m"] for p in doc["right"]}
    four = ("index", "middle", "ring", "little")
    rep.check(all(ext["flat"][f] > 0.999 for f in four) and all(ext["open"][f] > 0.98 for f in four), "open and flat: fingers extended")
    rep.check(all(ext["fist"][f] < 0.6 for f in four), "fist: fingers curled")
    rep.check(ext["point"]["index"] > 0.98 and all(ext["point"][f] < 0.6 for f in four[1:]), "point: index extended, others curled")
    rep.check(ap["pinch"] < 0.015 < ap["open"], "pinch aperture small, open aperture large")
    left = doc["left_check"]
    mirrored = [[-j[0], j[1], j[2]] for j in doc["right"][left["pose"]]["joints"]]
    u = [left["joints"][7][i] - left["joints"][1][i] for i in range(3)]
    v = [left["joints"][22][i] - left["joints"][1][i] for i in range(3)]
    normal_left = _unit([v[1] * u[2] - v[2] * u[1], v[2] * u[0] - v[0] * u[2], v[0] * u[1] - v[1] * u[0]])
    rep.check(all(_dist(a, b) < 1e-12 for a, b in zip(left["joints"], mirrored)), "left hand equals the mirror image of the right hand")
    rep.check(_dist(normal_left, left["features"]["palm_normal"]) < 1e-5 and normal_left[1] < -0.9, "left palm normal by the documented rule points out of the palm")
    rep.end()


def check_state_hash_vectors(rep: Report) -> dict:
    rep.start("vectors/state-hash")
    doc = load_vector("state-hash.json")
    for v in doc["vectors"]:
        pre = bytearray()
        for p in v["positions"]:
            for c in p:
                pre += struct.pack("<f", c)
        bitmap = [0] * ((v["tet_count"] + 7) // 8)
        for t in v["removed_tets"]:
            bitmap[t >> 3] |= 1 << (t & 7)
        pre += bytes(bitmap)
        rep.check(pre.hex() == v["preimage_hex"] and len(pre) == v["preimage_length"] and bytes(bitmap).hex() == v["bitmap_hex"]
                  and hashlib.sha256(bytes(pre)).hexdigest() == v["sha256"] and len(v["positions"]) == v["particle_count"], f"state hash {v['name']}")
    rep.end()
    return doc


LOG_RESULT_KEYS = ("verdict", "records", "last_record_sha256", "truncated_tail_bytes", "first_broken_seq", "line", "reason")


def log_result(data: bytes, validator: Draft202012Validator) -> dict:
    """verify_log plus schema_errors, in the shape of 'expected' in vectors/session-log-chain.expected.json."""
    result = verify_log(data)
    out = {key: result[key] for key in LOG_RESULT_KEYS}
    out["schema_errors"] = [n for n, record in enumerate(result["parsed"]) if next(validator.iter_errors(record), None) is not None]
    return out


def check_session_log_vectors(rep: Report, docs: dict, registry: Registry) -> None:
    rep.start("vectors/session-log-chain")
    expected = load_vector("session-log-chain.expected.json")
    data = (VECTORS / "session-log-chain.jsonl").read_bytes()
    validator = Draft202012Validator(docs["session-log-record"], registry=registry)
    result = verify_log(data)
    rep.check(result["verdict"] == "complete" and result["truncated_tail_bytes"] == 0, "chain is intact and complete")
    rep.check(log_result(data, validator) == expected["expected"], "main file: result object as expected")
    rep.check(result["records"] == 6 == len(expected["records"]), "6 records")
    rep.check(hashlib.sha256(data).hexdigest() == expected["file_sha256"] and len(data) == expected["file_length"], "file hash and length")
    lines = data.split(b"\n")[:-1]
    for n, exp in enumerate(expected["records"]):
        record = json.loads(lines[n])
        errors = list(validator.iter_errors(record))
        rep.check(exp["line_sha256"] == result["hashes"][n] and exp["prev"] == record["prev"] and exp["kind"] == record["kind"]
                  and exp["line_length"] == len(lines[n]) and exp["seq"] == n, f"record {n}: hash, prev, kind and length as expected")
        rep.check(not errors, f"record {n}: validates against session-log-record" + (f" -> {errors[0].message[:160]}" if errors else ""))
    rep.check(expected["records"][0]["prev"] == "0" * 64 == expected["genesis_prev"], "first prev is 64 zeros")
    rep.check(expected["last_record_sha256"] == result["hashes"][-1], "last_record_sha256")
    state_hashes = {v["sha256"] for v in load_vector("state-hash.json")["vectors"]}
    sh = [json.loads(l)["data"]["sha256"] for l in lines if json.loads(l)["kind"] == "state_hash"]
    rep.check(bool(sh) and set(sh) <= state_hashes, "state_hash records use a hash from vectors/state-hash.json")
    neg = expected["negative"]
    truncated_bytes = (VECTORS / neg["truncated"]["file"]).read_bytes()
    truncated = verify_log(truncated_bytes)
    rep.check(truncated["verdict"] == "incomplete"
              and truncated["records"] == neg["truncated"]["expected_complete_records"]
              and truncated["truncated_tail_bytes"] == neg["truncated"]["expected_truncated_tail_bytes"]
              and truncated["hashes"][-1] == neg["truncated"]["expected_last_record_sha256"], "truncated variant: intact, incomplete, 5 complete records")
    rep.check(log_result(truncated_bytes, validator) == neg["truncated"]["expected"], "truncated variant: result object as expected")
    tampered_bytes = (VECTORS / neg["tampered"]["file"]).read_bytes()
    tampered = verify_log(tampered_bytes)
    rep.check(tampered["verdict"] == "broken" and tampered["first_broken_seq"] == neg["tampered"]["expected_first_broken_seq"],
              "tampered variant: chain broken at the expected record")
    rep.check(log_result(tampered_bytes, validator) == neg["tampered"]["expected"], "tampered variant: result object as expected")
    verdicts, reasons = set(), set()
    for case in expected["cases"]:
        content = bytes.fromhex(case["content_hex"])
        got = log_result(content, validator)
        verdicts.add(got["verdict"])
        reasons.add(got["reason"])
        rep.check(len(content) == case["content_length"] and got == case["expected"],
                  f"log case {case['name']}: expected {case['expected']['verdict']}/{case['expected']['reason']}, got {got}")
    rep.check(verdicts == {"complete", "incomplete", "broken", "invalid"}, "log cases cover the four verdicts")
    covered = {"empty_file", "no_complete_record", "record_after_session_end", "not_json", "seq", "t_ns", "first_not_session_start"}
    rep.check(covered <= reasons, "log cases cover every 'invalid' reason except line_too_long")
    # line_too_long has no stored vector (it would add more than 1 MiB to the repository): built in memory instead.
    first = lines[0]
    padded = json.dumps({"seq": 1, "t_ns": json.loads(first)["t_ns"], "kind": "metric", "data": {"pad": "x" * LOG_MAX_LINE},
                         "prev": hashlib.sha256(first).hexdigest()}, separators=(",", ":")).encode("utf-8")
    long_result = verify_log(first + b"\n" + padded + b"\n")
    rep.check(len(padded) > LOG_MAX_LINE and (long_result["verdict"], long_result["reason"], long_result["line"], long_result["records"])
              == ("invalid", "line_too_long", 1, 1), "a line longer than 1 048 576 bytes makes the log invalid (line_too_long)")
    rep.end()


def check_signature_vectors(rep: Report, docs: dict, registry: Registry) -> dict:
    rep.start("vectors/signed-envelope")
    doc = load_vector("signed-envelope.json")
    public_key = bytes.fromhex(doc["public_key_hex"])
    rep.check(len(public_key) == 32 and b64url_decode(doc["public_key_base64url"]) == public_key, "public test key is 32 bytes")
    text = (VECTORS / "signed-envelope.json").read_text(encoding="utf-8").lower()
    rep.check("private_key" not in text and "begin private" not in text and "secret" not in text, "no private key material in the vector file")
    envelope_validator = Draft202012Validator(docs["signed-envelope"], registry=registry)
    for d in doc["documents"]:
        payload = bytes.fromhex(d["payload_hex"])
        signature = bytes.fromhex(d["signature_hex"])
        env = d["envelope"]
        ok = (payload.decode("utf-8") == d["payload_utf8"] and hashlib.sha256(payload).hexdigest() == d["payload_sha256"]
              and b64url_decode(env["payload"]) == payload and b64url_decode(env["sig"]) == signature and len(signature) == 64
              and env["key_id"] == doc["key_id"] and "=" not in env["payload"] + env["sig"])
        rep.check(ok, f"{d['name']}: bytes, hash and envelope encoding are consistent")
        rep.check(ed25519_verify(public_key, payload, signature), f"{d['name']}: Ed25519 signature verifies")
        rep.check(not list(envelope_validator.iter_errors(env)), f"{d['name']}: envelope validates against signed-envelope")
        payload_errors = list(Draft202012Validator(docs[d["payload_schema"]], registry=registry).iter_errors(json.loads(payload)))
        rep.check(not payload_errors, f"{d['name']}: payload validates against {d['payload_schema']}")
        reserialised = json.dumps(json.loads(payload), separators=(", ", ": "), ensure_ascii=True).encode("utf-8")
        rep.check(reserialised != payload and not ed25519_verify(public_key, reserialised, signature), f"{d['name']}: a re-serialised payload does not verify")
    det = doc["detached"]
    message = bytes.fromhex(det["message_hex"])
    rep.check(message.decode("utf-8") == det["message_utf8"] and len(bytes.fromhex(det["signature_hex"])) == 64
              and ed25519_verify(public_key, message, bytes.fromhex(det["signature_hex"])), "detached signature verifies")
    rep.check(not ed25519_verify(public_key, message.rstrip(b"\n"), bytes.fromhex(det["signature_hex"])), "detached signature fails without the trailing line feed")
    base64_schema = Draft202012Validator({"$ref": URN + "common#/$defs/base64url"}, registry=registry)
    for bad_text, why in [("AA==", "padding"), ("AA=", "padding"), ("ab+/", "standard alphabet"), ("AB", "non-zero spare bits"),
                          ("AAB", "non-zero spare bits"), ("A", "impossible length"), ("AAAAA", "impossible length"),
                          ("AA AA", "white space"), ("AAAA\n", "trailing line feed"), ("", "empty")]:
        try:
            b64url_decode(bad_text)
            decoded = True
        except ValueError:
            decoded = False
        schema_ok = next(base64_schema.iter_errors(bad_text), None) is None
        if bad_text == "":
            rep.check(decoded and not schema_ok, "base64url: the empty string decodes to zero bytes but the schema requires at least 2 characters")
        else:
            rep.check(not decoded and not schema_ok, f"base64url: {bad_text!r} ({why}) is rejected by the strict decoder and by the schema")
    for good_text in ("AA", "AAA", "AAAA", "-_-_", "AQ", "AAE"):
        rep.check(b64url_decode(good_text) is not None and next(base64_schema.iter_errors(good_text), None) is None,
                  f"base64url: {good_text!r} is accepted by the strict decoder and by the schema")
    for bad in doc["must_fail"]:
        env = bad["envelope"]
        rep.check(not ed25519_verify(bytes.fromhex(bad["public_key_hex"]), b64url_decode(env["payload"]), b64url_decode(env["sig"])),
                  f"must fail: {bad['name']}")
    rep.end()
    return doc


# Edwards25519 in extended homogeneous coordinates (X : Y : Z : T), written independently of tools/gen_vectors.py
# (which uses affine coordinates): only what is needed to tell whether a public key has small order.
_ED_P = (1 << 255) - 19
_ED_D = (-121665 * pow(121666, _ED_P - 2, _ED_P)) % _ED_P
_ED_SQRT_M1 = pow(2, (_ED_P - 1) // 4, _ED_P)


def ed25519_decode_point(encoded: bytes, strict: bool):
    """Decode a 32-byte Ed25519 point. Returns (X, Y, Z, T) or None. With strict=False the non-canonical encodings
    (y >= p, or x = 0 with the sign bit set) are decoded too, so that their order can be examined."""
    if len(encoded) != 32:
        return None
    value = int.from_bytes(encoded, "little")
    sign, y = value >> 255, value & ((1 << 255) - 1)
    if y >= _ED_P:
        if strict:
            return None
        y -= _ED_P
    u, v = (y * y - 1) % _ED_P, (_ED_D * y * y + 1) % _ED_P
    x = u * pow(v, 3, _ED_P) * pow(u * pow(v, 7, _ED_P), (_ED_P - 5) // 8, _ED_P) % _ED_P   # RFC 8032, section 5.1.3
    if (v * x * x - u) % _ED_P:
        x = x * _ED_SQRT_M1 % _ED_P
    if (v * x * x - u) % _ED_P:
        return None
    if x == 0 and sign:
        if strict:
            return None
    elif x & 1 != sign:
        x = _ED_P - x
    return x, y, 1, x * y % _ED_P


def _ed25519_double(point):
    x, y, z, _t = point                      # dbl-2008-hwcd with a = -1
    a, b, c = x * x % _ED_P, y * y % _ED_P, 2 * z * z % _ED_P
    h = (a + b) % _ED_P
    e = (h - (x + y) * (x + y)) % _ED_P
    g = (a - b) % _ED_P
    f = (c + g) % _ED_P
    return e * f % _ED_P, g * h % _ED_P, f * g % _ED_P, e * h % _ED_P


def _ed25519_is_identity(point) -> bool:
    x, y, z, _t = point
    return x % _ED_P == 0 and (y - z) % _ED_P == 0


def ed25519_small_order(encoded: bytes) -> int | None:
    """Order (1, 2, 4 or 8) of a small-order point, or None when the point does not decode or has a larger order."""
    point = ed25519_decode_point(encoded, strict=False)
    if point is None:
        return None
    order = 1
    for _ in range(4):
        if _ed25519_is_identity(point):
            return order
        point = _ed25519_double(point)
        order *= 2
    return None


def check_small_order_keys(rep: Report, signature_doc: dict) -> None:
    rep.start("vectors/ed25519-small-order-keys")
    doc = load_vector("ed25519-small-order-keys.json")
    keys = doc["must_reject"]
    rep.check(len(keys) == 14 and len({k["public_key_hex"] for k in keys}) == 14 and len({k["name"] for k in keys}) == 14,
              "14 distinct encodings with distinct names")
    points = set()
    for key in keys:
        raw = bytes.fromhex(key["public_key_hex"])
        order = ed25519_small_order(raw)
        rep.check(order == key["order"], f"{key['name']}: [8]P is the identity and the order is {key['order']} (computed {order})")
        rep.check((ed25519_decode_point(raw, strict=True) is not None) == key["canonical_encoding"],
                  f"{key['name']}: canonical_encoding flag matches a strict decoder")
        decoded = ed25519_decode_point(raw, strict=False)
        if decoded is not None:
            points.add((decoded[0], decoded[1]))
    rep.check(len(points) == 8, f"the encodings cover the 8 points of small order (found {len(points)})")
    rep.check(sorted(k["order"] for k in keys if k["canonical_encoding"]) == [1, 2, 4, 4, 8, 8, 8, 8],
              "canonical encodings: one point of order 1, one of order 2, two of order 4, four of order 8")
    for key in doc["must_reject_not_on_curve"]:
        raw = bytes.fromhex(key["public_key_hex"])
        rep.check(len(raw) == 32 and ed25519_decode_point(raw, strict=False) is None, f"{key['name']}: does not decode to a curve point")
    for key in doc["must_accept"]:
        raw = bytes.fromhex(key["public_key_hex"])
        rep.check(ed25519_decode_point(raw, strict=True) is not None and ed25519_small_order(raw) is None,
                  f"{key['name']}: decodes and does not have small order")
    test_key = bytes.fromhex(signature_doc["public_key_hex"]) if signature_doc.get("public_key_hex") else b""
    rep.check(ed25519_decode_point(test_key, strict=True) is not None and ed25519_small_order(test_key) is None,
              "the public test key of signed-envelope.json decodes and does not have small order")
    lenient = doc["lenient_signature"]
    signature = bytes.fromhex(lenient["signature_hex"])
    rep.check(ed25519_small_order(bytes.fromhex(lenient["public_key_hex"])) == 1 and len(signature) == 64
              and ed25519_small_order(signature[:32]) == 1 and signature[32:] == bytes(32) and len(lenient["messages_hex"]) >= 2,
              "lenient_signature: identity key, R = identity, S = 0")
    # Not a check (it depends on the library): what the installed verifier does when the key is NOT rejected first.
    try:
        accepted = [ed25519_verify(bytes.fromhex(lenient["public_key_hex"]), bytes.fromhex(m), signature) for m in lenient["messages_hex"]]
        rep.notes.append(f"lenient_signature with the installed 'cryptography' library, key not rejected first: "
                         f"accepted for {sum(accepted)} of {len(accepted)} messages (informative; the contract rejects the key at load)")
    except Exception as exc:  # the library may refuse to load the key at all
        rep.notes.append(f"lenient_signature: the installed 'cryptography' library refused the key ({type(exc).__name__}) (informative)")
    rep.end()


def check_embedded_envelopes(rep: Report, signature_doc: dict) -> None:
    """Signed envelopes embedded in the valid examples must verify with the public test key."""
    rep.start("examples/embedded-signatures")
    public_key = bytes.fromhex(signature_doc["public_key_hex"])
    found = 0

    def walk(node, label):
        nonlocal found
        if isinstance(node, dict):
            if set(node) == {"payload", "sig", "key_id"} and node["key_id"] == signature_doc["key_id"]:
                found += 1
                rep.check(ed25519_verify(public_key, b64url_decode(node["payload"]), b64url_decode(node["sig"])), f"{label}: embedded envelope verifies")
            for value in node.values():
                walk(value, label)
        elif isinstance(node, list):
            for value in node:
                walk(value, label)

    for path in sorted((EXAMPLES / "valid").rglob("*.json")):
        walk(json.loads(path.read_text(encoding="utf-8")), str(path.relative_to(EXAMPLES)))
    rep.check(found >= 3, f"at least 3 embedded envelopes found in the valid examples (found {found})")
    rep.end()


def check_generators(rep: Report) -> None:
    rep.start("generators")
    for script in ("gen_vectors.py", "gen_examples.py"):
        path = ROOT / "tools" / script
        if not rep.check(path.is_file(), f"tools/{script} exists"):
            continue
        run = subprocess.run([sys.executable, str(path), "--check"], capture_output=True, text=True)
        last = (run.stdout.strip().splitlines() or [""])[-1]
        rep.check(run.returncode == 0, f"tools/{script} --check: {last}" + (f" {run.stderr.strip()[-300:]}" if run.returncode else ""))
    rep.end()


def main() -> int:
    parser = argparse.ArgumentParser(description="Validate the STARKPEL contracts.")
    parser.add_argument("--skip-generators", action="store_true", help="do not run gen_vectors.py --check and gen_examples.py --check")
    parser.add_argument("-v", "--verbose", action="store_true", help="print every check, not only failures")
    args = parser.parse_args()
    rep = Report(args.verbose)
    docs, registry = load_schemas(rep)
    check_examples(rep, docs, registry)
    check_crc_vectors(rep)
    check_cobs_vectors(rep)
    check_pedal_vectors(rep)
    check_ws_binary_vectors(rep)
    check_hand_pose_vectors(rep)
    check_state_hash_vectors(rep)
    check_session_log_vectors(rep, docs, registry)
    signature_doc = check_signature_vectors(rep, docs, registry)
    check_small_order_keys(rep, signature_doc)
    check_embedded_envelopes(rep, signature_doc)
    if not args.skip_generators:
        check_generators(rep)
    print()
    print(f"{'section':<34}{'passed':>8}{'failed':>8}")
    total_ok = total_bad = 0
    for name, ok, bad in rep.sections:
        print(f"{name:<34}{ok:>8}{bad:>8}")
        total_ok += ok
        total_bad += bad
    print(f"{'TOTAL':<34}{total_ok:>8}{total_bad:>8}")
    print(f"CRC-16/CCITT-FALSE check value for ASCII '123456789': 0x{crc16_bitwise(b'123456789'):04X}")
    for note in rep.notes:
        print("NOTE:", note)
    print("RESULT:", "OK" if total_bad == 0 else f"FAILED ({total_bad} check(s))")
    return 0 if total_bad == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
