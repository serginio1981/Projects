"""DICOM de-identification: a DECLARED SUBSET of the DICOM basic application level
confidentiality profile. It is neither a complete nor a validated implementation and it does
NOT guarantee anonymisation: text burned into the pixels is only detected through the
attribute that declares it, private attributes are removed without interpreting them, and the
anatomy itself may allow re-identification.

Runs inside the institution. It never writes into the input directory and never logs or
reports values of identifying attributes (only counts, rule names, reasons, indices and keyed
references). Output file names are derived from the new UIDs, never from input file names.

Per accepted object, in this order (recursively in every nested sequence item):

1. every private attribute is removed;
2. every attribute of the repeating groups 50xx (curves) and 60xx (overlays) is removed;
3. the attribute rules of :data:`RULES` are applied (remove, empty, replace);
4. every remaining attribute with VR PN (person name) that no rule of step 3 handled is
   removed (a Patient's Name inside a nested item is removed too: only the top-level one is
   replaced);
5. every UID value that is not a DICOM-defined UID (prefix ``1.2.840.10008.``) is replaced by
   ``2.25.<integer>`` derived with HMAC-SHA256 from the local secret (same input UID and same
   secret give the same output UID, in any run);
6. every date (VR DA) and the date part of every date-time (VR DT) is shifted back by a
   whole number of days derived from the secret and the patient, or emptied (``--dates
   remove``); values that cannot be parsed are emptied; times of day (VR TM) are kept;
7. Patient Identity Removed = YES, De-identification Method, Longitudinal Temporal
   Information Modified = MODIFIED or REMOVED are set; the file meta information is rebuilt
   and the 128-byte file preamble is written as zeros (the input preamble is never copied:
   it is free-form and may carry identifying text).

Objects are rejected (and not written) when they are not readable DICOM, are not regular
files, declare burned-in annotations or recognisable visual features, have a SOP class or a
modality outside the allow-lists, lack study/series/instance UIDs, duplicate an instance
already written, or fail to be written. A directory of the input tree that cannot be listed
is reported as a rejected entry (``unreadable_directory``) instead of being skipped silently.
"""

from __future__ import annotations

import contextlib
import datetime as dt
import hashlib
import hmac
import logging
import os
import stat
import uuid
import warnings
from collections import Counter
from collections.abc import Callable, Iterator
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Literal

import pydicom
from pydicom.datadict import dictionary_VR, tag_for_keyword
from pydicom.dataset import Dataset, FileMetaDataset
from pydicom.errors import InvalidDicomError
from pydicom.multival import MultiValue
from pydicom.sequence import Sequence
from pydicom.tag import BaseTag
from pydicom.uid import (
    PYDICOM_IMPLEMENTATION_UID,
    UID,
    CTImageStorage,
    EnhancedCTImageStorage,
    EnhancedMRImageStorage,
    LegacyConvertedEnhancedCTImageStorage,
    LegacyConvertedEnhancedMRImageStorage,
    MRImageStorage,
)

from . import TOOL_NAME, __version__
from .contracts import dump_json_bytes, schema_errors
from .fsutil import is_within, staged_output_dir, write_bytes_new

__all__ = [
    "DEFAULT_ALLOWED_MODALITIES",
    "DEFAULT_ALLOWED_SOP_CLASSES",
    "LIMITATIONS",
    "PROFILE_NAME",
    "PROFILE_VERSION",
    "RULES",
    "DeidError",
    "DeidOptions",
    "DeidResult",
    "Rule",
    "deidentify",
    "derive_uid",
    "rules_markdown_table",
]

log = logging.getLogger(__name__)

PROFILE_NAME = "starkpel-dicom-basic-subset"
PROFILE_VERSION = "1"
MIN_SECRET_BYTES = 32
_DICOM_UID_ROOT = "1.2.840.10008."
_ZERO_PREAMBLE = b"\x00" * 128

Action = Literal["remove", "empty", "replace"]


@dataclass(frozen=True)
class Rule:
    """One attribute rule. ``category`` and ``replacement`` are documentation text (Spanish,
    for the README table); ``replacement`` describes the new value of a ``replace`` rule."""

    keyword: str
    action: Action
    category: str
    replacement: str = ""

    @property
    def tag(self) -> int:
        """Tag of the keyword in pydicom's data dictionary."""
        tag = tag_for_keyword(self.keyword)
        if tag is None:  # guarded by a test; never expected at run time
            raise LookupError(self.keyword)
        return int(tag)


