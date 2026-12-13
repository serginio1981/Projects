"""De-identification on synthetic DICOM objects created here with pydicom (never real files).

Every identifying value is a synthetic token that contains ``IDENT`` so that the tests can
look for any leak in output files, reports and console output by plain substring search.
"""

from __future__ import annotations

import datetime as dt
import hashlib
import json
import os
import pathlib
import re
import warnings
from dataclasses import dataclass, field
from typing import Any

import pydicom
import pytest
from pydicom.dataset import Dataset, FileMetaDataset
from pydicom.sequence import Sequence
from pydicom.uid import (
    CTImageStorage,
    EncapsulatedPDFStorage,
    ExplicitVRLittleEndian,
    ImplicitVRLittleEndian,
    MRImageStorage,
    SecondaryCaptureImageStorage,
)

from starkpel_pipeline.deid import RULES, DeidError, DeidOptions, deidentify
from support import run_cli, schema_validator

TOKEN = "IDENT"

# Identifying values of the synthetic patients (all made up; they only carry the token).
PATIENT_A = {"name": "IDENT^NAME^A7F3", "id": "IDENT-PID-0001", "birth": "19700101"}
PATIENT_B = {"name": "IDENT^NAME^B2C9", "id": "IDENT-PID-0002", "birth": "19800202"}


def uid(n: int) -> str:
    """Deterministic synthetic UID under the UUID-derived root 2.25 (no organisation)."""
    return f"2.25.{10**30 + n}"


@dataclass
class Spec:
    patient: dict[str, str]
    study: str
    series: str
    sop: str
    study_date: str = "20240315"
    modality: str = "CT"
    sop_class: str = str(CTImageStorage)
    burned_in: str | None = "NO"
    references: list[str] = field(default_factory=list)
    extra: dict[str, Any] = field(default_factory=dict)


def make_dataset(spec: Spec) -> Dataset:
    meta = FileMetaDataset()
    meta.MediaStorageSOPClassUID = spec.sop_class
    meta.MediaStorageSOPInstanceUID = spec.sop
    meta.TransferSyntaxUID = ExplicitVRLittleEndian
    ds = Dataset()
    ds.file_meta = meta
    ds.SOPClassUID = spec.sop_class
    ds.SOPInstanceUID = spec.sop
    ds.StudyInstanceUID = spec.study
    ds.SeriesInstanceUID = spec.series
    ds.FrameOfReferenceUID = spec.series + ".1"
    ds.Modality = spec.modality
    ds.PatientName = spec.patient["name"]
    ds.PatientID = spec.patient["id"]
    ds.PatientBirthDate = spec.patient["birth"]
    ds.PatientSex = "O"
    ds.PatientAge = "054Y"
    ds.PatientAddress = "IDENT street 1"
    ds.OtherPatientIDs = "IDENT-OTHER-9"
    ds.StudyDate = spec.study_date
    ds.SeriesDate = spec.study_date
    ds.StudyTime = "101500"
    ds.AcquisitionDateTime = spec.study_date + "101530.25"
    ds.AccessionNumber = "IDENT-ACC-77"
    ds.StudyID = "IDENT-STUDY-5"
    ds.StudyDescription = "IDENT study description"
    ds.SeriesDescription = "IDENT series description"
    ds.ReferringPhysicianName = "IDENT^REFERRER"
    ds.PerformingPhysicianName = "IDENT^PERFORMER"
    ds.OperatorsName = "IDENT^OPERATOR"
    ds.InstitutionName = "IDENT Synthetic Institution"
    ds.InstitutionAddress = "IDENT institution address"
    ds.StationName = "IDENT-STATION"
    ds.DeviceSerialNumber = "IDENT-SERIAL-123"
    ds.Manufacturer = "SyntheticVendor"
    if spec.burned_in is not None:
        ds.BurnedInAnnotation = spec.burned_in
    # Nested items: a person name and a date inside a sequence the rules do not list.
    observer = Dataset()
    observer.VerifyingObserverName = "IDENT^OBSERVER"
    observer.VerificationDateTime = spec.study_date + "120000"
    ds.VerifyingObserverSequence = Sequence([observer])
    if spec.references:
        items = []
        for ref in spec.references:
            item = Dataset()
            item.ReferencedSOPClassUID = spec.sop_class
            item.ReferencedSOPInstanceUID = ref
            items.append(item)
        ds.ReferencedImageSequence = Sequence(items)
    # Private attributes, an overlay attribute and a curve-group attribute.
    block = ds.private_block(0x0011, "SYNTHETIC VENDOR", create=True)
    block.add_new(0x01, "LO", "IDENT-PRIVATE-VALUE")
    block.add_new(0x02, "UI", spec.sop + ".99")
    ds.add_new(0x60000022, "LO", "IDENT overlay description")
    ds.add_new(0x50000022, "LO", "IDENT curve description")
    # Minimal image.
    ds.SamplesPerPixel = 1
    ds.PhotometricInterpretation = "MONOCHROME2"
    ds.Rows = 4
    ds.Columns = 4
    ds.BitsAllocated = 16
    ds.BitsStored = 12
    ds.HighBit = 11
    ds.PixelRepresentation = 0
    ds.PixelData = bytes(range(32))
    for keyword, value in spec.extra.items():
        setattr(ds, keyword, value)
    return ds


