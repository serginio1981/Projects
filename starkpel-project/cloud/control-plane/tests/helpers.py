"""Test helpers: keys and tokens generated at run time, and a builder of minimal case bundles that
does not depend on the case-preparation pipeline."""

from __future__ import annotations

import base64
import copy
import hashlib
import hmac
import io
import json
import tarfile
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

import jwt
import numpy as np
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from jwt.algorithms import ECAlgorithm, OKPAlgorithm

ROOT = Path(__file__).resolve().parents[3]
CONTRACTS = ROOT / "contracts"
EXAMPLES = CONTRACTS / "examples" / "valid"
ISSUER = "https://idp.example.invalid/realms/test"
AUDIENCE = "starkpel-control-plane"
DEVICE_ISSUER = "https://cp.example.invalid/device-tokens"
DEVICE_AUDIENCE = "starkpel-control-plane-devices"


def b64url(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


@dataclass
class TokenKeys:
    """Signing keys of a fake identity provider (ES256 and EdDSA) and of device tokens (ES256)."""

    es256: ec.EllipticCurvePrivateKey = field(default_factory=lambda: ec.generate_private_key(ec.SECP256R1()))
    eddsa: Ed25519PrivateKey = field(default_factory=Ed25519PrivateKey.generate)
    device: ec.EllipticCurvePrivateKey = field(default_factory=lambda: ec.generate_private_key(ec.SECP256R1()))
    stranger: ec.EllipticCurvePrivateKey = field(default_factory=lambda: ec.generate_private_key(ec.SECP256R1()))

    def jwks(self) -> str:
        es = ECAlgorithm.to_jwk(self.es256.public_key(), as_dict=True)
        ed = OKPAlgorithm.to_jwk(self.eddsa.public_key(), as_dict=True)
        es.update(kid="idp-es256", alg="ES256", use="sig")
        ed.update(kid="idp-eddsa", alg="EdDSA", use="sig")
        return json.dumps({"keys": [es, ed]})

    def device_jwks(self) -> str:
        key = ECAlgorithm.to_jwk(self.device.public_key(), as_dict=True)
        key.update(kid="device-es256", alg="ES256", use="sig")
        return json.dumps({"keys": [key]})

    def public_pem(self) -> bytes:
        return self.es256.public_key().public_bytes(serialization.Encoding.PEM,
                                                    serialization.PublicFormat.SubjectPublicKeyInfo)

    def user_token(self, sub: str, tenant_id: str | None, roles: list[str], *, alg: str = "ES256",
                   **overrides: Any) -> str:
        now = int(time.time())
        claims: dict[str, Any] = {"iss": ISSUER, "aud": AUDIENCE, "sub": sub, "iat": now, "nbf": now - 5,
                                  "exp": now + 600, "roles": roles}
        if tenant_id is not None:
            claims["tenant_id"] = tenant_id
        claims.update(overrides)
        claims = {k: v for k, v in claims.items() if v is not None}
        if alg == "EdDSA":
            return jwt.encode(claims, self.eddsa, algorithm="EdDSA", headers={"kid": "idp-eddsa"})
        return jwt.encode(claims, self.es256, algorithm="ES256", headers={"kid": "idp-es256"})

    def device_token(self, device_id: str, tenant_id: str) -> str:
        now = int(time.time())
        claims = {"iss": DEVICE_ISSUER, "aud": DEVICE_AUDIENCE, "sub": device_id, "tenant_id": tenant_id,
                  "roles": ["device"], "iat": now, "exp": now + 600}
        return jwt.encode(claims, self.device, algorithm="ES256", headers={"kid": "device-es256"})


def unsigned_token(claims: dict[str, Any], kid: str = "idp-es256") -> str:
    header = b64url(json.dumps({"alg": "none", "typ": "JWT", "kid": kid}).encode())
    return f"{header}.{b64url(json.dumps(claims).encode())}."


def hs256_token(claims: dict[str, Any], secret: bytes, kid: str = "idp-es256") -> str:
    """HS256 token whose HMAC key is the public key: the classic algorithm-confusion attack."""
    signing_input = (b64url(json.dumps({"alg": "HS256", "typ": "JWT", "kid": kid}).encode()) + "."
                     + b64url(json.dumps(claims).encode()))
    signature = hmac.new(secret, signing_input.encode(), hashlib.sha256).digest()
    return f"{signing_input}.{b64url(signature)}"


# --- bundle signing keys ------------------------------------------------------------------------


@dataclass
class BundleKey:
    private: Ed25519PrivateKey
    public: bytes
    key_id: str

    @classmethod
    def generate(cls) -> BundleKey:
        private = Ed25519PrivateKey.generate()
        public = private.public_key().public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw)
        return cls(private, public, "ed25519-" + hashlib.sha256(public).hexdigest()[:32])

    def pub_json(self) -> dict[str, Any]:
        """Same shape as the ``<name>.pub.json`` the pipeline writes."""
        return {"key_id": self.key_id, "algorithm": "ed25519", "public_key_hex": self.public.hex(),
                "usage": ["bundle"]}


