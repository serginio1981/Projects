"""Access to the language-independent contracts in ``contracts/``.

The JSON Schemas are the source of truth (``contracts/jsonschema``). They are read from the
repository at run time instead of being copied into the package, so that the pipeline can never
validate against a stale copy. The directory is found, in this order:

1. the environment variable ``STARKPEL_CONTRACTS_DIR`` (the ``contracts`` directory itself);
2. the first ancestor of this file that contains ``contracts/jsonschema`` (repository checkout
   with an editable install).

Strict JSON (``contracts/README.md``, section 2, rule 2): UTF-8 without BOM, no duplicate keys
at any level, no ``NaN``/``Infinity``.
"""

from __future__ import annotations

import functools
import json
import math
import os
import re
from collections.abc import Iterable
from pathlib import Path
from typing import Any

from jsonschema import Draft202012Validator
from referencing import Registry, Resource

__all__ = [
    "MAX_JSON_DEPTH",
    "SCHEMA_ID_PREFIX",
    "ContractsNotFoundError",
    "StrictJsonError",
    "contracts_dir",
    "dump_json_bytes",
    "schema_errors",
    "strict_json_loads",
    "validator",
]

#: Prefix of every schema ``$id``.
SCHEMA_ID_PREFIX = "urn:starkpel:contracts:v1:"

_ENV_VAR = "STARKPEL_CONTRACTS_DIR"


class ContractsNotFoundError(RuntimeError):
    """The ``contracts`` directory could not be located."""


class StrictJsonError(ValueError):
    """A document is not strict JSON (BOM, invalid UTF-8, duplicate key, NaN/Infinity, syntax)."""


def contracts_dir() -> Path:
    """Return the ``contracts`` directory (see the module documentation for the lookup order)."""
    env = os.environ.get(_ENV_VAR)
    if env:
        path = Path(env)
        if not (path / "jsonschema" / "case-manifest.schema.json").is_file():
            raise ContractsNotFoundError(
                f"{_ENV_VAR} does not point to a contracts directory with jsonschema/"
            )
        return path
    for parent in Path(__file__).resolve().parents:
        candidate = parent / "contracts"
        if (candidate / "jsonschema" / "case-manifest.schema.json").is_file():
            return candidate
    raise ContractsNotFoundError(
        f"contracts/jsonschema not found above {Path(__file__).resolve().parent}; "
        f"set {_ENV_VAR} to the contracts directory"
    )


@functools.cache
def _registry_and_schemas() -> tuple[Registry, dict[str, dict[str, Any]]]:
    schemas: dict[str, dict[str, Any]] = {}
    for path in sorted((contracts_dir() / "jsonschema").glob("*.schema.json")):
        doc = strict_json_loads(path.read_bytes())
        if not isinstance(doc, dict) or not isinstance(doc.get("$id"), str):
            raise ContractsNotFoundError(f"{path.name} has no $id")
        schemas[doc["$id"]] = doc
    registry: Registry = Registry().with_resources(
        [(sid, Resource.from_contents(doc)) for sid, doc in schemas.items()]
    )
    return registry, schemas


@functools.cache
def validator(name: str) -> Draft202012Validator:
    """Return a validator for the schema ``urn:starkpel:contracts:v1:<name>``."""
    registry, schemas = _registry_and_schemas()
    sid = SCHEMA_ID_PREFIX + name
    if sid not in schemas:
        raise KeyError(f"unknown schema {name!r}")
    return Draft202012Validator(schemas[sid], registry=registry)


def schema_errors(name: str, instance: Any) -> list[str]:
    """Validate ``instance`` against schema ``name``; return readable errors (empty if valid).

    Error messages name the JSON pointer and the failing keyword. They never include the
    offending value, so they are safe to print.
    """
    errors = sorted(
        validator(name).iter_errors(instance), key=lambda e: (list(e.absolute_path), e.validator)
    )
    out = []
    for err in errors:
        pointer = "/" + "/".join(str(p) for p in err.absolute_path)
        out.append(f"{pointer}: fails '{err.validator}'")
    return out


def _reject_constant(name: str) -> Any:
    raise StrictJsonError(f"non-finite number {name} is not allowed")


def _no_duplicates(pairs: Iterable[tuple[str, Any]]) -> dict[str, Any]:
    obj: dict[str, Any] = {}
    for key, value in pairs:
        if key in obj:
            raise StrictJsonError(f"duplicate key {key!r}")
        obj[key] = value
    return obj