def write_dataset(path: pathlib.Path, ds: Dataset) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    ds.save_as(path, enforce_file_format=True)


STUDY_A, SERIES_A = uid(1), uid(2)
STUDY_A2, SERIES_A2 = uid(3), uid(4)
STUDY_B, SERIES_B = uid(5), uid(6)
SOP_A = [uid(100 + k) for k in range(3)]


def accepted_specs() -> dict[str, Spec]:
    """Objects that must be accepted, keyed by their input file name (which contains a token
    on purpose: file names must not reach outputs or reports)."""
    return {
        "IDENT-NAME-A7F3/ct_001.dcm": Spec(PATIENT_A, STUDY_A, SERIES_A, SOP_A[0]),
        "IDENT-NAME-A7F3/ct_002.dcm": Spec(PATIENT_A, STUDY_A, SERIES_A, SOP_A[1],
                                           references=[SOP_A[0]]),
        "IDENT-NAME-A7F3/ct_003.dcm": Spec(PATIENT_A, STUDY_A, SERIES_A, SOP_A[2],
                                           references=[SOP_A[0], SOP_A[1]]),
        # Second study of the same patient, 17 days later.
        "IDENT-NAME-A7F3/later/mr_001.dcm": Spec(
            PATIENT_A, STUDY_A2, SERIES_A2, uid(200), study_date="20240401", modality="MR",
            sop_class=str(MRImageStorage)),
        # Another patient, without the Burned In Annotation attribute.
        "other/IDENT-PID-0002.dcm": Spec(PATIENT_B, STUDY_B, SERIES_B, uid(300),
                                         burned_in=None),
    }


def rejected_specs() -> dict[str, tuple[Spec, str]]:
    return {
        "burned/IDENT-1.dcm": (Spec(PATIENT_A, STUDY_A, SERIES_A, uid(400), burned_in="YES"),
                               "burned_in_annotation_declared"),
        "sc/capture.dcm": (Spec(PATIENT_A, STUDY_A, uid(7), uid(401), modality="OT",
                                sop_class=str(SecondaryCaptureImageStorage)),
                           "sop_class_not_allowed"),
        "doc/report.dcm": (Spec(PATIENT_A, STUDY_A, uid(8), uid(402), modality="DOC",
                                sop_class=str(EncapsulatedPDFStorage)),
                           "sop_class_not_allowed"),
        "us/us.dcm": (Spec(PATIENT_A, STUDY_A, uid(9), uid(403), modality="US"),
                      "modality_not_allowed"),
        "face/face.dcm": (Spec(PATIENT_A, STUDY_A, uid(10), uid(404),
                               extra={"RecognizableVisualFeatures": "YES"}),
                          "recognizable_visual_features_declared"),
        "dup/copy.dcm": (Spec(PATIENT_A, STUDY_A, SERIES_A, SOP_A[0]),
                         "duplicate_sop_instance"),
    }


def build_input(root: pathlib.Path, *, rejected: bool = True) -> pathlib.Path:
    for rel, spec in accepted_specs().items():
        write_dataset(root / rel, make_dataset(spec))
    if rejected:
        for rel, (spec, _) in rejected_specs().items():
            write_dataset(root / rel, make_dataset(spec))
        (root / "notes" / "IDENT-readme.txt").parent.mkdir(parents=True, exist_ok=True)
        (root / "notes" / "IDENT-readme.txt").write_text("IDENT plain text, not DICOM\n")
        (root / "links").mkdir()
        (root / "links" / "IDENT-link.dcm").symlink_to(root / "IDENT-NAME-A7F3" / "ct_001.dcm")
    return root


