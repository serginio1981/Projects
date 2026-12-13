"""The README tables are the ones the code generates, and the README keeps its notices."""

from __future__ import annotations

import re

import pytest

from support import PIPELINE_DIR, run_cli

README = (PIPELINE_DIR / "README.md").read_text(encoding="utf-8")


@pytest.mark.parametrize("args", [("phantom", "--list-parameters"),
                                  ("deidentify", "--list-rules")])
def test_generated_table_matches(args: tuple[str, str]) -> None:
    label = " ".join(args)
    match = re.search(rf"<!-- BEGIN generated: {re.escape(label)} -->\n(.*?)\n"
                      rf"<!-- END generated: {re.escape(label)} -->", README, re.S)
    assert match, f"markers for {label!r} not found"
    assert match.group(1) == run_cli(*args, check=True).stdout.strip()


def test_notices_are_present() -> None:
    assert ("Prototipo de investigación. No es un dispositivo médico. "
            "No usar para decisiones clínicas.") in README
    assert "no garantiza la anonimización" in README.lower()
    assert "## Límites / no implementado" in README
    assert "ilustrativo" in README