#: Maximum nesting depth of arrays and objects accepted by :func:`strict_json_loads`. The
#: contract documents nest a few levels; the limit only stops hostile input from exhausting the
#: parser's recursion (a deeply nested document is a failure of step 1, not a crash).
MAX_JSON_DEPTH = 64

#: Maximum number of digits of an integer literal (2^53 - 1 has 16 digits).
_MAX_INT_DIGITS = 40


#: A complete JSON string literal, written as an unrolled loop (no nested alternation), so
#: matching is linear.
_STRING_LITERAL = re.compile(r'"[^"\\]*(?:\\.[^"\\]*)*"', re.S)
#: Everything that is not a structural bracket.
_NOT_BRACKET = re.compile(r"[^\[\]{}]+")
#: An escape in the surrogate range (U+D800 to U+DFFF). Strict UTF-8 decoding already refuses
#: encoded surrogates, so a lone surrogate can only come from such an escape.
_SURROGATE_ESCAPE = re.compile(r"\\u[dD][89a-fA-F]")


def _check_depth(text: str) -> None:
    """Reject nesting deeper than :data:`MAX_JSON_DEPTH` without recursing. String literals
    are removed first (brackets inside them do not count), then only the structural brackets
    are visited in Python."""
    brackets = _NOT_BRACKET.sub("", _STRING_LITERAL.sub("", text))
    depth = 0
    for ch in brackets:
        if ch in "[{":
            depth += 1
            if depth > MAX_JSON_DEPTH:
                raise StrictJsonError(f"nesting deeper than {MAX_JSON_DEPTH} levels")
        else:
            depth -= 1


def _check_strings(value: Any) -> None:
    """Reject strings (keys and values) that are not valid Unicode scalar sequences, such as
    an escaped lone surrogate (``"\\ud800"``): other contract parsers (Rust ``serde_json``)
    refuse them, and they cannot be written back as UTF-8. Iterative (no recursion)."""
    stack = [value]
    while stack:
        item = stack.pop()
        if isinstance(item, str):
            strings: Iterable[str] = (item,)
        elif isinstance(item, dict):
            strings = item.keys()
            stack.extend(item.values())
        elif isinstance(item, list):
            stack.extend(item)
            continue
        else:
            continue
        for s in strings:
            try:
                s.encode("utf-8", errors="strict")
            except UnicodeEncodeError as exc:
                raise StrictJsonError("string with a lone surrogate escape") from exc


def strict_json_loads(data: bytes) -> Any:
    """Parse strict JSON from bytes.

    Rejects a UTF-8 BOM, invalid UTF-8, duplicate keys at any level and ``NaN``/``Infinity``.
    Numbers that overflow to infinity (``1e999``), integer literals of more than 40 digits,
    escaped lone surrogates and nesting deeper than :data:`MAX_JSON_DEPTH` are rejected as
    well. Every failure is a :class:`StrictJsonError` (never a crash of the parser).
    """
    if data.startswith(b"\xef\xbb\xbf"):
        raise StrictJsonError("UTF-8 byte order mark is not allowed")
    try:
        text = data.decode("utf-8", errors="strict")
    except UnicodeDecodeError as exc:
        raise StrictJsonError("not valid UTF-8") from exc
    _check_depth(text)

    def parse_float(s: str) -> float:
        value = float(s)
        if not math.isfinite(value):
            raise StrictJsonError("number out of range")
        return value

    def parse_int(s: str) -> int:
        if len(s.lstrip("-")) > _MAX_INT_DIGITS:
            raise StrictJsonError("integer literal out of range")
        return int(s)

    try:
        value = json.loads(
            text,
            object_pairs_hook=_no_duplicates,
            parse_constant=_reject_constant,
            parse_float=parse_float,
            parse_int=parse_int,
        )
    except json.JSONDecodeError as exc:
        raise StrictJsonError(f"invalid JSON at line {exc.lineno} column {exc.colno}") from exc
    except (RecursionError, ValueError) as exc:  # defensive: never escape as another type
        if isinstance(exc, StrictJsonError):
            raise
        raise StrictJsonError("JSON cannot be parsed safely") from exc
    if _SURROGATE_ESCAPE.search(text):
        _check_strings(value)
    return value


def dump_json_bytes(obj: Any) -> bytes:
    """Serialise ``obj`` deterministically: UTF-8, two-space indent, key order as given,
    no NaN/Infinity, trailing newline."""
    text = json.dumps(obj, indent=2, ensure_ascii=False, allow_nan=False)
    return (text + "\n").encode("utf-8")