def snapshot(root: pathlib.Path) -> dict[str, tuple[int, str]]:
    out = {}
    for dirpath, dirnames, filenames in os.walk(root):
        for name in dirnames + filenames:
            p = pathlib.Path(dirpath) / name
            st = os.lstat(p)
            digest = "" if not p.is_file() or p.is_symlink() else hashlib.sha256(
                p.read_bytes()).hexdigest()
            out[str(p.relative_to(root))] = (st.st_mode, digest)
    return out


def new_secret(path: pathlib.Path, seed: bytes) -> pathlib.Path:
    path.write_bytes(hashlib.sha256(seed).digest() + hashlib.sha256(seed + b"2").digest())
    path.chmod(0o600)
    return path


def read_outputs(out: pathlib.Path) -> dict[str, Dataset]:
    return {str(p.relative_to(out)): pydicom.dcmread(p)
            for p in sorted((out / "dicom").rglob("*.dcm"))}


def all_elements(ds: Dataset) -> list[Any]:
    found: list[Any] = []

    def walk(item: Dataset) -> None:
        for elem in item:
            found.append(elem)
            if elem.VR == "SQ":
                for sub in elem.value:
                    walk(sub)

    walk(ds)
    return found


def by_original_sop(outputs: dict[str, Dataset], secret: bytes) -> dict[str, Dataset]:
    from starkpel_pipeline.deid import derive_uid

    index = {str(ds.SOPInstanceUID): ds for ds in outputs.values()}
    return {sop: index[derive_uid(secret, sop)]
            for sop in [s.sop for s in accepted_specs().values()]}


@dataclass
class Run:
    input: pathlib.Path
    out: pathlib.Path
    secret: bytes
    before: dict[str, tuple[int, str]]
    stdout: str
    stderr: str
    returncode: int


@pytest.fixture(scope="module")
def run(tmp_path_factory: pytest.TempPathFactory) -> Run:
    base = tmp_path_factory.mktemp("deid")
    inp = build_input(base / "input")
    before = snapshot(inp)
    secret = new_secret(base / "secret.bin", b"secret one")
    proc = run_cli("-v", "deidentify", "--in", str(inp), "--out", str(base / "out"),
                   "--secret-file", str(secret))
    return Run(inp, base / "out", secret.read_bytes(), before, proc.stdout, proc.stderr,
               proc.returncode)


# --- identifiers -----------------------------------------------------------------------------


def test_run_accepts_and_rejects_the_expected_objects(run: Run) -> None:
    assert run.returncode == 0, run.stderr
    report = json.loads((run.out / "deid-report.json").read_text(encoding="utf-8"))
    assert report["input"]["instances_accepted"] == len(accepted_specs())
    expected_reasons: dict[str, int] = {}
    for _, reason in rejected_specs().values():
        expected_reasons[reason] = expected_reasons.get(reason, 0) + 1
    expected_reasons["unreadable_or_not_dicom"] = 1
    expected_reasons["not_a_regular_file"] = 1
    assert report["rejected_by_reason"] == dict(sorted(expected_reasons.items()))
    assert len(read_outputs(run.out)) == len(accepted_specs())
    assert report["input"]["accepted_without_burned_in_attribute"] == 1


def test_identifiers_disappear(run: Run) -> None:
    outputs = read_outputs(run.out)
    for rel, ds in outputs.items():
        raw = (run.out / rel).read_bytes()
        assert TOKEN.encode() not in raw, rel
        for spec in accepted_specs().values():
            for original in (spec.study, spec.series, spec.sop):
                assert original.encode() not in raw
        assert ds.PatientName == "ANONYMIZED"
        assert re.fullmatch(r"SPK-[0-9A-F]{16}", ds.PatientID)
        assert ds.PatientBirthDate in (None, "")
        assert ds.PatientSex in (None, "")
        assert ds.ReferringPhysicianName in (None, "")
        assert ds.AccessionNumber in (None, "")
        for keyword in ("PatientAddress", "OtherPatientIDs", "PatientAge", "InstitutionName",
                        "InstitutionAddress", "StationName", "DeviceSerialNumber",
                        "OperatorsName", "PerformingPhysicianName", "StudyDescription",
                        "SeriesDescription"):
            assert keyword not in ds, keyword
        # Person names elsewhere (also in nested items) are removed or empty.
        names = [e for e in all_elements(ds) if e.VR == "PN" and e.keyword != "PatientName"]
        assert all(e.value in (None, "") for e in names)
        assert "VerifyingObserverName" not in ds.VerifyingObserverSequence[0]
        assert ds.PatientIdentityRemoved == "YES"
        assert ds.LongitudinalTemporalInformationModified == "MODIFIED"
        assert "not validated" in " ".join(ds.DeidentificationMethod)
        assert ds.Manufacturer == "SyntheticVendor"  # not an identifier: kept
        assert ds.PixelData == bytes(range(32))