def _rules() -> tuple[Rule, ...]:
    patient = "paciente"
    staff = "personal"
    inst = "institución"
    equip = "equipo"
    study = "solicitud y estudio"
    other = "otros"
    r: list[Rule] = [
        Rule("PatientName", "replace", patient, "texto fijo `ANONYMIZED`"),
        Rule("PatientID", "replace", patient,
             "seudónimo `SPK-<16 hex>` (HMAC con el secreto local)"),
        Rule("IssuerOfPatientID", "remove", patient),
        Rule("IssuerOfPatientIDQualifiersSequence", "remove", patient),
        Rule("TypeOfPatientID", "remove", patient),
        Rule("OtherPatientIDs", "remove", patient),
        Rule("OtherPatientNames", "remove", patient),
        Rule("OtherPatientIDsSequence", "remove", patient),
        Rule("PatientBirthName", "remove", patient),
        Rule("PatientMotherBirthName", "remove", patient),
        Rule("PatientBirthDate", "empty", patient),
        Rule("PatientBirthTime", "remove", patient),
        Rule("PatientSex", "empty", patient),
        Rule("PatientAge", "remove", patient),
        Rule("PatientSize", "remove", patient),
        Rule("PatientWeight", "remove", patient),
        Rule("PatientAddress", "remove", patient),
        Rule("PatientTelephoneNumbers", "remove", patient),
        Rule("PatientTelecomInformation", "remove", patient),
        Rule("MedicalRecordLocator", "remove", patient),
        Rule("EthnicGroup", "remove", patient),
        Rule("Occupation", "remove", patient),
        Rule("AdditionalPatientHistory", "remove", patient),
        Rule("PatientComments", "remove", patient),
        Rule("PatientReligiousPreference", "remove", patient),
        Rule("MilitaryRank", "remove", patient),
        Rule("BranchOfService", "remove", patient),
        Rule("CountryOfResidence", "remove", patient),
        Rule("RegionOfResidence", "remove", patient),
        Rule("ResponsiblePerson", "remove", patient),
        Rule("ResponsibleOrganization", "remove", patient),
        Rule("PatientInsurancePlanCodeSequence", "remove", patient),
        Rule("ReferencedPatientSequence", "remove", patient),
        Rule("ReferencedPatientPhotoSequence", "remove", patient),
        Rule("PatientBirthDateInAlternativeCalendar", "remove", patient),
        Rule("PatientDeathDateInAlternativeCalendar", "remove", patient),
        Rule("MedicalAlerts", "remove", patient),
        Rule("Allergies", "remove", patient),
        Rule("SpecialNeeds", "remove", patient),
        Rule("PatientState", "remove", patient),
        Rule("PatientTransportArrangements", "remove", patient),
        Rule("CurrentPatientLocation", "remove", patient),
        Rule("PatientInstitutionResidence", "remove", patient),
        Rule("VisitComments", "remove", patient),
        Rule("ServiceEpisodeID", "remove", patient),
        Rule("ServiceEpisodeDescription", "remove", patient),
        Rule("IssuerOfAdmissionIDSequence", "remove", patient),
        Rule("ClinicalTrialSubjectID", "remove", patient),
        Rule("ClinicalTrialSubjectReadingID", "remove", patient),
        Rule("PersonIdentificationCodeSequence", "remove", patient),
        Rule("PersonAddress", "remove", patient),
        Rule("PersonTelephoneNumbers", "remove", patient),
        Rule("PersonTelecomInformation", "remove", patient),
        Rule("ReferringPhysicianName", "empty", staff),
        Rule("ReferringPhysicianAddress", "remove", staff),
        Rule("ReferringPhysicianTelephoneNumbers", "remove", staff),
        Rule("ReferringPhysicianIdentificationSequence", "remove", staff),
        Rule("PhysiciansOfRecord", "remove", staff),
        Rule("PhysiciansOfRecordIdentificationSequence", "remove", staff),
        Rule("PerformingPhysicianName", "remove", staff),
        Rule("PerformingPhysicianIdentificationSequence", "remove", staff),
        Rule("NameOfPhysiciansReadingStudy", "remove", staff),
        Rule("PhysiciansReadingStudyIdentificationSequence", "remove", staff),
        Rule("OperatorsName", "remove", staff),
        Rule("OperatorIdentificationSequence", "remove", staff),
        Rule("RequestingPhysician", "remove", staff),
        Rule("ScheduledPerformingPhysicianName", "remove", staff),
        Rule("ScheduledPerformingPhysicianIdentificationSequence", "remove", staff),
        Rule("ConsultingPhysicianName", "remove", staff),
        Rule("ConsultingPhysicianIdentificationSequence", "remove", staff),
        Rule("OrderEnteredBy", "remove", staff),
        Rule("OrderEntererLocation", "remove", staff),
        Rule("OrderCallbackPhoneNumber", "remove", staff),
        Rule("HumanPerformerOrganization", "remove", staff),
        Rule("VerifyingOrganization", "remove", staff),
        Rule("ContentCreatorIdentificationCodeSequence", "remove", staff),
        Rule("RequestingService", "remove", staff),
        Rule("RequestingServiceCodeSequence", "remove", staff),
        Rule("InstitutionName", "remove", inst),
        Rule("InstitutionAddress", "remove", inst),
        Rule("InstitutionalDepartmentName", "remove", inst),
        Rule("InstitutionCodeSequence", "remove", inst),
        Rule("ClinicalTrialSponsorName", "remove", inst),
        Rule("ClinicalTrialSiteID", "remove", inst),
        Rule("ClinicalTrialSiteName", "remove", inst),
        Rule("StationName", "remove", equip),
        Rule("DeviceSerialNumber", "remove", equip),
        Rule("DeviceUID", "remove", equip),
        Rule("DetectorID", "remove", equip),
        Rule("SourceApplicationEntityTitle", "remove", equip),
        Rule("StationAETitle", "remove", equip),
        Rule("RetrieveAETitle", "remove", equip),
        Rule("ScheduledStationAETitle", "remove", equip),
        Rule("ScheduledStationName", "remove", equip),
        Rule("PerformedStationAETitle", "remove", equip),
        Rule("PerformedStationName", "remove", equip),
        Rule("PerformedLocation", "remove", equip),
        Rule("ScheduledProcedureStepLocation", "remove", equip),
        Rule("ScheduledStudyLocation", "remove", equip),
        Rule("ScheduledStudyLocationAETitle", "remove", equip),
        Rule("GantryID", "remove", equip),
        Rule("GeneratorID", "remove", equip),
        Rule("CassetteID", "remove", equip),
        Rule("PlateID", "remove", equip),
        Rule("UniqueDeviceIdentifier", "remove", equip),
        Rule("UDISequence", "remove", equip),
        Rule("AccessionNumber", "empty", study),
        Rule("StudyID", "empty", study),
        Rule("StudyDescription", "remove", study),
        Rule("SeriesDescription", "remove", study),
        Rule("ProtocolName", "remove", study),
        Rule("ImageComments", "remove", study),
        Rule("AcquisitionComments", "remove", study),
        Rule("DerivationDescription", "remove", study),
        Rule("RequestAttributesSequence", "remove", study),
        Rule("RequestedProcedureDescription", "remove", study),
        Rule("RequestedProcedureID", "remove", study),
        Rule("ScheduledProcedureStepDescription", "remove", study),
        Rule("ScheduledProcedureStepID", "remove", study),
        Rule("PerformedProcedureStepDescription", "remove", study),
        Rule("PerformedProcedureStepID", "remove", study),
        Rule("ReferencedStudySequence", "remove", study),
        Rule("ReferencedPerformedProcedureStepSequence", "remove", study),
        Rule("AdmissionID", "remove", study),
        Rule("AdmittingDiagnosesDescription", "remove", study),
        Rule("ReasonForTheRequestedProcedure", "remove", study),
        Rule("ReasonForStudy", "remove", study),
        Rule("IssuerOfAccessionNumberSequence", "remove", study),
        Rule("PlacerOrderNumberImagingServiceRequest", "remove", study),
        Rule("FillerOrderNumberImagingServiceRequest", "remove", study),
        Rule("StudyComments", "remove", study),
        Rule("RequestedProcedureComments", "remove", study),
        Rule("ImagingServiceRequestComments", "remove", study),
        Rule("CommentsOnThePerformedProcedureStep", "remove", study),
        Rule("OriginalAttributesSequence", "remove", other),
        Rule("IconImageSequence", "remove", other),
        Rule("DigitalSignaturesSequence", "remove", other),
        Rule("FrameComments", "remove", other),
        Rule("EncryptedAttributesSequence", "remove", other),
        Rule("TextComments", "remove", other),
        Rule("Arbitrary", "remove", other),
        Rule("DataSetTrailingPadding", "remove", other),
    ]
    return tuple(r)