# --- bundles --------------------------------------------------------------------------------------

TETRA_NODES = np.array([[0, 0, 0], [0.01, 0, 0], [0, 0.01, 0], [0, 0, 0.01]], dtype="<f4")
TETRA_FACES = np.array([[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]], dtype="<u4")


def _example(name: str) -> dict[str, Any]:
    return json.loads((EXAMPLES / "case-manifest" / name).read_text(encoding="utf-8"))


@dataclass
class Bundle:
    manifest: dict[str, Any]
    blobs: dict[str, bytes]
    key: BundleKey
    manifest_bytes: bytes = b""
    signature: bytes = b""

    def seal(self) -> Bundle:
        """Recompute blob descriptors from ``blobs`` and sign the manifest."""
        for name, data in self.blobs.items():
            if name in self.manifest["blobs"]:
                self.manifest["blobs"][name]["byte_length"] = len(data)
                self.manifest["blobs"][name]["sha256"] = hashlib.sha256(data).hexdigest()
        self.manifest_bytes = (json.dumps(self.manifest, indent=2) + "\n").encode()
        self.signature = self.key.private.sign(self.manifest_bytes)
        return self

    @property
    def sha256(self) -> str:
        return hashlib.sha256(self.manifest_bytes).hexdigest()

    def entries(self) -> list[tuple[str, bytes]]:
        items = [("manifest.json", self.manifest_bytes), ("manifest.sig", self.signature)]
        items += [(f"blobs/{name}.bin", data) for name, data in sorted(self.blobs.items())]
        return items

    def tar(self, extra: list[tarfile.TarInfo | tuple[str, bytes]] | None = None,
            skip: set[str] | None = None) -> bytes:
        return make_tar([e for e in self.entries() if e[0] not in (skip or set())] + list(extra or []))


def make_tar(entries: list[tarfile.TarInfo | tuple[str, bytes]]) -> bytes:
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w", format=tarfile.PAX_FORMAT) as tar:
        for entry in entries:
            if isinstance(entry, tarfile.TarInfo):
                tar.addfile(entry)
                continue
            name, data = entry
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mtime = 0
            tar.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


def special_entry(name: str, kind: bytes, linkname: str = "") -> tarfile.TarInfo:
    info = tarfile.TarInfo(name)
    info.type = kind
    info.linkname = linkname
    return info


def build_bundle(case_id: str, case_version: int, key: BundleKey, *, kind: str = "synthetic_phantom",
                 attestation: dict[str, Any] | None = None) -> Bundle:
    """A small valid bundle: the reference examples of the contracts with tiny geometry."""
    if kind == "synthetic_phantom":
        manifest = copy.deepcopy(_example("synthetic-phantom.json"))
    else:
        manifest = copy.deepcopy(_example("deidentified-study-view-only.json"))
        if attestation is not None:
            manifest["deid_attestation"] = attestation
    manifest["case_id"] = case_id
    manifest["case_version"] = case_version
    manifest["signing"]["key_id"] = key.key_id
    phases = manifest["anatomy"]["cycle"]["phase_count"]
    blobs: dict[str, bytes] = {}
    for surface in manifest["anatomy"]["surfaces"]:
        positions = np.repeat(TETRA_NODES[None, :, :], phases, axis=0)
        blobs[surface["positions"]] = positions.tobytes()
        blobs[surface["indices"]] = TETRA_FACES.tobytes()
        manifest["blobs"][surface["positions"]]["shape"] = [phases, 4, 3]
        manifest["blobs"][surface["indices"]]["shape"] = [4, 3]
    sim = manifest["sim_region"]
    if sim is not None:
        blobs[sim["nodes"]] = TETRA_NODES.tobytes()
        blobs[sim["tetrahedra"]] = np.array([[0, 1, 2, 3]], dtype="<u4").tobytes()
        blobs[sim["fixed_nodes"]] = np.array([0], dtype="<u4").tobytes()
        manifest["blobs"][sim["nodes"]]["shape"] = [4, 3]
        manifest["blobs"][sim["tetrahedra"]]["shape"] = [1, 4]
        manifest["blobs"][sim["fixed_nodes"]]["shape"] = [1]
    return Bundle(manifest, blobs, key).seal()


def example_attestation() -> dict[str, Any]:
    return json.loads((EXAMPLES / "deid-attestation" / "single-series.json").read_text(encoding="utf-8"))


# --- devices (part B) ---------------------------------------------------------------------------