def test_private_overlay_and_curve_attributes_are_removed(run: Run) -> None:
    for ds in read_outputs(run.out).values():
        for elem in all_elements(ds):
            assert not elem.tag.is_private
            assert not (0x5000 <= elem.tag.group <= 0x50FF)
            assert not (0x6000 <= elem.tag.group <= 0x60FF)


def test_uids_are_remapped_consistently(run: Run) -> None:
    outputs = by_original_sop(read_outputs(run.out), run.secret)
    a = [outputs[sop] for sop in SOP_A]
    assert len({str(ds.SeriesInstanceUID) for ds in a}) == 1
    assert len({str(ds.StudyInstanceUID) for ds in a}) == 1
    assert len({str(ds.FrameOfReferenceUID) for ds in a}) == 1
    assert len({str(ds.SOPInstanceUID) for ds in a}) == 3
    # Cross-file references point to the new UIDs of the referenced instances.
    assert a[1].ReferencedImageSequence[0].ReferencedSOPInstanceUID == a[0].SOPInstanceUID
    assert [i.ReferencedSOPInstanceUID for i in a[2].ReferencedImageSequence] == [
        a[0].SOPInstanceUID, a[1].SOPInstanceUID]
    later = outputs[accepted_specs()["IDENT-NAME-A7F3/later/mr_001.dcm"].sop]
    assert later.StudyInstanceUID != a[0].StudyInstanceUID
    for ds in outputs.values():
        for value in (ds.StudyInstanceUID, ds.SeriesInstanceUID, ds.SOPInstanceUID):
            assert re.fullmatch(r"2\.25\.(0|[1-9][0-9]*)", value)
            assert len(value) <= 64
        assert ds.SOPClassUID in (CTImageStorage, MRImageStorage)  # DICOM-defined: kept
        assert ds.file_meta.MediaStorageSOPInstanceUID == ds.SOPInstanceUID
        assert ds.file_meta.TransferSyntaxUID == ExplicitVRLittleEndian


def test_same_secret_gives_same_uids_and_other_secret_changes_them(
    run: Run, tmp_path: pathlib.Path,
) -> None:
    same = new_secret(tmp_path / "same.bin", b"secret one")
    other = new_secret(tmp_path / "other.bin", b"secret two")
    deidentify(run.input, tmp_path / "same", same)
    deidentify(run.input, tmp_path / "other", other)
    first = {str(ds.SOPInstanceUID) for ds in read_outputs(run.out).values()}
    again = {str(ds.SOPInstanceUID) for ds in read_outputs(tmp_path / "same").values()}
    changed = read_outputs(tmp_path / "other")
    assert again == first
    assert not first & {str(ds.SOPInstanceUID) for ds in changed.values()}
    assert not {str(ds.SeriesInstanceUID) for ds in read_outputs(run.out).values()} & {
        str(ds.SeriesInstanceUID) for ds in changed.values()}
    # The pseudonym also depends on the secret.
    assert {ds.PatientID for ds in changed.values()}.isdisjoint(
        {ds.PatientID for ds in read_outputs(run.out).values()})


def test_dates_are_shifted_per_patient_preserving_intervals(run: Run) -> None:
    outputs = by_original_sop(read_outputs(run.out), run.secret)
    specs = {s.sop: s for s in accepted_specs().values()}

    def date(value: str) -> dt.date:
        return dt.datetime.strptime(value, "%Y%m%d").date()

    shifts: dict[str, set[int]] = {}
    for sop, ds in outputs.items():
        original = date(specs[sop].study_date)
        new = date(ds.StudyDate)
        shift = (original - new).days
        assert 365 <= shift <= 3650
        assert ds.SeriesDate == ds.StudyDate
        assert ds.AcquisitionDateTime == ds.StudyDate + "101530.25"
        assert ds.StudyTime == "101500"  # times of day are kept
        nested = ds.VerifyingObserverSequence[0].VerificationDateTime
        assert nested == ds.StudyDate + "120000"
        shifts.setdefault(specs[sop].patient["id"], set()).add(shift)
    # One shift per patient (the interval between the two studies of patient A is kept).
    assert all(len(v) == 1 for v in shifts.values())
    a = [ds for sop, ds in outputs.items() if specs[sop].patient is PATIENT_A]
    assert {(date(ds.StudyDate)) for ds in a}
    assert max(date(ds.StudyDate) for ds in a) - min(
        date(ds.StudyDate) for ds in a) == dt.timedelta(days=17)