#: Attribute rules applied at every nesting level (step 3 of the module documentation).
RULES: tuple[Rule, ...] = _rules()

#: SOP classes accepted by default (others are rejected unless added with an option).
DEFAULT_ALLOWED_SOP_CLASSES: tuple[str, ...] = (
    str(CTImageStorage),
    str(EnhancedCTImageStorage),
    str(LegacyConvertedEnhancedCTImageStorage),
    str(MRImageStorage),
    str(EnhancedMRImageStorage),
    str(LegacyConvertedEnhancedMRImageStorage),
)
#: Modalities accepted by default.
DEFAULT_ALLOWED_MODALITIES: tuple[str, ...] = ("CT", "MR")

#: Limitations written into every attestation (plain English, at most 300 characters each).
LIMITATIONS: tuple[str, ...] = (
    "Declared subset of the DICOM basic application level confidentiality profile; "
    "not a complete or validated implementation. It does not guarantee anonymisation.",
    "Burned-in text is detected only through the Burned In Annotation attribute; pixel data "
    "is not analysed. The output must be reviewed visually before it leaves the institution.",
    "Private attributes are removed without interpreting them; identifying information in "
    "attributes that the rules do not list may remain.",
    "The anatomy itself may allow re-identification; this risk is not assessed.",
    "Times of day are kept; dates are shifted by a whole number of days per patient (or "
    "emptied), which preserves intervals within a patient.",
)

