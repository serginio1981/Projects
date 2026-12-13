"""Access to the language-independent contracts (``contracts/jsonschema``) and strict JSON.

The schemas reference each other with absolute URNs (``urn:starkpel:contracts:v1:<name>``); all
of them are registered before any validator is built (``contracts/README.md``, section 2).
"""

from __future__ import annotations

import json
import re
from dataclasses import dataclass
from functools import cached_property
from pathlib import Path
from typing import Any

from jsonschema import Draft202012Validator
from referencing import Registry, Resource

from .clock import parse_rfc3339_utc

SCHEMA_URN_PREFIX = "urn:starkpel:contracts:v1:"
#: Shape of a contract ``rfc3339_utc`` value (``common.schema.json``), without the calendar check.
_TIMESTAMP_SHAPE = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]{1,9})?Z")


class StrictJsonError(ValueError):
    """The bytes are not strict JSON (UTF-8 without BOM, no duplicate keys, no NaN/Infinity)."""


def _no_duplicates(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for key, value in pairs:
        if key in out:
            raise StrictJsonError(f"duplicate key {key!r}")
        out[key] = value
    return out


def _no_constant(name: str) -> Any:
    raise StrictJsonError(f"{name} is not JSON")


def strict_json_loads(raw: bytes) -> Any:
    """Parse strict JSON as the contracts require. Raises :class:`StrictJsonError`."""
    if raw.startswith(b"\xef\xbb\xbf"):
        raise StrictJsonError("byte order mark is not allowed")
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise StrictJsonError("not UTF-8") from exc
    try:
        return json.loads(text, object_pairs_hook=_no_duplicates, parse_constant=_no_constant)
    except StrictJsonError:
        raise
    except ValueError as exc:  # json.JSONDecodeError
        raise StrictJsonError("not valid JSON") from exc


@dataclass(frozen=True)
class SchemaIssue:
    """First validation error, described without echoing the offending value."""

    pointer: str
    keyword: str

    def describe(self) -> str:
        return f"schema keyword '{self.keyword}' failed at '{self.pointer or '/'}'"


def _pointer_part(part: str | int) -> str:
    return "/" + str(part).replace("~", "~0").replace("/", "~1")


def nonexistent_timestamp(instance: Any) -> str | None:
    """JSON pointer of the first string (in document order) that has the shape of a contract
    ``rfc3339_utc`` timestamp but names a date that does not exist (30 February), else None.

    The schema pattern cannot exclude such dates and ``common.schema.json`` asks the receiver to
    reject them when it converts the value (``signed-documents.md``, "Decisiones del contrato" 12, for signed
    documents). Checking every timestamp-shaped string, whatever its field, keeps the rule in one place.
    """
    stack: list[tuple[str, Any]] = [("", instance)]
    while stack:
        pointer, value = stack.pop()
        if isinstance(value, str):
            if _TIMESTAMP_SHAPE.fullmatch(value) is not None:
                try:
                    parse_rfc3339_utc(value)
                except ValueError:
                    return pointer
        elif isinstance(value, dict):
            stack.extend((pointer + _pointer_part(k), v) for k, v in reversed(list(value.items())))
        elif isinstance(value, list):
            stack.extend((pointer + _pointer_part(i), v) for i, v in reversed(list(enumerate(value))))
    return None


class ContractSchemas:
    """All JSON Schemas of ``contracts/jsonschema`` registered by ``$id``."""

    def __init__(self, contracts_dir: Path) -> None:
        schema_dir = Path(contracts_dir) / "jsonschema"
        if not schema_dir.is_dir():
            raise FileNotFoundError(f"contract schemas not found in {schema_dir}")
        self._docs: dict[str, dict[str, Any]] = {}
        for path in sorted(schema_dir.glob("*.schema.json")):
            doc = json.loads(path.read_text(encoding="utf-8"))
            self._docs[doc["$id"]] = doc
        self._validators: dict[str, Draft202012Validator] = {}

    @cached_property
    def registry(self) -> Registry:
        return Registry().with_resources(
            [(urn, Resource.from_contents(doc)) for urn, doc in self._docs.items()]
        )

    def validator(self, name: str) -> Draft202012Validator:
        """Validator for ``jsonschema/<name>.schema.json`` (or ``common#/$defs/<def>`` with ``common:<def>``)."""
        if name not in self._validators:
            if name.startswith("common:"):
                schema: dict[str, Any] = {"$ref": f"{SCHEMA_URN_PREFIX}common#/$defs/{name.split(':', 1)[1]}"}
            else:
                schema = self._docs[SCHEMA_URN_PREFIX + name]
            self._validators[name] = Draft202012Validator(schema, registry=self.registry)
        return self._validators[name]

    def first_issue(self, name: str, instance: Any) -> SchemaIssue | None:
        """The first (deepest, deterministic) validation error, or None when the instance is valid.

        A document that validates but holds a timestamp of a date that does not exist is reported
        with the keyword ``calendar_date`` (see :func:`nonexistent_timestamp`)."""
        errors = sorted(
            self.validator(name).iter_errors(instance),
            key=lambda e: (list(map(str, e.absolute_path)), str(e.validator)),
        )
        if not errors:
            pointer = nonexistent_timestamp(instance)
            return None if pointer is None else SchemaIssue(pointer=pointer, keyword="calendar_date")
        error = errors[0]
        while error.context:
            error = sorted(error.context, key=lambda e: (list(map(str, e.absolute_path)), str(e.validator)))[0]
        pointer = "".join(_pointer_part(part) for part in error.absolute_path)
        return SchemaIssue(pointer=pointer, keyword=str(error.validator))