def test_dates_can_be_removed_instead(run: Run, tmp_path: pathlib.Path) -> None:
    secret = new_secret(tmp_path / "s.bin", b"secret one")
    result = deidentify(run.input, tmp_path / "out", secret, DeidOptions(dates="remove"))
    assert result.attestation is not None
    assert result.attestation["actions"]["dates_shifted"] is False
    for ds in read_outputs(tmp_path / "out").values():
        for elem in all_elements(ds):
            if elem.VR in ("DA", "DT"):
                assert elem.value in (None, ""), elem.keyword
        assert ds.LongitudinalTemporalInformationModified == "REMOVED"


# --- rejections and options ------------------------------------------------------------------


def test_burned_in_objects_are_rejected_and_not_written(run: Run) -> None:
    report = json.loads((run.out / "deid-report.json").read_text(encoding="utf-8"))
    assert report["rejected_by_reason"]["burned_in_annotation_declared"] == 1
    written = {str(ds.SOPInstanceUID) for ds in read_outputs(run.out).values()}
    from starkpel_pipeline.deid import derive_uid

    burned = rejected_specs()["burned/IDENT-1.dcm"][0].sop
    assert derive_uid(run.secret, burned) not in written
    attestation = json.loads((run.out / "deid-attestation.json").read_text(encoding="utf-8"))
    assert attestation["burned_in_annotations"] == {"check": "declared_attribute_only",
                                                    "instances_rejected": 1}


def test_strict_burned_in_option_rejects_objects_without_the_attribute(
    run: Run, tmp_path: pathlib.Path,
) -> None:
    secret = new_secret(tmp_path / "s.bin", b"secret one")
    result = deidentify(run.input, tmp_path / "out", secret,
                        DeidOptions(require_burned_in_attribute=True))
    assert result.report["rejected_by_reason"]["burned_in_annotation_not_declared_no"] == 1
    assert result.report["input"]["instances_accepted"] == len(accepted_specs()) - 1


def test_allow_lists_can_be_extended_explicitly(run: Run, tmp_path: pathlib.Path) -> None:
    secret = new_secret(tmp_path / "s.bin", b"secret one")
    options = DeidOptions(
        allowed_sop_classes=(*DeidOptions().allowed_sop_classes,
                             str(SecondaryCaptureImageStorage)),
        allowed_modalities=(*DeidOptions().allowed_modalities, "OT"),
    )
    result = deidentify(run.input, tmp_path / "out", secret, options)
    assert result.report["input"]["instances_accepted"] == len(accepted_specs()) + 1
    assert result.report["options"]["default_allow_lists"] is False


# --- report, attestation, input, console ---------------------------------------------------


def test_report_and_attestation(run: Run) -> None:
    report_bytes = (run.out / "deid-report.json").read_bytes()
    attestation = json.loads((run.out / "deid-attestation.json").read_text(encoding="utf-8"))
    errors = list(schema_validator("deid-attestation").iter_errors(attestation))
    assert errors == []
    assert attestation["report_sha256"] == hashlib.sha256(report_bytes).hexdigest()
    assert attestation["input"] == {"series_count": 3, "instance_count": 5}
    assert attestation["profile"]["validated"] is False
    assert attestation["performed_on_premises"] is True
    assert attestation["actions"]["private_attributes_removed"] is True
    assert attestation["actions"]["dates_shifted"] is True
    # Distinct original UIDs of the accepted objects: 3 studies, 3 series, 3 frames of
    # reference, 5 instances. References reuse counted UIDs, SOP class UIDs are DICOM-defined
    # (kept) and the private UI attribute is removed before the UID step.
    assert attestation["actions"]["uids_remapped"] == 14
    report = json.loads(report_bytes)
    assert report["tool"]["name"] == "starkpel-pipeline"
    assert report["tool"]["version"]
    counts = report["counts"]
    assert counts["private_attributes_removed"] == 5 * 3  # creator + 2 values per instance
    assert counts["overlay_and_curve_attributes_removed"] == 5 * 2
    assert set(counts["per_rule"]) <= {r.keyword for r in RULES}
    assert counts["per_rule"]["PatientName"] == 5
    for entry in report["rejected"]:
        assert set(entry) == {"input_index", "input_ref", "reason"}
        assert re.fullmatch(r"[0-9a-f]{16}", entry["input_ref"])


