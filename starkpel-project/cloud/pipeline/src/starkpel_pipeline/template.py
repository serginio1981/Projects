"""Procedure template of the reference scenario (septal myectomy rehearsal on the phantom).

Data, not code (``contracts/jsonschema/procedure-template.schema.json``). The content is a
demonstration: it is not clinically validated (``clinically_validated`` = false) and the
warning threshold is a placeholder without clinical meaning (``demo_values`` = true).
"""

from __future__ import annotations

from typing import Any

__all__ = ["reference_template"]

_SQRT_HALF = 0.7071068  # cos(45 deg) = sin(45 deg), rounded; unit within 1e-3 as required


def reference_template(
    *, rest_phase_index: int, conduction_landmark_id: str, mitral_landmark_id: str
) -> dict[str, Any]:
    """Return the septal-myectomy demonstration template.

    ``rest_phase_index`` is the phase of the tetrahedral mesh; the contract requires the
    recommended rehearsal phase to be equal to it.
    """
    return {
        "template_format": 1,
        "template_id": "septal_myectomy",
        "template_version": 1,
        "title": "Septal myectomy rehearsal (demonstration template, synthetic phantom)",
        "clinically_validated": False,
        "tools_enabled": [
            "navigate", "clip", "measure", "annotate", "retract", "resect", "incise",
        ],
        "rehearsal": {
            "allowed": True,
            "recommended_phase_index": rest_phase_index,
            "motion_scale": 0.5,
        },
        "views": [
            {
                "id": "default",
                "label": "Default",
                "model_transform": {
                    "translation": [0.0, 0.15, 0.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                    "scale": 1.0,
                },
            },
            {
                # +90 deg about X: the base of the ventricle faces the operator (+Z).
                "id": "view_from_base",
                "label": "View from the base (illustrative)",
                "model_transform": {
                    "translation": [0.0, 0.18, 0.0],
                    "rotation": [_SQRT_HALF, 0.0, 0.0, _SQRT_HALF],
                    "scale": 1.5,
                },
            },
            {
                # -90 deg about Y: the septal side (+X in the case frame) faces the operator.
                "id": "septal_side",
                "label": "Septal side (illustrative)",
                "model_transform": {
                    "translation": [0.0, 0.15, 0.0],
                    "rotation": [0.0, -_SQRT_HALF, 0.0, _SQRT_HALF],
                    "scale": 1.5,
                },
            },
        ],
        "default_view": "default",
        "steps": [
            {
                "id": "review_motion",
                "title": "Review the motion",
                "mode": "function",
                "tool": "navigate",
                "instructions": "Play the cycle and look at the narrowing of the outflow "
                                "region by the septal bulge.",
            },
            {
                "id": "measure_septum",
                "title": "Measure the septum",
                "mode": "rehearsal",
                "tool": "measure",
                "instructions": "Measure the basal septal thickness and the distance to the "
                                "conduction risk zone.",
            },
            {
                "id": "resect",
                "title": "Rehearse the resection",
                "mode": "rehearsal",
                "tool": "resect",
                "instructions": "Arm the tool, then mark and remove the planned volume. "
                                "Watch the residual thickness.",
            },
            {
                "id": "review_result",
                "title": "Review the result",
                "mode": "rehearsal",
                "tool": "measure",
                "instructions": "Check the residual thickness and the resected volume, then "
                                "record the final plan.",
            },
        ],
        "measurement_definitions": [
            {
                "id": "septal_thickness_basal",
                "label": "Basal septal thickness",
                "kind": "wall_thickness",
                "landmark_id": None,
                "required_for_plan": True,
            },
            {
                "id": "resected_volume",
                "label": "Resected volume",
                "kind": "volume",
                "landmark_id": None,
                "required_for_plan": True,
            },
            {
                "id": "residual_thickness",
                "label": "Residual septal thickness",
                "kind": "wall_thickness",
                "landmark_id": None,
                "required_for_plan": True,
            },
            {
                "id": "distance_to_conduction_zone",
                "label": "Distance to the conduction risk zone",
                "kind": "distance_to_landmark",
                "landmark_id": conduction_landmark_id,
                "required_for_plan": False,
            },
            {
                "id": "distance_to_mitral_apparatus",
                "label": "Distance to the mitral apparatus region",
                "kind": "distance_to_landmark",
                "landmark_id": mitral_landmark_id,
                "required_for_plan": False,
            },
        ],
        "annotation_vocabulary": [
            {"id": "planned_entry", "label": "Planned entry point", "kind": "marker"},
            {"id": "resection_area", "label": "Resection area", "kind": "region"},
            {"id": "finding", "label": "Finding", "kind": "finding"},
        ],
        "plan_approaches": [
            {"id": "transaortic", "label": "Transaortic"},
            {"id": "other", "label": "Other"},
        ],
        "warning_thresholds": {
            "min_residual_thickness_mm": 8.0,
            "demo_values": True,
        },
    }