_PROFILE_DOC = "starkpel-pipeline deidentify"


class DeidError(RuntimeError):
    """The run cannot start or cannot finish; no attestation is produced."""


@dataclass(frozen=True)
class DeidOptions:
    """Options of a run."""

    dates: Literal["shift", "remove"] = "shift"
    allowed_sop_classes: tuple[str, ...] = DEFAULT_ALLOWED_SOP_CLASSES
    allowed_modalities: tuple[str, ...] = DEFAULT_ALLOWED_MODALITIES
    require_burned_in_attribute: bool = False


@dataclass
class DeidResult:
    """Outcome of :func:`deidentify` (counts only; no identifying values)."""

    out_dir: Path
    report: dict[str, Any]
    attestation: dict[str, Any] | None
    report_sha256: str


# --- keyed derivations ---------------------------------------------------------------------


def _hmac(secret: bytes, label: str, value: str) -> bytes:
    return hmac.new(secret, label.encode("ascii") + b"\0" + value.encode("utf-8"),
                    hashlib.sha256).digest()


def derive_uid(secret: bytes, original: str) -> str:
    """``2.25.<int>`` from a UUID whose 122 free bits come from HMAC-SHA256(secret, UID)
    (version bits 8, RFC 4122 variant)."""
    raw = bytearray(_hmac(secret, "uid", original)[:16])
    raw[6] = (raw[6] & 0x0F) | 0x80
    raw[8] = (raw[8] & 0x3F) | 0x80
    return "2.25." + str(uuid.UUID(bytes=bytes(raw)).int)


def _pseudonym(secret: bytes, patient_key: str) -> str:
    return "SPK-" + _hmac(secret, "patient-id", patient_key).hex()[:16].upper()


def _date_offset_days(secret: bytes, patient_key: str) -> int:
    """Whole days to shift back: between 365 and 3650 (inclusive)."""
    value = int.from_bytes(_hmac(secret, "date-shift", patient_key)[:8], "big")
    return 365 + value % (3650 - 365 + 1)


def _ref(secret: bytes, relative_path: str) -> str:
    """Keyed, non-reversible reference to an input file (its name may contain identifiers)."""
    return _hmac(secret, "input-ref", relative_path).hex()[:16]


# --- dataset processing --------------------------------------------------------------------


@dataclass
class _Counts:
    per_rule: Counter[str] = field(default_factory=Counter)
    removed: int = 0
    emptied: int = 0
    replaced: int = 0
    private_removed: int = 0
    overlay_curve_removed: int = 0
    person_names_removed: int = 0
    uid_values_remapped: int = 0
    dates_shifted: int = 0
    dates_emptied: int = 0
    unique_uids: set[str] = field(default_factory=set)

    def merge(self, other: _Counts) -> None:
        """Add the counts of one accepted object."""
        self.per_rule.update(other.per_rule)
        for name in ("removed", "emptied", "replaced", "private_removed",
                     "overlay_curve_removed", "person_names_removed", "uid_values_remapped",
                     "dates_shifted", "dates_emptied"):
            setattr(self, name, getattr(self, name) + getattr(other, name))
        self.unique_uids |= other.unique_uids