def test_no_identifier_values_in_console_or_report(run: Run) -> None:
    for name in ("deid-report.json", "deid-attestation.json"):
        text = (run.out / name).read_text(encoding="utf-8")
        assert TOKEN not in text, name
        assert "A7F3" not in text
        assert "ct_001" not in text
        for spec in accepted_specs().values():
            assert spec.study not in text
            assert spec.sop not in text
    assert TOKEN not in run.stdout
    assert TOKEN not in run.stderr
    assert "A7F3" not in run.stdout + run.stderr
    assert "accepted" in run.stderr or "accepted" in run.stdout  # -v produced log lines


def test_input_directory_is_intact(run: Run) -> None:
    assert snapshot(run.input) == run.before
    assert not any(p.name.startswith(".") for p in run.input.iterdir())


def test_output_inside_input_and_short_secrets_are_refused(run: Run,
                                                           tmp_path: pathlib.Path) -> None:
    secret = new_secret(tmp_path / "s.bin", b"secret one")
    with pytest.raises(DeidError, match="outside the input"):
        deidentify(run.input, run.input / "out", secret)
    with pytest.raises(DeidError, match="outside the input"):
        deidentify(run.input, run.input.parent, secret)
    short = tmp_path / "short.bin"
    short.write_bytes(b"too short")
    with pytest.raises(DeidError, match="at least 32 bytes"):
        deidentify(run.input, tmp_path / "o2", short)
    assert not (tmp_path / "o2").exists()
    assert snapshot(run.input) == run.before


def test_only_rejected_objects_give_no_attestation_and_exit_1(tmp_path: pathlib.Path) -> None:
    inp = tmp_path / "in"
    spec, _ = rejected_specs()["burned/IDENT-1.dcm"]
    write_dataset(inp / "a.dcm", make_dataset(spec))
    secret = new_secret(tmp_path / "s.bin", b"secret one")
    proc = run_cli("deidentify", "--in", str(inp), "--out", str(tmp_path / "out"),
                   "--secret-file", str(secret))
    assert proc.returncode == 1
    assert (tmp_path / "out" / "deid-report.json").is_file()
    assert not (tmp_path / "out" / "deid-attestation.json").exists()
    assert TOKEN not in proc.stdout + proc.stderr


def test_every_rule_names_a_dictionary_keyword() -> None:
    keywords = [r.keyword for r in RULES]
    assert len(keywords) == len(set(keywords))
    for rule in RULES:
        assert rule.tag > 0
        assert rule.action in ("remove", "empty", "replace")


def test_library_warnings_do_not_leak_values(tmp_path: pathlib.Path) -> None:
    """pydicom warns about invalid values quoting them; those warnings must not reach the
    console (they are only counted in the report)."""
    from pydicom import config

    spec = Spec(PATIENT_A, uid(900), uid(901), uid(902))
    ds = make_dataset(spec)
    previous = config.settings.writing_validation_mode
    config.settings.writing_validation_mode = config.IGNORE
    try:
        # pydicom warns while the test builds the invalid object; not under test here.
        with warnings.catch_warnings():
            warnings.simplefilter("ignore")
            ds.StudyDate = "IDENT-BAD-DATE"
            ds.FrameOfReferenceUID = "1.2.IDENT.3"
            ds.PatientID = "IDENT-" + "X" * 80
            write_dataset(tmp_path / "in" / "a.dcm", ds)
    finally:
        config.settings.writing_validation_mode = previous
    secret = new_secret(tmp_path / "s.bin", b"secret one")
    proc = run_cli("-v", "deidentify", "--in", str(tmp_path / "in"), "--out",
                   str(tmp_path / "out"), "--secret-file", str(secret))
    assert proc.returncode == 0, proc.stderr
    assert TOKEN not in proc.stdout + proc.stderr
    report = json.loads((tmp_path / "out" / "deid-report.json").read_text(encoding="utf-8"))
    assert report["input"]["library_warnings_suppressed"] >= 1
    assert TOKEN not in json.dumps(report)
    (out_ds,) = read_outputs(tmp_path / "out").values()
    assert TOKEN.encode() not in next((tmp_path / "out" / "dicom").rglob("*.dcm")).read_bytes()
    assert out_ds.StudyDate in (None, "")  # unparseable date emptied
    assert out_ds.FrameOfReferenceUID.startswith("2.25.")


