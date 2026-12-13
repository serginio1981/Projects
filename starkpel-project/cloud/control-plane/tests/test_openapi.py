"""``contracts/openapi.json`` is the exported OpenAPI of this code (regenerate with
``python scripts/export_openapi.py``)."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path

COMPONENT = Path(__file__).resolve().parents[1]


def _exporter():  # type: ignore[no-untyped-def]
    spec = importlib.util.spec_from_file_location("export_openapi", COMPONENT / "scripts" / "export_openapi.py")
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_contract_file_is_up_to_date() -> None:
    exporter = _exporter()
    target: Path = exporter.DEFAULT_TARGET
    assert target.exists(), "contracts/openapi.json is missing; run scripts/export_openapi.py"
    assert target.read_text(encoding="utf-8") == exporter.render(), "contracts/openapi.json is outdated"


def test_every_operation_carries_its_permission_rule() -> None:
    document = json.loads(_exporter().render())
    for path, operations in document["paths"].items():
        for method, operation in operations.items():
            assert operation["x-starkpel-scope"] in {"public", "platform", "tenant", "device"}, (method, path)
            if operation["x-starkpel-scope"] != "public":
                assert operation["security"] == [{"bearerAuth": []}]