ASSERTION_AUDIENCE = "urn:starkpel:control-plane:device-token-endpoint"


def make_csr(key: Any, tenant_id: str, device_id: str, *, common_name: str | None = None,
             organization: str | None = None, extra_san: str | None = None) -> str:
    """PKCS#10 request with the subject the control plane expects (CN=device, O=tenant)."""
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes
    from cryptography.x509.oid import NameOID

    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, common_name or device_id),
                      x509.NameAttribute(NameOID.ORGANIZATION_NAME, organization or tenant_id)])
    builder = x509.CertificateSigningRequestBuilder().subject_name(name)
    if extra_san is not None:
        builder = builder.add_extension(x509.SubjectAlternativeName(
            [x509.UniformResourceIdentifier(extra_san)]), critical=False)
    algorithm = None if isinstance(key, Ed25519PrivateKey) else hashes.SHA256()
    return builder.sign(key, algorithm).public_bytes(serialization.Encoding.PEM).decode("ascii")


@dataclass
class EnrolledDevice:
    tenant_id: str
    device_id: str
    key: Any
    enrollment: dict[str, Any]

    @property
    def certificate_pem(self) -> str:
        return str(self.enrollment["certificate_pem"])

    def x5t_s256(self) -> str:
        from cryptography import x509

        cert = x509.load_pem_x509_certificate(self.certificate_pem.encode("ascii"))
        return b64url(hashlib.sha256(cert.public_bytes(serialization.Encoding.DER)).digest())

    def assertion(self, *, lifetime_s: int = 60, jti: str | None = None, audience: str = ASSERTION_AUDIENCE,
                  **overrides: Any) -> str:
        import uuid

        now = int(time.time())
        claims: dict[str, Any] = {"iss": self.device_id, "sub": self.device_id, "aud": audience,
                                  "tenant_id": self.tenant_id, "iat": now, "exp": now + lifetime_s,
                                  "jti": jti or str(uuid.uuid4())}
        claims.update(overrides)
        return jwt.encode(claims, self.key, algorithm="ES256", headers={"x5t#S256": self.x5t_s256()})


# --- signed documents: a verifier written from contracts/specs/signed-documents.md ----------------


class EnvelopeRejectedError(Exception):
    def __init__(self, code: str) -> None:
        super().__init__(code)
        self.code = code


def _b64url_strict(text: str) -> bytes:
    if not isinstance(text, str) or "=" in text or not all(c.isalnum() or c in "-_" for c in text):
        raise EnvelopeRejectedError("payload_invalid")
    raw = base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))
    if b64url(raw) != text:  # canonical: no stray bits in the last character
        raise EnvelopeRejectedError("payload_invalid")
    return raw