def _walk(ds: Dataset, fn: Callable[[Dataset, bool], None], top: bool = True) -> None:
    """Apply ``fn(dataset, is_top_level)`` to ``ds`` and to every nested sequence item."""
    fn(ds, top)
    for tag in list(ds.keys()):
        if tag not in ds:
            continue
        elem = ds[tag]
        if elem.VR == "SQ" and isinstance(elem.value, Sequence):
            for item in elem.value:
                _walk(item, fn, top=False)


def _shift_da(value: str, days: int) -> str | None:
    text = value.strip()
    if len(text) != 8 or not text.isdigit():
        return None
    try:
        d = dt.date(int(text[:4]), int(text[4:6]), int(text[6:8]))
    except ValueError:
        return None
    shifted = d - dt.timedelta(days=days)
    if shifted.year < 1:
        return None
    return shifted.strftime("%Y%m%d").rjust(8, "0")


def _shift_dt(value: str, days: int) -> str | None:
    text = value.strip()
    if len(text) < 8:
        return None
    head = _shift_da(text[:8], days)
    return None if head is None else head + text[8:]


class _Processor:
    def __init__(self, secret: bytes, options: DeidOptions, counts: _Counts) -> None:
        self.secret = secret
        self.options = options
        self.c = counts
        self.rules = {r.tag: r for r in RULES}
        self.pn_tag = tag_for_keyword("PatientName")

    def process(self, ds: Dataset, patient_key: str) -> None:
        offset = _date_offset_days(self.secret, patient_key)
        pseudonym = _pseudonym(self.secret, patient_key)

        def step(item: Dataset, top: bool) -> None:
            self._private_and_groups(item)
            self._rules(item, pseudonym)
            self._person_names(item, top)
            self._uids(item)
            self._dates(item, offset)

        _walk(ds, step)
        ds.PatientIdentityRemoved = "YES"
        ds.DeidentificationMethod = [f"{TOOL_NAME} {__version__}",
                                     "declared subset; not validated"]
        ds.LongitudinalTemporalInformationModified = (
            "MODIFIED" if self.options.dates == "shift" else "REMOVED"
        )

    def _private_and_groups(self, ds: Dataset) -> None:
        for tag in list(ds.keys()):
            t = BaseTag(tag)
            if t.is_private:
                del ds[tag]
                self.c.private_removed += 1
            elif 0x5000 <= t.group <= 0x50FF or 0x6000 <= t.group <= 0x60FF:
                del ds[tag]
                self.c.overlay_curve_removed += 1

    def _rules(self, ds: Dataset, pseudonym: str) -> None:
        for tag in list(ds.keys()):
            rule = self.rules.get(int(tag))
            if rule is None:
                continue
            if rule.action == "remove":
                del ds[tag]
                self.c.removed += 1
            elif rule.action == "empty":
                ds[tag].value = None
                self.c.emptied += 1
            elif rule.keyword == "PatientName":
                ds[tag].value = "ANONYMIZED"
                self.c.replaced += 1
            elif rule.keyword == "PatientID":
                ds[tag].value = pseudonym
                self.c.replaced += 1
            self.c.per_rule[rule.keyword] += 1

    def _person_names(self, ds: Dataset, top: bool) -> None:
        for tag in list(ds.keys()):
            if int(tag) in self.rules and (top or int(tag) != self.pn_tag):
                continue  # a rule already decided (e.g. Referring Physician's Name emptied)
            if ds[tag].VR == "PN":
                del ds[tag]
                self.c.person_names_removed += 1

    def _uids(self, ds: Dataset) -> None:
        for tag in list(ds.keys()):
            elem = ds[tag]
            if elem.VR != "UI" or elem.value in (None, ""):
                continue
            values = list(elem.value) if isinstance(elem.value, MultiValue) else [elem.value]
            new_values = []
            changed = False
            for v in values:
                s = str(v).strip("\0 ")
                if s and not s.startswith(_DICOM_UID_ROOT):
                    new_values.append(derive_uid(self.secret, s))
                    self.c.unique_uids.add(s)
                    changed = True
                else:
                    new_values.append(s)
            if changed:
                elem.value = new_values if len(new_values) > 1 else new_values[0]
                self.c.uid_values_remapped += 1

    def _dates(self, ds: Dataset, offset: int) -> None:
        for tag in list(ds.keys()):
            elem = ds[tag]
            if elem.VR not in ("DA", "DT") or elem.value in (None, ""):
                continue
            if self.options.dates == "remove":
                elem.value = None
                self.c.dates_emptied += 1
                continue
            values = list(elem.value) if isinstance(elem.value, MultiValue) else [elem.value]
            shift = _shift_da if elem.VR == "DA" else _shift_dt
            shifted = [shift(str(v), offset) for v in values]
            if any(s is None for s in shifted):
                elem.value = None
                self.c.dates_emptied += 1
            else:
                elem.value = shifted if len(shifted) > 1 else shifted[0]
                self.c.dates_shifted += 1


