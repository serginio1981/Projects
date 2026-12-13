"""Device PKI: the per-tenant device CA, validation of certificate signing requests and issuance
of device client certificates (library ``cryptography``).

Certificate profile (decided here; ``docs/08-iot-dispositivo-y-flota.md`` section 2.1):

- subject ``CN = <device_id>, O = <tenant_id>`` (fixed by the control plane, not by the request);
- SAN of type URI ``urn:starkpel:tenant:<tenant_id>:device:<device_id>``;
- ``BasicConstraints(ca=False)``, ``KeyUsage(digitalSignature)``, ``ExtendedKeyUsage(clientAuth)``;
- validity ``device_certificate_validity_days`` (provisional design target, 180 days).

The CA is ECDSA P-256, self-signed, ``BasicConstraints(ca=True, path_length=0)``; its private key
stays in the key provider. Accepted device keys: ECDSA P-256 or P-384, Ed25519, RSA >= 3072 bits.
"""

from __future__ import annotations

import base64
from dataclasses import dataclass
from datetime import datetime, timedelta

from cryptography import x509
from cryptography.exceptions import UnsupportedAlgorithm
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, rsa
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

from ..errors import unprocessable
from ..keys.provider import KeyProvider

MIN_RSA_BITS = 3072
_EC_CURVES = {"secp256r1": "ES256", "secp384r1": "ES384"}


def san_uri(tenant_id: str, device_id: str) -> str:
    return f"urn:starkpel:tenant:{tenant_id}:device:{device_id}"


def device_subject(tenant_id: str, device_id: str) -> x509.Name:
    return x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, device_id),
                      x509.NameAttribute(NameOID.ORGANIZATION_NAME, tenant_id)])


def fingerprint(cert: x509.Certificate) -> str:
    return cert.fingerprint(hashes.SHA256()).hex()


def x5t_s256(cert: x509.Certificate) -> str:
    """JOSE ``x5t#S256`` header value of a certificate (base64url of the SHA-256 of its DER)."""
    return base64.urlsafe_b64encode(cert.fingerprint(hashes.SHA256())).rstrip(b"=").decode("ascii")


def pem(cert: x509.Certificate) -> str:
    return cert.public_bytes(serialization.Encoding.PEM).decode("ascii")


def jws_algorithm(public_key: object) -> str:
    """JWS algorithm that a device key signs its proof-of-possession assertions with."""
    if isinstance(public_key, Ed25519PublicKey):
        return "EdDSA"
    if isinstance(public_key, ec.EllipticCurvePublicKey) and public_key.curve.name in _EC_CURVES:
        return _EC_CURVES[public_key.curve.name]
    if isinstance(public_key, rsa.RSAPublicKey):
        return "PS256"
    raise ValueError("unsupported device key")


def key_algorithm_name(public_key: object) -> str:
    if isinstance(public_key, Ed25519PublicKey):
        return "ed25519"
    if isinstance(public_key, ec.EllipticCurvePublicKey):
        return "ec-" + public_key.curve.name
    if isinstance(public_key, rsa.RSAPublicKey):
        return f"rsa-{public_key.key_size}"
    return "unknown"


def _key_is_acceptable(public_key: object) -> bool:
    if isinstance(public_key, Ed25519PublicKey):
        return True
    if isinstance(public_key, ec.EllipticCurvePublicKey):
        return public_key.curve.name in _EC_CURVES
    if isinstance(public_key, rsa.RSAPublicKey):
        return public_key.key_size >= MIN_RSA_BITS
    return False


@dataclass(frozen=True)
class CheckedCsr:
    public_key: object
    algorithm: str


