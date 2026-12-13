"""Segmentation stage: interface only, NOT IMPLEMENTED.

Turning a de-identified imaging series into per-phase surfaces and a tetrahedral mesh needs
segmentation models and data validated for that purpose, which this prototype does not have.
The stage is declared here so that its inputs and outputs are explicit; the only
implementation raises :class:`SegmentationNotImplementedError` and the ``segment`` subcommand
exits with an error that says why.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
from typing import Protocol

__all__ = [
    "NOT_IMPLEMENTED_MESSAGE",
    "NotImplementedSegmentation",
    "SegmentationNotImplementedError",
    "SegmentationRequest",
    "SegmentationStage",
]

NOT_IMPLEMENTED_MESSAGE = (
    "segment is not implemented: converting a real imaging series into per-phase surfaces "
    "and a tetrahedral mesh requires segmentation models and data validated for this "
    "purpose, which this research prototype does not have. Nothing was read or written. "
    "Use 'starkpel-pipeline phantom' to produce a synthetic case."
)


class SegmentationNotImplementedError(NotImplementedError):
    """Raised by the only available segmentation stage."""


@dataclass(frozen=True)
class SegmentationRequest:
    """Input of the stage.

    ``series_dir``: a series written by ``deidentify`` (one multiphase series, de-identified,
    inside the institution). ``out_dir``: where an unsigned bundle draft would be written,
    with the layout that ``phantom`` produces (``bundle-draft.json`` + ``blobs/``): per-phase
    surfaces (``f32 [phases][vertices][3]`` and ``u32 [triangles][3]``), a tetrahedral mesh
    at one declared rest phase, fixed nodes and landmarks, with
    ``source.kind = deidentified_study`` and the de-identification attestation.
    """

    series_dir: Path
    out_dir: Path
    attestation_path: Path | None = None


class SegmentationStage(Protocol):
    """A segmentation implementation (extension point)."""

    def run(self, request: SegmentationRequest) -> None:
        """Write an unsigned bundle draft for ``request`` or raise."""
        ...


class NotImplementedSegmentation:
    """The only stage available: refuses every request."""

    def run(self, request: SegmentationRequest) -> None:
        """Always raises :class:`SegmentationNotImplementedError`."""
        raise SegmentationNotImplementedError(NOT_IMPLEMENTED_MESSAGE)