# --- run --------------------------------------------------------------------------------------


def _iter_inputs(in_dir: Path) -> tuple[list[str], set[str]]:
    """Relative paths of every entry below ``in_dir`` that is not a directory, sorted, plus
    the directories that could not be listed (they are listed as entries too, so that they
    are reported as rejected instead of being skipped silently). Symbolic links are listed
    (and later rejected), never followed."""
    found: list[str] = []
    unreadable: set[str] = set()

    def on_error(exc: OSError) -> None:
        rel = os.path.relpath(exc.filename, in_dir) if exc.filename else "."
        unreadable.add(rel)
        found.append(rel)

    for root, dirs, files in os.walk(in_dir, onerror=on_error, followlinks=False):
        dirs.sort()
        for name in sorted(files):
            found.append(os.path.relpath(os.path.join(root, name), in_dir))
        for name in dirs:
            if os.path.islink(os.path.join(root, name)):
                found.append(os.path.relpath(os.path.join(root, name), in_dir))
    return sorted(set(found)), unreadable


def read_secret(path: Path) -> bytes:
    """Read the local secret (at least 32 bytes)."""
    try:
        st = os.stat(path)
    except OSError as exc:
        raise DeidError("secret file cannot be read") from exc
    if not stat.S_ISREG(st.st_mode):
        raise DeidError("secret file is not a regular file")
    try:
        data = path.read_bytes()
    except OSError as exc:
        raise DeidError("secret file cannot be read") from exc
    if len(data) < MIN_SECRET_BYTES:
        raise DeidError(f"secret file must hold at least {MIN_SECRET_BYTES} bytes")
    return data


@contextlib.contextmanager
def _pydicom_silenced() -> Iterator[list[warnings.WarningMessage]]:
    """Suppress pydicom's warnings and log records during a run: their messages can quote
    attribute values (for example an invalid date or UID). They are kept in memory only to be
    counted, never printed or written."""
    logger = logging.getLogger("pydicom")
    was_disabled = logger.disabled
    logger.disabled = True
    try:
        with warnings.catch_warnings(record=True) as caught:
            warnings.simplefilter("always")
            yield caught
    finally:
        logger.disabled = was_disabled


def deidentify(
    in_dir: Path, out_dir: Path, secret_file: Path, options: DeidOptions | None = None
) -> DeidResult:
    """De-identify every DICOM object below ``in_dir`` into ``out_dir``.

    ``out_dir`` must not exist (or be empty) and must not be inside ``in_dir`` (nor contain
    it). Writes ``dicom/<study>/<series>/<instance>.dcm``, ``deid-report.json`` and, when at
    least one object was accepted, ``deid-attestation.json``. Library warnings are suppressed
    and only counted, because they can quote attribute values.
    """
    with _pydicom_silenced() as caught:
        return _run(in_dir, out_dir, secret_file, options, caught)