# --- review hardening -------------------------------------------------------------------------


def _bare_dataset(sop: str, transfer_syntax: str = str(ExplicitVRLittleEndian)) -> Dataset:
    """Smallest accepted CT object; callers add the attributes under test."""
    meta = FileMetaDataset()
    meta.MediaStorageSOPClassUID = CTImageStorage
    meta.MediaStorageSOPInstanceUID = sop
    meta.TransferSyntaxUID = transfer_syntax
    ds = Dataset()
    ds.file_meta = meta
    ds.SOPClassUID = CTImageStorage
    ds.SOPInstanceUID = sop
    ds.StudyInstanceUID = uid(7001)
    ds.SeriesInstanceUID = uid(7002)
    ds.Modality = "CT"
    ds.PatientID = "IDENT-PID-7"
    ds.BurnedInAnnotation = "NO"
    return ds


def _save(ds: Dataset, path: pathlib.Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    implicit = ds.file_meta.TransferSyntaxUID == ImplicitVRLittleEndian
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        ds.save_as(path, enforce_file_format=True, implicit_vr=implicit, little_endian=True)


def _output_bytes(out: pathlib.Path) -> list[bytes]:
    return [p.read_bytes() for p in sorted((out / "dicom").rglob("*.dcm"))]


def test_preamble_trailing_padding_and_listed_identifiers_do_not_leak(
    tmp_path: pathlib.Path,
) -> None:
    """The 128-byte preamble is free-form and is never copied; Data Set Trailing Padding and
    identifying attributes of the basic profile listed in the rules are removed (also inside
    a nested identification sequence)."""
    ds = _bare_dataset(uid(7003))
    ds.preamble = b"IDENT-PREAMBLE-NAME^SECRET".ljust(128, b"\0")
    ds.file_meta.SourceApplicationEntityTitle = "IDENTAE"
    tokens = {
        "ConsultingPhysicianName": "IDENT^CONSULT",
        "RequestingService": "IDENT-REQUESTING-SERVICE",
        "CurrentPatientLocation": "IDENT-CURRENT-LOCATION",
        "PatientInstitutionResidence": "IDENT-RESIDENCE",
        "VisitComments": "IDENT-VISIT-COMMENTS",
        "StudyComments": "IDENT-STUDY-COMMENTS",
        "ClinicalTrialSubjectID": "IDENT-TRIAL-SUBJECT",
        "ClinicalTrialSiteName": "IDENT-TRIAL-SITE",
        "ScheduledStationName": "IDENTSCHED",
        "PerformedStationName": "IDENTPERF",
        "PerformedLocation": "IDENT-PERF-LOC",
        "GantryID": "IDENT-GANTRY",
        "StationAETitle": "IDENTSTAE",
        "MedicalAlerts": "IDENT-ALERT",
        "Allergies": "IDENT-ALLERGY",
        "TextComments": "IDENT-TEXT-COMMENTS",
    }
    for keyword, value in tokens.items():
        setattr(ds, keyword, value)
    person = Dataset()
    person.PersonAddress = "IDENT-PERSON-ADDRESS"
    person.PersonTelephoneNumbers = "IDENT-PERSON-PHONE"
    ds.ConsultingPhysicianIdentificationSequence = Sequence([person])
    ds.add_new(0xFFFCFFFC, "OB", b"IDENT-TRAILING-PADDING")
    _save(ds, tmp_path / "in" / "a.dcm")
    raw_in = (tmp_path / "in" / "a.dcm").read_bytes()
    assert raw_in.startswith(b"IDENT-PREAMBLE")
    assert b"IDENT-TRAILING-PADDING" in raw_in
    secret = new_secret(tmp_path / "s.bin", b"secret one")
    result = deidentify(tmp_path / "in", tmp_path / "out", secret)
    assert result.report["input"]["instances_accepted"] == 1
    (raw,) = _output_bytes(tmp_path / "out")
    assert raw[:128] == bytes(128)
    assert raw[128:132] == b"DICM"
    assert TOKEN.encode() not in raw
    out_ds = pydicom.dcmread(next((tmp_path / "out" / "dicom").rglob("*.dcm")))
    for keyword in [*tokens, "ConsultingPhysicianIdentificationSequence",
                    "DataSetTrailingPadding"]:
        assert keyword not in out_ds, keyword


@pytest.mark.parametrize("transfer_syntax", [str(ExplicitVRLittleEndian),
                                             str(ImplicitVRLittleEndian)])
def test_multivalued_uids_and_dates_and_odd_repeating_groups(tmp_path: pathlib.Path,
                                                             transfer_syntax: str) -> None:
    """Every value of a multi-valued UI or DA attribute is transformed (not only the first),
    and every group of the 50xx and 60xx ranges is removed (not only 5000 and 6000), also
    inside nested items."""
    ds = _bare_dataset(uid(7004), transfer_syntax)
    dicom_defined = "1.2.840.10008.5.1.4.1.1.2"
    ds.RelatedGeneralSOPClassUID = [dicom_defined, uid(7101), uid(7102)]
    ds.DateOfLastCalibration = ["20200101", "20200202"]
    ds.add_new(0x60020022, "LO", "IDENT-OVERLAY-6002")
    ds.add_new(0x601E3000, "OW", b"IDENTOVL")
    ds.add_new(0x50020022, "LO", "IDENT-CURVE-5002")
    ds.add_new(0x501E0022, "LO", "IDENT-CURVE-501E")
    inner = Dataset()
    inner.add_new(0x601E0022, "LO", "IDENT-NESTED-OVERLAY")
    inner.ReferencedSOPInstanceUID = uid(7103)
    ds.ReferencedImageSequence = Sequence([inner])
    _save(ds, tmp_path / "in" / "a.dcm")
    secret = new_secret(tmp_path / "s.bin", b"secret one")
    deidentify(tmp_path / "in", tmp_path / "out", secret)
    (raw,) = _output_bytes(tmp_path / "out")
    assert TOKEN.encode() not in raw
    for original in (uid(7101), uid(7102), uid(7103), "20200101", "20200202"):
        assert original.encode() not in raw, original
    out_ds = pydicom.dcmread(next((tmp_path / "out" / "dicom").rglob("*.dcm")))
    related = list(out_ds.RelatedGeneralSOPClassUID)
    assert related[0] == dicom_defined
    assert all(u.startswith("2.25.") for u in related[1:])
    assert len(set(related)) == 3
    dates = [dt.date.fromisoformat(d[:4] + "-" + d[4:6] + "-" + d[6:])
             for d in out_ds.DateOfLastCalibration]
    assert (dates[1] - dates[0]).days == 32  # one shift for the patient keeps the interval
    for elem in all_elements(out_ds):
        assert not (0x5000 <= elem.tag.group <= 0x60FF and elem.tag.group >> 8 in (0x50, 0x60))


def test_secret_inside_the_output_is_refused(tmp_path: pathlib.Path) -> None:
    _save(_bare_dataset(uid(7005)), tmp_path / "in" / "a.dcm")
    out = tmp_path / "out"
    out.mkdir()
    secret = new_secret(out / "s.bin", b"secret one")
    with pytest.raises(DeidError, match="inside the output"):
        deidentify(tmp_path / "in", out, secret)
    assert sorted(p.name for p in out.iterdir()) == ["s.bin"]


def test_unreadable_directory_is_reported_not_skipped(tmp_path: pathlib.Path,
                                                      monkeypatch: pytest.MonkeyPatch) -> None:
    """A directory that cannot be listed is a rejected entry, not a silent omission (the
    listing failure is simulated: the tests may run as root, where permissions do not
    apply)."""
    _save(_bare_dataset(uid(7006)), tmp_path / "in" / "a.dcm")
    _save(_bare_dataset(uid(7007)), tmp_path / "in" / "IDENT-locked" / "b.dcm")
    locked = str(tmp_path / "in" / "IDENT-locked")
    real_scandir = os.scandir

    def scandir(path: Any = ".") -> Any:
        if os.fspath(path) == locked:
            raise PermissionError(13, "Permission denied", locked)
        return real_scandir(path)

    monkeypatch.setattr(os, "scandir", scandir)
    secret = new_secret(tmp_path / "s.bin", b"secret one")
    result = deidentify(tmp_path / "in", tmp_path / "out", secret)
    report = result.report
    assert report["input"]["instances_accepted"] == 1
    assert report["rejected_by_reason"] == {"unreadable_directory": 1}
    assert TOKEN not in json.dumps(report)
