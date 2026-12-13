"""Write the OpenAPI document of the control plane to ``contracts/openapi.json``.

Usage: ``python scripts/export_openapi.py`` (write) or ``python scripts/export_openapi.py --check``
(exit 1 if the file is outdated). The output is deterministic (sorted keys, two-space indent,
final newline), so the file only changes when the API changes.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from starkpel_cp.main import openapi_document

DEFAULT_TARGET = Path(__file__).resolve().parents[3] / "contracts" / "openapi.json"


def render() -> str:
    return json.dumps(openapi_document(), indent=2, sort_keys=True, ensure_ascii=False) + "\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true", help="fail if the file is outdated instead of writing")
    parser.add_argument("--output", type=Path, default=DEFAULT_TARGET)
    args = parser.parse_args(argv)
    text = render()
    if args.check:
        current = args.output.read_text(encoding="utf-8") if args.output.exists() else ""
        if current != text:
            print(f"{args.output} is outdated; run scripts/export_openapi.py", file=sys.stderr)
            return 1
        print(f"{args.output} is up to date")
        return 0
    args.output.write_text(text, encoding="utf-8")
    print(f"wrote {args.output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