def _run(
    in_dir: Path, out_dir: Path, secret_file: Path, options: DeidOptions | None,
    caught: list[warnings.WarningMessage],
) -> DeidResult:
    opts = options if options is not None else DeidOptions()
    if not in_dir.is_dir():
        raise DeidError("input directory does not exist")
    if is_within(out_dir, in_dir) or is_within(in_dir, out_dir):
        raise DeidError("output directory must be outside the input directory (and not "
                        "contain it)")
    if is_within(secret_file, out_dir):
        raise DeidError("the secret file must not be inside the output directory")
    secret = read_secret(secret_file)  # before reading any object (UC-02, 1a)

    counts = _Counts()  # accepted objects only
    inputs, unreadable_dirs = _iter_inputs(in_dir)
    rejected: list[dict[str, Any]] = []
    reasons: Counter[str] = Counter()
    written: set[str] = set()
    studies: set[str] = set()
    series: set[str] = set()
    burned_in_rejected = 0
    missing_burned_in_attr = 0
    outputs: list[str] = []

    def reject(index: int, rel: str, reason: str) -> None:
        rejected.append({"input_index": index, "input_ref": _ref(secret, rel), "reason": reason})
        reasons[reason] += 1

    allowed_sop = set(opts.allowed_sop_classes)
    allowed_mod = set(opts.allowed_modalities)
    with staged_output_dir(out_dir) as stage:
        dicom_root = stage / "dicom"
        dicom_root.mkdir()
        for index, rel in enumerate(inputs):
            path = in_dir / rel
            if rel in unreadable_dirs:
                reject(index, rel, "unreadable_directory")
                continue
            if path.is_symlink() or not path.is_file():
                reject(index, rel, "not_a_regular_file")
                continue
            try:
                with open(path, "rb") as fh:
                    ds = pydicom.dcmread(fh)
            except (InvalidDicomError, OSError, ValueError, EOFError, KeyError, TypeError):
                reject(index, rel, "unreadable_or_not_dicom")
                continue
            except Exception:
                reject(index, rel, "unreadable_or_not_dicom")
                continue
            reason = _screen(ds, allowed_sop, allowed_mod, opts.require_burned_in_attribute)
            if reason is not None:
                reject(index, rel, reason)
                if reason == "burned_in_annotation_declared":
                    burned_in_rejected += 1
                continue
            if "BurnedInAnnotation" not in ds:
                missing_burned_in_attr += 1
            patient_key = str(ds.get("PatientID", "") or "").strip()
            if not patient_key:
                patient_key = "study:" + str(ds.StudyInstanceUID)
            object_counts = _Counts()
            try:
                _Processor(secret, opts, object_counts).process(ds, patient_key)
                rel_out = _write(ds, dicom_root, written)
            except _DuplicateInstanceError:
                reject(index, rel, "duplicate_sop_instance")
                continue
            except Exception:
                reject(index, rel, "write_failed")
                continue
            counts.merge(object_counts)
            outputs.append(rel_out)
            studies.add(str(ds.StudyInstanceUID))
            series.add(str(ds.SeriesInstanceUID))
            log.info("object %d accepted", index)

        performed_at = dt.datetime.now(dt.UTC).strftime("%Y-%m-%dT%H:%M:%SZ")
        report = {
            "report_format": 1,
            "tool": {"name": TOOL_NAME, "version": __version__},
            "profile": {"name": PROFILE_NAME, "version": PROFILE_VERSION, "validated": False},
            "performed_at": performed_at,
            "options": {
                "dates": opts.dates,
                "allowed_sop_classes": sorted(allowed_sop),
                "allowed_modalities": sorted(allowed_mod),
                "require_burned_in_attribute": opts.require_burned_in_attribute,
                "default_allow_lists": (
                    sorted(allowed_sop) == sorted(DEFAULT_ALLOWED_SOP_CLASSES)
                    and sorted(allowed_mod) == sorted(DEFAULT_ALLOWED_MODALITIES)
                ),
            },
            "input": {
                "entries_seen": len(inputs),
                "instances_accepted": len(outputs),
                "instances_rejected": len(rejected),
                "studies_written": len(studies),
                "series_written": len(series),
                "accepted_without_burned_in_attribute": missing_burned_in_attr,
                "library_warnings_suppressed": len(caught),
            },
            "counts": {
                "attributes_removed_by_rule": counts.removed,
                "attributes_emptied_by_rule": counts.emptied,
                "attributes_replaced_by_rule": counts.replaced,
                "private_attributes_removed": counts.private_removed,
                "overlay_and_curve_attributes_removed": counts.overlay_curve_removed,
                "other_person_name_attributes_removed": counts.person_names_removed,
                "uid_values_remapped": counts.uid_values_remapped,
                "unique_uids_remapped": len(counts.unique_uids),
                "date_values_shifted": counts.dates_shifted,
                "date_values_emptied": counts.dates_emptied,
                "per_rule": dict(sorted(counts.per_rule.items())),
            },
            "rejected_by_reason": dict(sorted(reasons.items())),
            "rejected": rejected,
            "outputs": outputs,
            "notes": [
                "Rejected inputs are identified by their index in the sorted list of input "
                "paths and by a keyed reference; paths are not written because file names "
                "can contain identifiers.",
                *LIMITATIONS,
            ],
        }
        report_bytes = dump_json_bytes(report)
        write_bytes_new(stage / "deid-report.json", report_bytes)
        report_sha = hashlib.sha256(report_bytes).hexdigest()
        attestation: dict[str, Any] | None = None
        if outputs:
            attestation = {
                "attestation_format": 1,
                "attestation_id": str(uuid.uuid4()),
                "performed_at": performed_at,
                "performed_on_premises": True,
                "tool": {"name": TOOL_NAME, "version": __version__},
                "profile": {"name": PROFILE_NAME, "version": PROFILE_VERSION,
                            "validated": False},
                "input": {"series_count": len(series), "instance_count": len(outputs)},
                "actions": {
                    "attributes_removed": counts.removed + counts.private_removed
                    + counts.overlay_curve_removed + counts.person_names_removed,
                    "attributes_replaced": counts.replaced + counts.emptied,
                    "uids_remapped": len(counts.unique_uids),
                    "private_attributes_removed": True,
                    "dates_shifted": opts.dates == "shift",
                },
                "burned_in_annotations": {
                    "check": "declared_attribute_only",
                    "instances_rejected": burned_in_rejected,
                },
                "report_sha256": report_sha,
                "limitations": list(LIMITATIONS),
            }
            errors = schema_errors("deid-attestation", attestation)
            if errors:  # a bug, never expected: refuse to emit an invalid attestation
                raise DeidError("internal error: attestation does not validate: "
                                + "; ".join(errors))
            write_bytes_new(stage / "deid-attestation.json", dump_json_bytes(attestation))
    log.info("de-identification finished: %d accepted, %d rejected", len(outputs), len(rejected))
    return DeidResult(out_dir=out_dir, report=report, attestation=attestation,
                      report_sha256=report_sha)


