"""Command line: ``starkpel-pipeline <command>``.

Exit codes: 0 success; 1 the operation failed or the bundle did not verify; 2 usage error;
3 the command is not implemented (``segment``).

Messages never contain values of identifying DICOM attributes or key material.
"""

from __future__ import annotations

import argparse
import json
import logging
import sys
from collections.abc import Sequence
from pathlib import Path

from . import TOOL_NAME, __version__
from .bundle import BundleBuildError, build_bundle
from .contracts import ContractsNotFoundError
from .deid import (
    DEFAULT_ALLOWED_MODALITIES,
    DEFAULT_ALLOWED_SOP_CLASSES,
    DeidError,
    DeidOptions,
    deidentify,
    rules_markdown_table,
)
from .fsutil import OutputDirError
from .keys import KeyFileError, generate_keypair, load_public_key
from .phantom import (
    PARAMETER_SPECS,
    PhantomError,
    PhantomParams,
    build_phantom,
    write_phantom_draft,
)
from .segment import (
    NotImplementedSegmentation,
    SegmentationNotImplementedError,
    SegmentationRequest,
)
from .verify import verify_bundle

__all__ = ["EXIT_FAILED", "EXIT_NOT_IMPLEMENTED", "EXIT_OK", "EXIT_USAGE", "main"]

EXIT_OK = 0
EXIT_FAILED = 1
EXIT_USAGE = 2
EXIT_NOT_IMPLEMENTED = 3

_EXPECTED_ERRORS = (
    BundleBuildError,
    ContractsNotFoundError,
    DeidError,
    KeyFileError,
    OutputDirError,
    PhantomError,
    ValueError,
)


def _option(name: str) -> str:
    return "--" + name.replace("_", "-")


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog=TOOL_NAME,
        description="STARKPEL case preparation. Research prototype; not a medical device; "
                    "not for clinical decisions.",
    )
    parser.add_argument("--version", action="version", version=f"{TOOL_NAME} {__version__}")
    parser.add_argument("-v", "--verbose", action="store_true", help="log progress to stderr")
    sub = parser.add_subparsers(dest="command", required=True)

    # keys ------------------------------------------------------------------------------------
    keys = sub.add_parser("keys", help="bundle-signing keys")
    keys_sub = keys.add_subparsers(dest="keys_command", required=True)
    gen = keys_sub.add_parser(
        "generate",
        help="create an Ed25519 key pair (private key 0600, outside any repository)",
    )
    gen.add_argument("--out", required=True, type=Path, help="directory for the key files")
    gen.add_argument("--name", default="bundle_signing", help="base name of the key files")
    gen.add_argument("--allow-inside-git-worktree", action="store_true",
                     help="allow writing the private key inside a git working tree "
                          "(not recommended)")

    # phantom ---------------------------------------------------------------------------------
    ph = sub.add_parser(
        "phantom",
        help="generate the synthetic 4D left-ventricle phantom as an unsigned bundle draft",
        description="All default parameter values are illustrative and have no clinical "
                    "source.",
    )
    ph.add_argument("--out", type=Path, help="output directory (must not exist or be empty)")
    ph.add_argument("--list-parameters", action="store_true",
                    help="print the parameter table (Markdown) and exit")
    defaults = PhantomParams()
    for spec in PARAMETER_SPECS:
        default = getattr(defaults, spec.name)
        ph.add_argument(
            _option(spec.name),
            dest=spec.name,
            type=type(default),
            default=default,
            metavar=spec.unit.upper() if spec.unit not in {"-", ""} else "N",
            help=f"{spec.help} [{spec.minimum}..{spec.maximum} {spec.unit}; "
                 f"default {default}, illustrative]",
        )
    ph.add_argument("--case-id", default=None,
                    help="case_id (UUID); default: derived from the geometry parameters")
    ph.add_argument("--title", default=defaults.title, help="title of the case")

    # deidentify ------------------------------------------------------------------------------
    de = sub.add_parser(
        "deidentify",
        help="de-identify DICOM files (declared subset of the basic confidentiality profile; "
             "does not guarantee anonymisation)",
    )
    de.add_argument("--in", dest="in_dir", type=Path, help="input directory (read only)")
    de.add_argument("--out", type=Path, help="output directory (must not exist or be empty)")
    de.add_argument("--secret-file", type=Path,
                    help="local secret (>= 32 bytes) for UIDs, pseudonyms and date shifts")
    de.add_argument("--dates", choices=("shift", "remove"), default="shift",
                    help="shift dates per patient (default) or remove their values")
    de.add_argument("--allow-sop-class", action="append", default=[], metavar="UID",
                    help="add a SOP class UID to the allow-list (repeatable)")
    de.add_argument("--allow-modality", action="append", default=[], metavar="CODE",
                    help="add a modality to the allow-list (repeatable)")
    de.add_argument("--require-burned-in-attribute", action="store_true",
                    help="reject objects whose Burned In Annotation is not explicitly NO")
    de.add_argument("--list-rules", action="store_true",
                    help="print the attribute rule table (Markdown) and exit")

    # segment ---------------------------------------------------------------------------------
    sg = sub.add_parser("segment", help="NOT IMPLEMENTED: series -> surfaces and mesh")
    sg.add_argument("--in", dest="in_dir", type=Path, required=True,
                    help="de-identified series directory")
    sg.add_argument("--out", type=Path, required=True, help="unsigned bundle draft directory")
    sg.add_argument("--attestation", type=Path, default=None,
                    help="deid-attestation.json of the series")

    # bundle ----------------------------------------------------------------------------------
    bu = sub.add_parser("bundle", help="sign an unsigned draft into a case bundle")
    bu.add_argument("--in", dest="in_dir", type=Path, required=True, help="unsigned draft")
    bu.add_argument("--key", type=Path, required=True, help="private key (PKCS#8 PEM, 0600)")
    bu.add_argument("--out", type=Path, required=True,
                    help="bundle directory (must not exist or be empty)")
    bu.add_argument("--created-at", default=None,
                    help="created_at (RFC 3339 UTC, e.g. 2026-01-15T14:30:00Z); default: now")

    # verify ----------------------------------------------------------------------------------
    ve = sub.add_parser("verify", help="verify a case bundle independently")
    ve.add_argument("--bundle", type=Path, required=True, help="bundle directory")
    ve.add_argument("--pubkey", type=Path, required=True,
                    help="public key: <name>.pub.json from 'keys generate', or 64 hex chars")
    ve.add_argument("--expect-manifest-sha256", default=None, metavar="HEX",
                    help="also require this SHA-256 of manifest.json (step 5)")
    ve.add_argument("--json", action="store_true", help="print the report as JSON")
    return parser