def verify_envelope(envelope: dict[str, Any], trust_store: dict[str, tuple[bytes, set[str]]], usage: str,
                    format_field: str) -> dict[str, Any]:
    """Section 5 of signed-documents.md, in order: known key with the usage, signature over the exact
    payload bytes, strict JSON object, format field 1. Returns the document."""
    from cryptography.exceptions import InvalidSignature
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

    if set(envelope) != {"payload", "sig", "key_id"}:
        raise EnvelopeRejectedError("payload_invalid")
    entry = trust_store.get(envelope["key_id"])
    if entry is None or usage not in entry[1]:
        raise EnvelopeRejectedError("unknown_key")
    payload = _b64url_strict(envelope["payload"])
    signature = _b64url_strict(envelope["sig"])
    if len(signature) != 64:
        raise EnvelopeRejectedError("signature_invalid")
    try:
        Ed25519PublicKey.from_public_bytes(entry[0]).verify(signature, payload)
    except InvalidSignature:
        raise EnvelopeRejectedError("signature_invalid") from None

    def no_duplicates(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
        out: dict[str, Any] = {}
        for k, v in pairs:
            if k in out:
                raise EnvelopeRejectedError("payload_invalid")
            out[k] = v
        return out

    def no_constants(name: str) -> Any:
        raise EnvelopeRejectedError("payload_invalid")  # NaN and Infinity are not JSON (section 5, step 3)

    try:
        document = json.loads(payload.decode("utf-8"), object_pairs_hook=no_duplicates, parse_constant=no_constants)
    except (UnicodeDecodeError, ValueError):
        raise EnvelopeRejectedError("payload_invalid") from None
    if not isinstance(document, dict):
        raise EnvelopeRejectedError("payload_invalid")
    if document.get(format_field) != 1:
        raise EnvelopeRejectedError("unsupported_format")
    return document


# --- session logs -----------------------------------------------------------------------------


def chain_lines(records: list[dict[str, Any]]) -> bytes:
    """Serialise records as a session log with a correct hash chain (seq and prev are set here)."""
    prev = "0" * 64
    out = []
    for seq, record in enumerate(records):
        line = json.dumps({"seq": seq, **record, "prev": prev}, separators=(",", ":"),
                          ensure_ascii=False).encode("utf-8")
        prev = hashlib.sha256(line).hexdigest()
        out.append(line + b"\n")
    return b"".join(out)


def session_records(session_id: str, tenant_id: str, device_id: str, case: dict[str, Any], *,
                    ticket_id: str | None, operator: str = "sur-1", end: bool = True,
                    extra: list[dict[str, Any]] | None = None) -> list[dict[str, Any]]:
    """A small, schema-valid session (start from the contract vector's first record, adapted)."""
    first = json.loads((CONTRACTS / "vectors" / "session-log-chain.jsonl").read_bytes().split(b"\n", 1)[0])
    start = copy.deepcopy(first["data"])
    start.update(session_id=session_id, device={"tenant_id": tenant_id, "device_id": device_id}, case=case,
                 ticket_id=ticket_id, operator=operator,
                 authorized_users=[{"user_id": operator, "role": "surgeon"}, {"user_id": "eng-1",
                                                                              "role": "case_engineer"}])
    records: list[dict[str, Any]] = [{"t_ns": 1_000_000_000, "kind": "session_start", "data": start}]
    t = 1_000_000_000
    for item in extra or []:
        t += 10_000_000
        records.append({"t_ns": t, **item})
    if end:
        t += 10_000_000
        records.append({"t_ns": t, "kind": "session_end",
                        "data": {"tick": 700, "reason": "completed", "ended_at": "2026-01-15T14:40:00Z",
                                 "record_count": len(records) + 1, "final_state_sha256": None}})
    return records


# --- MQTT device messages (bridge and telemetry tests) ---------------------------------------------

def example(kind: str, name: str) -> dict[str, Any]:
    """A contract example (``contracts/examples/valid/<kind>/<name>.json``), deep-copied."""
    return json.loads((EXAMPLES / kind / f"{name}.json").read_text(encoding="utf-8"))


TOPIC_SCHEMA = {"presence": "presence/1", "state/reported": "shadow-reported/1",
                "telemetry/metrics": "telemetry-metrics/1", "telemetry/latency": "telemetry-latency/1",
                "events": "device-event/1", "cmd/res": "command-response/1"}


@dataclass
class DeviceMessages:
    """Builds envelopes and topics as a device agent would (``contracts/specs/mqtt.md``)."""

    tenant: str
    device: str
    boot_id: str = "9d2c7f4e-1a3b-4c5d-8e9f-0a1b2c3d4e5f"
    seq: int = 0

    def topic(self, kind: str, cmd_id: str | None = None) -> str:
        suffix = f"cmd/res/{cmd_id}" if kind == "cmd/res" else kind
        return f"starkpel/v1/{self.tenant}/devices/{self.device}/{suffix}"

    def envelope(self, kind: str, data: dict[str, Any], **overrides: Any) -> dict[str, Any]:
        message = {"schema": TOPIC_SCHEMA[kind], "tenant_id": self.tenant, "device_id": self.device,
                   "boot_id": self.boot_id, "seq": self.seq, "ts": "2026-01-15T14:30:00Z", "data": data}
        message.update(overrides)
        self.seq += 1
        return message

    def message(self, kind: str, data: dict[str, Any], *, cmd_id: str | None = None,
                **overrides: Any) -> tuple[str, bytes]:
        payload = json.dumps(self.envelope(kind, data, **overrides), separators=(",", ":")).encode("utf-8")
        return self.topic(kind, cmd_id), payload

    @staticmethod
    def presence(status: str, reason: str, connected_at: str) -> dict[str, Any]:
        return {"status": status, "reason": reason, "connected_at": connected_at, "agent_version": "0.1.0"}

    @staticmethod
    def reported(version: int, *, peripheral_connected: bool = True) -> dict[str, Any]:
        data = example("shadow-reported", "steady-state-synced")
        data["version"] = version
        data["peripheral"]["connected"] = peripheral_connected
        if not peripheral_connected:
            data["peripheral"]["stop_asserted"] = True  # schema: a lost link is a stop
        return data

    @staticmethod
    def latency(p95_us: int, *, session: bool = True, window_start: str = "2026-01-15T14:30:40Z") -> dict[str, Any]:
        data = example("telemetry-latency", "session-window")
        data["window_start"] = window_start
        if not session:
            data["session_id"] = None
        for stage in data["stages"]:
            if stage["stage"] == "ingress_to_frame_emit":
                stage.update(p95_us=p95_us, p99_us=max(stage["p99_us"], p95_us), max_us=max(stage["max_us"], p95_us))
        data["runtime_target_met"] = p95_us <= data["targets"]["runtime_p95_us"]
        return data