class _DuplicateInstanceError(Exception):
    pass


def _screen(ds: Dataset, allowed_sop: set[str], allowed_mod: set[str],
            require_attr: bool) -> str | None:
    """Reason to reject ``ds`` before any change, or ``None``."""
    burned = str(ds.get("BurnedInAnnotation", "") or "").strip().upper()
    if burned == "YES":
        return "burned_in_annotation_declared"
    if require_attr and burned != "NO":
        return "burned_in_annotation_not_declared_no"
    if str(ds.get("RecognizableVisualFeatures", "") or "").strip().upper() == "YES":
        return "recognizable_visual_features_declared"
    sop_class = str(ds.get("SOPClassUID", "") or "").strip()
    if sop_class not in allowed_sop:
        return "sop_class_not_allowed"
    if str(ds.get("Modality", "") or "").strip() not in allowed_mod:
        return "modality_not_allowed"
    for kw in ("StudyInstanceUID", "SeriesInstanceUID", "SOPInstanceUID"):
        if not str(ds.get(kw, "") or "").strip():
            return "missing_required_uid"
    return None


def _write(ds: Dataset, root: Path, written: set[str]) -> str:
    study = str(ds.StudyInstanceUID)
    series = str(ds.SeriesInstanceUID)
    sop = str(ds.SOPInstanceUID)
    if sop in written:
        raise _DuplicateInstanceError
    old_meta = getattr(ds, "file_meta", None)
    transfer = getattr(old_meta, "TransferSyntaxUID", None) if old_meta is not None else None
    meta = FileMetaDataset()
    meta.MediaStorageSOPClassUID = ds.SOPClassUID
    meta.MediaStorageSOPInstanceUID = UID(sop)
    if transfer is not None:
        meta.TransferSyntaxUID = transfer
    meta.ImplementationClassUID = PYDICOM_IMPLEMENTATION_UID
    ds.file_meta = meta
    # The 128-byte preamble of the input file is free content (it may carry anything): it is
    # never copied. pydicom keeps the input preamble on the dataset, so it is reset here.
    ds.preamble = _ZERO_PREAMBLE
    rel = os.path.join("dicom", study, series, sop + ".dcm")
    target = root.parent / rel
    target.parent.mkdir(parents=True, exist_ok=True)
    if target.exists():
        raise _DuplicateInstanceError
    ds.save_as(target, enforce_file_format=True, overwrite=False)
    written.add(sop)
    return rel


def rules_markdown_table() -> str:
    """Markdown table of every rule, generated from the code (used in the README)."""
    lines = ["| Atributo (palabra clave) | Etiqueta | VR | Categoría | Acción | Valor nuevo |",
             "|---|---|---|---|---|---|"]
    action_es = {"remove": "eliminar", "empty": "vaciar", "replace": "sustituir"}
    for rule in RULES:
        tag = rule.tag
        vr = dictionary_VR(tag)
        lines.append(
            f"| `{rule.keyword}` | ({tag >> 16:04X},{tag & 0xFFFF:04X}) | {vr} | "
            f"{rule.category} | {action_es[rule.action]} | {rule.replacement or '—'} |"
        )
    return "\n".join(lines)
