"""Authentication: every malformed, forged or out-of-scope token is refused without effect (EC-1)."""

from __future__ import annotations

import time

import pytest

from conftest import ADM, ENG, World
from helpers import AUDIENCE, ISSUER, hs256_token, unsigned_token
from starkpel_cp.config import Settings


def _claims(**overrides: object) -> dict[str, object]:
    now = int(time.time())
    claims: dict[str, object] = {"iss": ISSUER, "aud": AUDIENCE, "sub": "eng-1", "tenant_id": "t1",
                                 "roles": ["case_engineer"], "iat": now, "exp": now + 600}
    claims.update(overrides)
    return claims


def _cases_count(world: World) -> int:
    return len(world.client.get("/api/v1/cases", headers=world.headers(ENG)).json()["items"])


def _assert_401(world: World, token: str | None, code: str | None = None) -> None:
    headers = {} if token is None else {"Authorization": f"Bearer {token}"}
    before = _cases_count(world)
    r = world.client.post("/api/v1/cases", json={"title": "x"}, headers=headers)
    assert r.status_code == 401, r.text
    assert r.headers["content-type"].startswith("application/problem+json")
    assert r.headers["www-authenticate"] == "Bearer"
    if code is not None:
        assert r.json()["code"] == code
    assert _cases_count(world) == before  # no effect


def test_valid_tokens_es256_and_eddsa(world: World) -> None:
    for alg in ("ES256", "EdDSA"):
        token = world.keys.user_token("eng-1", "t1", [ENG], alg=alg)
        r = world.client.get("/api/v1/cases", headers={"Authorization": f"Bearer {token}"})
        assert r.status_code == 200, r.text


def test_missing_and_malformed_tokens(world: World) -> None:
    _assert_401(world, None, "missing_token")
    r = world.client.get("/api/v1/cases", headers={"Authorization": "Basic Zm9vOmJhcg=="})
    assert r.status_code == 401
    _assert_401(world, "not-a-jwt", "invalid_token")
    _assert_401(world, "a.b.c", "invalid_token")


def test_unsigned_token_alg_none(world: World) -> None:
    _assert_401(world, unsigned_token(_claims()), "invalid_token")


def test_symmetric_algorithm_with_public_key_as_secret(world: World) -> None:
    _assert_401(world, hs256_token(_claims(), world.keys.public_pem()), "invalid_token")


def test_tampered_signature(world: World) -> None:
    token = world.keys.user_token("eng-1", "t1", [ENG])
    header, _payload, signature = token.split(".")
    forged_payload = world.keys.user_token("adm-1", "t1", [ADM]).split(".")[1]
    _assert_401(world, f"{header}.{forged_payload}.{signature}", "invalid_token")


def test_expired_and_not_yet_valid(world: World) -> None:
    now = int(time.time())
    _assert_401(world, world.keys.user_token("eng-1", "t1", [ENG], exp=now - 120), "token_expired")
    _assert_401(world, world.keys.user_token("eng-1", "t1", [ENG], nbf=now + 3600), "token_not_yet_valid")


def test_missing_required_claims(world: World) -> None:
    _assert_401(world, world.keys.user_token("eng-1", "t1", [ENG], exp=None), "invalid_token")


@pytest.mark.parametrize("claim,value", [("aud", "another-service"), ("iss", "https://evil.example.invalid")])
def test_wrong_audience_or_issuer(world: World, claim: str, value: str) -> None:
    _assert_401(world, world.keys.user_token("eng-1", "t1", [ENG], **{claim: value}), "invalid_token")


def test_unknown_kid(world: World) -> None:
    import jwt

    token = jwt.encode(_claims(), world.keys.stranger, algorithm="ES256", headers={"kid": "someone-else"})
    _assert_401(world, token, "unknown_key")
    # a known kid with a key it does not hold
    token = jwt.encode(_claims(), world.keys.stranger, algorithm="ES256", headers={"kid": "idp-es256"})
    _assert_401(world, token, "invalid_token")


def test_algorithm_must_match_the_key(world: World) -> None:
    import jwt

    token = jwt.encode(_claims(), world.keys.eddsa, algorithm="EdDSA", headers={"kid": "idp-es256"})
    _assert_401(world, token, "invalid_token")


def test_device_token_from_user_issuer_is_refused(world: World) -> None:
    # A person cannot grant itself the device role: unknown or non-grantable roles are ignored.
    token = world.keys.user_token("eng-1", "t1", ["device"])
    r = world.client.get("/api/v1/device/bundles/" + "0" * 64 + "/manifest.json",
                         headers={"Authorization": f"Bearer {token}"})
    assert r.status_code == 403


def test_unknown_tenant_and_missing_tenant(world: World) -> None:
    _assert_401(world, world.keys.user_token("eng-1", "nowhere", [ENG]), "unknown_tenant")
    r = world.client.post("/api/v1/cases", json={"title": "x"}, headers=world.headers(ENG, tenant=None))
    assert r.status_code == 403


def test_suspended_tenant_is_refused(world: World) -> None:
    r = world.client.get("/api/v1/tenants/t2", headers=world.platform())
    etag = r.headers["etag"]
    r = world.client.patch("/api/v1/tenants/t2", json={"status": "suspended"},
                           headers=world.platform(**{"If-Match": etag}))
    assert r.status_code == 200, r.text
    r = world.client.get("/api/v1/cases", headers=world.headers(ENG, "t2"))
    assert r.status_code == 401 and r.json()["code"] == "unknown_tenant"


def test_settings_refuse_symmetric_algorithms(tmp_path, token_keys) -> None:
    from pydantic import ValidationError

    from conftest import make_settings

    with pytest.raises(ValidationError):
        make_settings(tmp_path, token_keys, jwt_algorithms=("HS256",))
    with pytest.raises(ValidationError):
        make_settings(tmp_path, token_keys, jwt_algorithms=("none",))
    assert isinstance(make_settings(tmp_path, token_keys), Settings)


def test_jwks_with_private_or_symmetric_material_is_refused(token_keys) -> None:
    import json

    from starkpel_cp.security.jwt import TrustedIssuer

    jwks = json.loads(token_keys.jwks())
    leaked = dict(jwks["keys"][0], d="AAAA")
    with pytest.raises(ValueError):
        TrustedIssuer(ISSUER, AUDIENCE, {"keys": [leaked]}, frozenset({"ES256"}), "user", frozenset())
    octet = {"kty": "oct", "k": "c2VjcmV0", "kid": "hs", "alg": "HS256"}
    with pytest.raises(ValueError):
        TrustedIssuer(ISSUER, AUDIENCE, {"keys": [octet]}, frozenset({"ES256"}), "user", frozenset())