def _cmd_keys(args: argparse.Namespace) -> int:
    paths = generate_keypair(args.out, args.name,
                             allow_inside_git_worktree=args.allow_inside_git_worktree)
    print(f"key_id: {paths.key_id}")
    print(f"public key (hex): {paths.public_key_hex_value}")
    print(f"private key: {paths.private_key} (mode 0600; keep it inside the institution)")
    print(f"public key: {paths.public_key_json}")
    print(f"public key (hex file): {paths.public_key_hex}")
    return EXIT_OK


def _cmd_phantom(args: argparse.Namespace) -> int:
    if args.list_parameters:
        print(_parameters_table())
        return EXIT_OK
    if args.out is None:
        print("error: phantom needs --out", file=sys.stderr)
        return EXIT_USAGE
    values = {spec.name: getattr(args, spec.name) for spec in PARAMETER_SPECS}
    params = PhantomParams(**values, case_id=args.case_id, title=args.title)
    phantom = build_phantom(params)
    write_phantom_draft(phantom, args.out)
    s = phantom.summary
    print(f"unsigned draft written to {args.out}")
    print(f"case_id: {phantom.case_id}")
    print(f"surfaces: {s['surface_vertex_count']} vertices, {s['surface_triangle_count']} "
          f"triangles, {params.phase_count} phases")
    print(f"mesh: {s['mesh_node_count']} nodes, {s['mesh_tetrahedron_count']} tetrahedra, "
          f"{s['mesh_fixed_node_count']} fixed")
    vols = s["cavity_volume_ml_by_phase"]
    print(f"cavity volume: {vols[0]} ml at end-diastole, {min(vols)} ml minimum")
    print("all parameter values are illustrative and have no clinical source")
    return EXIT_OK


def _parameters_table() -> str:
    defaults = PhantomParams()
    lines = [
        "| Parámetro (`--opción`) | Unidad | Valor por defecto (ilustrativo, sin fuente "
        "clínica) | Rango admitido | Descripción |",
        "|---|---|---|---|---|",
    ]
    for spec in PARAMETER_SPECS:
        lines.append(
            f"| `{_option(spec.name)}` | {spec.unit} | {getattr(defaults, spec.name)} | "
            f"{spec.minimum} – {spec.maximum} | {spec.doc_es} |"
        )
    return "\n".join(lines)


