"""Unit tests of the demonstration helpers, against the contract vectors."""

from __future__ import annotations

import hashlib
import json
import math
from pathlib import Path

import pytest
from jsonschema import Draft202012Validator
from referencing import Registry, Resource

from e2e_lib import hand, sessionlog, tokens

ROOT = Path(__file__).resolve().parents[3]
CONTRACTS = ROOT / "contracts"
VECTORS = CONTRACTS / "vectors"
SCRIPT = ROOT / "tools" / "e2e" / "scripts" / "reference-myectomy.input-script.json"


@pytest.fixture(scope="module")
def canonical() -> dict[str, list[hand.Vec3]]:
    return hand.load_canonical_poses(VECTORS / "hand-poses.json")


def registry() -> Registry:
    resources = []
    for path in (CONTRACTS / "jsonschema").glob("*.schema.json"):
        doc = json.loads(path.read_text(encoding="utf-8"))
        resources.append((doc["$id"], Resource.from_contents(doc)))
    return Registry().with_resources(resources)


def validator(name: str) -> Draft202012Validator:
    doc = json.loads((CONTRACTS / "jsonschema" / f"{name}.schema.json").read_text(encoding="utf-8"))
    return Draft202012Validator(doc, registry=registry())


def close(a: list[float], b: list[float] | tuple[float, ...], tol: float = 1e-12) -> bool:
    return all(abs(x - y) <= tol for x, y in zip(a, b, strict=True))


def test_left_hand_vector_is_the_mirror_of_the_right_one(canonical: dict[str, list[hand.Vec3]]) -> None:
    doc = json.loads((VECTORS / "hand-poses.json").read_text(encoding="utf-8"))
    pose = doc["left_check"]["pose"]
    left = hand.mirror(canonical[pose])
    for got, want in zip(left, doc["left_check"]["joints"], strict=True):
        assert close(list(got), want, 1e-9)


def test_rotation_by_identity_and_by_a_quarter_turn() -> None:
    v = (0.1, 0.2, 0.3)
    assert close(list(hand.rotate(hand.IDENTITY, v)), v)
    q = (0.0, math.sin(math.pi / 4), 0.0, math.cos(math.pi / 4))  # +90 degrees about +Y
    assert close(list(hand.rotate(q, (1.0, 0.0, 0.0))), (0.0, 0.0, -1.0), 1e-12)


def test_slerp_takes_the_shorter_arc_and_stays_normalized() -> None:
    a = hand.IDENTITY
    b = (0.0, 0.0, 0.0, -1.0)  # same rotation, opposite sign
    mid = hand.slerp(a, b, 0.5)
    assert close(list(mid), (0.0, 0.0, 0.0, 1.0), 1e-12)
    q = hand.slerp(a, (0.0, 1.0, 0.0, 0.0), 0.5)
    assert abs(sum(c * c for c in q) - 1.0) < 1e-12
    assert close(list(q), (0.0, math.sqrt(0.5), 0.0, math.sqrt(0.5)), 1e-12)


def make_script(steps: list[dict], duration_ms: int = 1000, rate: int = 60) -> dict:
    return {"script_format": 1, "name": "t", "description": "t", "hand_frame_rate_hz": rate,
            "duration_ms": duration_ms, "steps": steps}


def test_keyframes_interpolate_as_the_contract_says(canonical: dict[str, list[hand.Vec3]]) -> None:
    model = hand.ScriptModel(make_script([
        {"t_ms": 100, "action": "hand_pose", "hand": "right", "pose": "open", "position": [0.0, 0.2, 0.0],
         "interpolation": "step"},
        {"t_ms": 300, "action": "hand_pose", "hand": "right", "pose": "open", "position": [0.1, 0.2, 0.0],
         "interpolation": "linear"},
        {"t_ms": 500, "action": "hand_pose", "hand": "right", "pose": "pinch", "position": [0.1, 0.2, 0.0],
         "interpolation": "smoothstep"},
        {"t_ms": 700, "action": "hand_pose", "hand": "right", "pose": "fist", "position": [0.1, 0.2, 0.0],
         "interpolation": "step"},
        {"t_ms": 800, "action": "hand_remove", "hand": "right"},
    ]), canonical)
    assert model.hands_at(50) == []  # absent before the first key
    palm = lambda t: model.hands_at(t)[0]["joints"][0]  # noqa: E731 - palm joint is the origin of the pose
    assert close(palm(100), (0.0, 0.2, 0.0))
    assert close(palm(200), (0.05, 0.2, 0.0), 1e-15)  # linear, u = 0.5
    # smoothstep at u = 0.25: weight 3u^2 - 2u^3 = 0.15625 on the canonical joints
    w = 0.15625
    tip_open, tip_pinch = canonical["open"][10], canonical["pinch"][10]
    want = tuple(0.1 * (i == 0) + 0.2 * (i == 1) + a + w * (b - a) for i, (a, b) in enumerate(zip(tip_open,
                                                                                               tip_pinch, strict=True)))
    assert close(model.hands_at(350)[0]["joints"][10], want, 1e-12)
    # step: the state of the previous key until the next key time
    assert close(model.hands_at(699)[0]["joints"][10], tuple(p + c for p, c in zip((0.1, 0.2, 0.0),
                                                                                    canonical["pinch"][10],
                                                                                    strict=True)), 1e-12)
    assert model.hands_at(750)[0]["joints"][10] == pytest.approx(
        [p + c for p, c in zip((0.1, 0.2, 0.0), canonical["fist"][10], strict=True)])
    assert model.hands_at(800) == []  # removed