def check_csr(csr_pem: str, tenant_id: str, device_id: str) -> CheckedCsr:
    """Validate a PEM CSR: signature, key strength and subject. Errors are 422 problems."""
    try:
        csr = x509.load_pem_x509_csr(csr_pem.encode("ascii"))
        public_key = csr.public_key()
    except (ValueError, UnicodeEncodeError, UnsupportedAlgorithm) as exc:
        raise unprocessable("csr_invalid", "the certificate signing request cannot be read") from exc
    if not csr.is_signature_valid:
        raise unprocessable("csr_invalid", "the signature of the certificate signing request does not verify")
    if not _key_is_acceptable(public_key):
        raise unprocessable("weak_key", "accepted keys: ECDSA P-256 or P-384, Ed25519, RSA of at least 3072 bits")
    expected = {(NameOID.COMMON_NAME, device_id), (NameOID.ORGANIZATION_NAME, tenant_id)}
    attributes = [(attr.oid, attr.value) for attr in csr.subject]
    if len(attributes) != 2 or set(attributes) != expected:
        raise unprocessable("csr_subject_mismatch", "the subject must be exactly CN=<device_id>, O=<tenant_id>")
    for extension in csr.extensions:
        if not isinstance(extension.value, x509.SubjectAlternativeName):
            raise unprocessable("csr_subject_mismatch", "the request may only carry the device SAN extension")
        names = list(extension.value)
        if names != [x509.UniformResourceIdentifier(san_uri(tenant_id, device_id))]:
            raise unprocessable("csr_subject_mismatch", "the SAN does not name this device")
    return CheckedCsr(public_key, key_algorithm_name(public_key))


def build_ca_certificate(keys: KeyProvider, key_ref: str, tenant_id: str, now: datetime,
                         validity_days: int) -> x509.Certificate:
    """Self-signed certificate of a tenant device CA (the key is created in the provider)."""
    keys.ensure_key(key_ref, "ec-p256")
    public_key = keys.public_key(key_ref)
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, f"Starkpel device CA {tenant_id}"),
                      x509.NameAttribute(NameOID.ORGANIZATION_NAME, tenant_id)])
    builder = (
        x509.CertificateBuilder()
        .subject_name(name).issuer_name(name).public_key(public_key)
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - timedelta(minutes=5)).not_valid_after(now + timedelta(days=validity_days))
        .add_extension(x509.BasicConstraints(ca=True, path_length=0), critical=True)
        .add_extension(x509.KeyUsage(digital_signature=True, content_commitment=False, key_encipherment=False,
                                     data_encipherment=False, key_agreement=False, key_cert_sign=True,
                                     crl_sign=True, encipher_only=False, decipher_only=False), critical=True)
        .add_extension(x509.SubjectKeyIdentifier.from_public_key(public_key), critical=False)
    )
    return keys.sign_certificate(key_ref, builder)


def issue_device_certificate(keys: KeyProvider, ca_ref: str, ca_cert: x509.Certificate, tenant_id: str,
                             device_id: str, public_key: object, now: datetime,
                             validity_days: int) -> x509.Certificate:
    """Client certificate of one device, signed by the tenant CA."""
    builder = (
        x509.CertificateBuilder()
        .subject_name(device_subject(tenant_id, device_id)).issuer_name(ca_cert.subject)
        .public_key(public_key)  # type: ignore[arg-type]
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - timedelta(minutes=5)).not_valid_after(now + timedelta(days=validity_days))
        .add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
        .add_extension(x509.KeyUsage(digital_signature=True, content_commitment=False, key_encipherment=False,
                                     data_encipherment=False, key_agreement=False, key_cert_sign=False,
                                     crl_sign=False, encipher_only=False, decipher_only=False), critical=True)
        .add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.CLIENT_AUTH]), critical=False)
        .add_extension(x509.SubjectAlternativeName([x509.UniformResourceIdentifier(san_uri(tenant_id, device_id))]),
                       critical=False)
        .add_extension(x509.SubjectKeyIdentifier.from_public_key(public_key), critical=False)  # type: ignore[arg-type]
        .add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(ca_cert.public_key()),  # type: ignore[arg-type]
                       critical=False)
    )
    return keys.sign_certificate(ca_ref, builder)