def _cmd_deidentify(args: argparse.Namespace) -> int:
    if args.list_rules:
        print(rules_markdown_table())
        return EXIT_OK
    missing = [n for n, v in (("--in", args.in_dir), ("--out", args.out),
                              ("--secret-file", args.secret_file)) if v is None]
    if missing:
        print(f"error: deidentify needs {', '.join(missing)}", file=sys.stderr)
        return EXIT_USAGE
    options = DeidOptions(
        dates=args.dates,
        allowed_sop_classes=tuple(dict.fromkeys(
            [*DEFAULT_ALLOWED_SOP_CLASSES, *args.allow_sop_class])),
        allowed_modalities=tuple(dict.fromkeys(
            [*DEFAULT_ALLOWED_MODALITIES, *args.allow_modality])),
        require_burned_in_attribute=args.require_burned_in_attribute,
    )
    result = deidentify(args.in_dir, args.out, args.secret_file, options)
    inp = result.report["input"]
    print(f"entries seen: {inp['entries_seen']}; accepted: {inp['instances_accepted']}; "
          f"rejected: {inp['instances_rejected']}")
    for reason, count in result.report["rejected_by_reason"].items():
        print(f"  rejected ({reason}): {count}")
    print(f"report: {args.out / 'deid-report.json'}")
    if result.attestation is None:
        print("no attestation: no object was accepted", file=sys.stderr)
        return EXIT_FAILED
    print(f"attestation: {args.out / 'deid-attestation.json'}")
    print("review the output visually for burned-in text before it leaves the institution; "
          "this step does not guarantee anonymisation")
    return EXIT_OK


def _cmd_segment(args: argparse.Namespace) -> int:
    try:
        NotImplementedSegmentation().run(
            SegmentationRequest(args.in_dir, args.out, args.attestation)
        )
    except SegmentationNotImplementedError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return EXIT_NOT_IMPLEMENTED
    return EXIT_OK  # pragma: no cover - unreachable with the only implementation


def _cmd_bundle(args: argparse.Namespace) -> int:
    result = build_bundle(args.in_dir, args.key, args.out, created_at=args.created_at)
    print(f"bundle written to {result.out_dir}")
    print(f"case_id: {result.case_id}  case_version: {result.case_version}")
    print(f"key_id: {result.key_id}")
    print(f"manifest_sha256: {result.manifest_sha256}")
    return EXIT_OK


def _cmd_verify(args: argparse.Namespace) -> int:
    try:
        key = load_public_key(args.pubkey)
    except KeyFileError as exc:
        print(f"error: public key rejected: {exc}", file=sys.stderr)
        return EXIT_FAILED
    report = verify_bundle(args.bundle, {key.key_id: key},
                           expected_manifest_sha256=args.expect_manifest_sha256)
    if args.json:
        print(json.dumps(report.to_json(), indent=2))
    elif report.ok:
        print(f"OK: bundle verified (steps passed: {report.passed_steps}; "
              f"skipped: {report.skipped_steps or 'none'})")
        print(f"manifest_sha256: {report.manifest_sha256}")
        for warning in report.warnings:
            print(f"warning: {warning}")
    else:
        info = report.to_json()
        print(f"FAILED at step {report.failed_step} ({info['failed_check']}): {report.code}")
        for detail in report.details:
            print(f"  {detail}")
    return EXIT_OK if report.ok else EXIT_FAILED


def main(argv: Sequence[str] | None = None) -> int:
    """Entry point; returns the exit code."""
    parser = _build_parser()
    args = parser.parse_args(argv)
    logging.basicConfig(
        level=logging.INFO if args.verbose else logging.WARNING,
        format="%(levelname)s %(name)s: %(message)s",
        stream=sys.stderr,
    )
    handlers = {
        "keys": _cmd_keys,
        "phantom": _cmd_phantom,
        "deidentify": _cmd_deidentify,
        "segment": _cmd_segment,
        "bundle": _cmd_bundle,
        "verify": _cmd_verify,
    }
    try:
        return handlers[args.command](args)
    except _EXPECTED_ERRORS as exc:
        print(f"error: {exc}", file=sys.stderr)
        return EXIT_FAILED


if __name__ == "__main__":  # pragma: no cover
    sys.exit(main())
