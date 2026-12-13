"""STARKPEL case-preparation pipeline.

Research prototype. Not a medical device. Not for clinical decisions.

Subcommands (see :mod:`starkpel_pipeline.cli`): ``keys generate``, ``phantom``, ``deidentify``,
``segment`` (interface only, not implemented), ``bundle`` and ``verify``.
"""

from __future__ import annotations

__all__ = ["TOOL_NAME", "__version__"]

#: Version of the pipeline (SemVer). Written into manifests, reports and attestations.
__version__ = "0.1.0"

#: Name of the tool as written into manifests, reports and attestations.
TOOL_NAME = "starkpel-pipeline"