def test_frame_count_uses_exact_integer_arithmetic(canonical: dict[str, list[hand.Vec3]]) -> None:
    assert hand.ScriptModel(make_script([], 1000, 60), canonical).frame_count() == 61
    assert hand.ScriptModel(make_script([], 1001, 60), canonical).frame_count() == 61
    assert hand.ScriptModel(make_script([], 999, 60), canonical).frame_count() == 60


def test_out_of_order_steps_are_rejected(canonical: dict[str, list[hand.Vec3]]) -> None:
    with pytest.raises(ValueError):
        hand.ScriptModel(make_script([{"t_ms": 10, "action": "command", "command": {"name": "a", "params": {}}},
                                      {"t_ms": 5, "action": "command", "command": {"name": "b", "params": {}}}]),
                         canonical)


def test_reference_script_validates_and_its_frames_validate(canonical: dict[str, list[hand.Vec3]]) -> None:
    script = json.loads(SCRIPT.read_text(encoding="utf-8"))
    errors = sorted(validator("input-script").iter_errors(script), key=str)
    assert not errors, errors[0].message if errors else ""
    model = hand.ScriptModel(script, canonical)
    frame_validator = validator("hand-frame")
    for k in range(0, model.frame_count(), 37):
        frame = {"frame_id": k, "t_capture_ns": k, "source": "sim.ws", "hands": model.hands_at(model.frame_time_ms(k))}
        problems = list(frame_validator.iter_errors(frame))
        assert not problems, problems[0].message
    timeline = model.timeline()
    assert [t for t, _, _ in timeline] == sorted(t for t, _, _ in timeline)


def test_peripheral_steps_map_to_pedal_node_sim_commands() -> None:
    assert hand.peripheral_commands({"t_ms": 0, "action": "peripheral", "clutch": True, "stop": False}) == [
        "clutch 1", "stop 0"]
    with pytest.raises(ValueError):
        hand.peripheral_commands({"t_ms": 0, "action": "peripheral", "connected": False})


def test_log_verifier_matches_the_contract_vectors() -> None:
    expected = json.loads((VECTORS / "session-log-chain.expected.json").read_text(encoding="utf-8"))
    keys = ("verdict", "records", "last_record_sha256", "truncated_tail_bytes", "first_broken_seq", "line", "reason")
    got = sessionlog.verify_chain((VECTORS / expected["file"]).read_bytes()).summary()
    assert got == {k: expected["expected"][k] for k in keys}
    for variant in expected["negative"].values():
        got = sessionlog.verify_chain((VECTORS / variant["file"]).read_bytes()).summary()
        assert got == {k: variant["expected"][k] for k in keys}, variant["file"]
    for case in expected["cases"]:
        got = sessionlog.verify_chain(bytes.fromhex(case["content_hex"])).summary()
        assert got == {k: case["expected"][k] for k in keys}, case["name"]


def test_device_assertion_carries_the_certificate_thumbprint(tmp_path: Path) -> None:
    import datetime as dt

    import jwt
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import ec
    from cryptography.x509.oid import NameOID

    key = ec.generate_private_key(ec.SECP256R1())
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "dev-1")])
    now = dt.datetime.now(dt.UTC)
    cert = (x509.CertificateBuilder().subject_name(name).issuer_name(name).public_key(key.public_key())
            .serial_number(1).not_valid_before(now).not_valid_after(now + dt.timedelta(days=1))
            .sign(key, hashes.SHA256()))
    cert_pem = cert.public_bytes(serialization.Encoding.PEM).decode("ascii")
    key_pem = key.private_bytes(serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
                                serialization.NoEncryption())
    token = tokens.device_assertion(key_pem, cert_pem, "dev-1", "tenant-a")
    header = jwt.get_unverified_header(token)
    digest = hashlib.sha256(cert.public_bytes(serialization.Encoding.DER)).digest()
    assert header["x5t#S256"] == tokens.b64url(digest)
    claims = jwt.decode(token, key.public_key(), algorithms=["ES256"], audience=tokens.DEVICE_ASSERTION_AUDIENCE)
    assert claims["iss"] == claims["sub"] == "dev-1" and claims["tenant_id"] == "tenant-a"
    assert 0 < claims["exp"] - claims["iat"] <= 120


def test_user_tokens_verify_with_the_published_jwks() -> None:
    import jwt

    issuer = tokens.Issuer("urn:e2e:idp", "urn:e2e:api")
    token = issuer.token("user-1", ["surgeon"], "tenant-a")
    jwk = jwt.PyJWK(issuer.jwks()["keys"][0])
    claims = jwt.decode(token, jwk.key, algorithms=["ES256"], audience="urn:e2e:api", issuer="urn:e2e:idp")
    assert claims["roles"] == ["surgeon"] and claims["tenant_id"] == "tenant-a"
    assert jwt.get_unverified_header(token)["kid"] == issuer.kid
