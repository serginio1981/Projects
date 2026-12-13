"""Static checks of the deployment files (nothing here needs Docker or a cluster).

- Every YAML file parses with PyYAML and has no duplicate key.
- Kubernetes manifests: apiVersion/kind/metadata.name; selectors match pod labels; Service target
  ports exist in the selected containers; references to ConfigMaps, Secrets, volumes, claims and
  service accounts resolve; every container runs unprivileged with requests and limits; the
  Kustomize resource and patch lists match the files.
- Every ``STARKPEL_CP_*`` name used anywhere is a real setting of the control plane
  (``starkpel_cp.config.Settings``), and the commands are the real entry points.
- The Dockerfile only copies paths that exist and runs the same commands as the manifests.
- The bridge ACL grants exactly the bridge's own subscriptions (``starkpel_cp.bridge.ingest``).
- No real secret in any file.
"""

from __future__ import annotations

import re
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
import yaml

DEPLOY = Path(__file__).resolve().parents[1]
ROOT = DEPLOY.parent
COMPOSE = DEPLOY / "compose"
K8S = DEPLOY / "k8s"
DOCKERFILE = ROOT / "cloud" / "control-plane" / "Dockerfile"

# The API listens on every interface of its container (port mapping / Service in front of it).
API_COMMAND = ["uvicorn", "--factory", "starkpel_cp.main:create_app", "--host", "0.0.0.0", "--port", "8000",  # noqa: S104
               "--no-access-log", "--no-server-header", "--log-config", "/app/uvicorn-logging.json"]
BRIDGE_COMMAND = ["python", "-m", "starkpel_cp.bridge"]
MIGRATE_COMMAND = ["alembic", "-c", "/app/alembic.ini", "upgrade", "head"]


# --- YAML with duplicate-key detection --------------------------------------------------------------
class DuplicateKeyError(ValueError):
    pass


class StrictLoader(yaml.SafeLoader):
    """SafeLoader that refuses duplicate keys (merge keys ``<<`` are resolved normally)."""


def _construct_mapping(loader: StrictLoader, node: yaml.MappingNode, deep: bool = False) -> dict[Any, Any]:
    seen: set[Any] = set()
    for key_node, _value_node in node.value:
        if key_node.tag == "tag:yaml.org,2002:merge":
            continue
        key = loader.construct_object(key_node, deep=deep)
        if key in seen:
            raise DuplicateKeyError(f"duplicate key {key!r} at line {key_node.start_mark.line + 1}")
        seen.add(key)
    return yaml.SafeLoader.construct_mapping(loader, node, deep=deep)


StrictLoader.add_constructor(yaml.resolver.BaseResolver.DEFAULT_MAPPING_TAG, _construct_mapping)


def load_all(path: Path) -> list[Any]:
    with path.open(encoding="utf-8") as handle:
        return [doc for doc in yaml.load_all(handle, Loader=StrictLoader) if doc is not None]


YAML_FILES = sorted(p for p in DEPLOY.rglob("*.y*ml") if ".venv" not in p.parts)


def test_yaml_loader_detects_duplicates() -> None:
    with pytest.raises(DuplicateKeyError):
        yaml.load("a: 1\na: 2\n", Loader=StrictLoader)  # noqa: S506
    merged = yaml.load("x: &x {a: 1}\ny:\n  <<: *x\n  b: 2\n", Loader=StrictLoader)  # noqa: S506
    assert merged["y"] == {"a": 1, "b": 2}


@pytest.mark.parametrize("path", YAML_FILES, ids=lambda p: str(p.relative_to(DEPLOY)))
def test_yaml_parses_without_duplicate_keys(path: Path) -> None:
    assert load_all(path), f"{path} is empty"


# --- Kubernetes ---------------------------------------------------------------------------------------
def kustomization(directory: Path) -> dict[str, Any]:
    return load_all(directory / "kustomization.yaml")[0]


def base_resources() -> list[dict[str, Any]]:
    docs: list[dict[str, Any]] = []
    for name in kustomization(K8S / "base")["resources"]:
        docs.extend(load_all(K8S / "base" / name))
    return docs


RESOURCES = base_resources()
WORKLOAD_KINDS = {"Deployment", "Job"}


def workloads() -> Iterator[dict[str, Any]]:
    return (doc for doc in RESOURCES if doc["kind"] in WORKLOAD_KINDS)


def names(kind: str) -> set[str]:
    return {doc["metadata"]["name"] for doc in RESOURCES if doc["kind"] == kind}


def pod_labels(doc: dict[str, Any]) -> dict[str, str]:
    return doc["spec"]["template"]["metadata"]["labels"]


def selects(selector: dict[str, str], labels: dict[str, str]) -> bool:
    return all(labels.get(key) == value for key, value in selector.items())


def test_kustomization_lists_every_manifest_of_the_base() -> None:
    listed = set(kustomization(K8S / "base")["resources"])
    present = {p.name for p in (K8S / "base").glob("*.yaml")} - {"kustomization.yaml"}
    assert listed == present


def test_every_manifest_has_identity() -> None:
    for doc in RESOURCES:
        assert doc.get("apiVersion") and doc.get("kind") and doc.get("metadata", {}).get("name"), doc


def test_names_are_unique_per_kind() -> None:
    seen = [(doc["kind"], doc["metadata"]["name"]) for doc in RESOURCES]
    assert len(seen) == len(set(seen))


def test_deployment_selectors_match_their_templates() -> None:
    for doc in workloads():
        if doc["kind"] == "Deployment":
            assert selects(doc["spec"]["selector"]["matchLabels"], pod_labels(doc)), doc["metadata"]["name"]


def test_services_select_a_workload_and_target_an_existing_port() -> None:
    services = [doc for doc in RESOURCES if doc["kind"] == "Service"]
    assert services
    for service in services:
        targets = [w for w in workloads() if w["kind"] == "Deployment"
                   and selects(service["spec"]["selector"], pod_labels(w))]
        assert targets, service["metadata"]["name"]
        for port in service["spec"]["ports"]:
            for workload in targets:
                container_ports = [p for c in workload["spec"]["template"]["spec"]["containers"]
                                   for p in c.get("ports", [])]
                target = port.get("targetPort", port["port"])
                assert any(target in (p.get("name"), p["containerPort"]) for p in container_ports), (service, port)


def test_pdbs_and_network_policies_select_existing_pods() -> None:
    all_labels = [pod_labels(w) for w in workloads()]
    for doc in RESOURCES:
        if doc["kind"] == "PodDisruptionBudget":
            assert any(selects(doc["spec"]["selector"]["matchLabels"], labels) for labels in all_labels)
        if doc["kind"] == "NetworkPolicy":
            selector = doc["spec"]["podSelector"].get("matchLabels", {})
            assert not selector or any(selects(selector, labels) for labels in all_labels), doc["metadata"]["name"]


def test_bridge_is_single_and_recreated_without_budget() -> None:
    bridge = next(w for w in workloads() if w["metadata"]["name"] == "control-plane-bridge")
    assert bridge["spec"]["replicas"] == 1
    assert bridge["spec"]["strategy"]["type"] == "Recreate"
    for doc in RESOURCES:
        if doc["kind"] == "PodDisruptionBudget":
            assert not selects(doc["spec"]["selector"]["matchLabels"], pod_labels(bridge))


def test_references_resolve() -> None:
    config_maps, secrets, claims = names("ConfigMap"), names("Secret"), names("PersistentVolumeClaim")
    accounts = names("ServiceAccount")
    for workload in workloads():
        spec = workload["spec"]["template"]["spec"]
        assert spec["serviceAccountName"] in accounts
        volumes = {v["name"]: v for v in spec.get("volumes", [])}
        for volume in volumes.values():
            if "configMap" in volume:
                assert volume["configMap"]["name"] in config_maps
            if "secret" in volume:
                assert volume["secret"]["secretName"] in secrets
            if "persistentVolumeClaim" in volume:
                assert volume["persistentVolumeClaim"]["claimName"] in claims
        for container in spec["containers"]:
            for mount in container.get("volumeMounts", []):
                assert mount["name"] in volumes, (workload["metadata"]["name"], mount)
            for source in container.get("envFrom", []):
                if "configMapRef" in source:
                    assert source["configMapRef"]["name"] in config_maps
                if "secretRef" in source:
                    assert source["secretRef"]["name"] in secrets
            for var in container.get("env", []):
                ref = var.get("valueFrom", {}).get("secretKeyRef")
                if ref:
                    secret = next(d for d in RESOURCES
                                  if d["kind"] == "Secret" and d["metadata"]["name"] == ref["name"])
                    assert ref["key"] in secret["stringData"]


def test_containers_run_unprivileged_with_resources() -> None:
    for workload in workloads():
        spec = workload["spec"]["template"]["spec"]
        pod = spec["securityContext"]
        assert pod["runAsNonRoot"] is True and pod["runAsUser"] == 10001
        assert pod["seccompProfile"]["type"] == "RuntimeDefault"
        assert spec["automountServiceAccountToken"] is False
        for container in spec["containers"]:
            ctx = container["securityContext"]
            assert ctx["allowPrivilegeEscalation"] is False
            assert ctx["readOnlyRootFilesystem"] is True
            assert ctx["capabilities"]["drop"] == ["ALL"]
            assert set(container["resources"]) == {"requests", "limits"}
            assert {"cpu", "memory"} <= set(container["resources"]["requests"])
            assert "memory" in container["resources"]["limits"]
            assert any(m["mountPath"] == "/tmp" for m in container["volumeMounts"]), "read-only root needs /tmp"


def test_commands_are_the_real_entry_points() -> None:
    by_component = {pod_labels(w)["app.kubernetes.io/component"]: w for w in workloads()}
    command = {name: w["spec"]["template"]["spec"]["containers"][0]["command"] for name, w in by_component.items()}
    assert command == {"api": API_COMMAND, "bridge": BRIDGE_COMMAND, "migrate": MIGRATE_COMMAND}


def test_overlay_patches_target_base_resources() -> None:
    for overlay in (K8S / "overlays").iterdir():
        spec = kustomization(overlay)
        assert spec["resources"] == ["../../base"]
        for patch in spec.get("patches", []):
            doc = load_all(overlay / patch["path"])[0]
            assert (doc["kind"], doc["metadata"]["name"]) in {(d["kind"], d["metadata"]["name"]) for d in RESOURCES}
            if doc["kind"] == "Deployment":
                base = next(d for d in RESOURCES if d["kind"] == "Deployment"
                            and d["metadata"]["name"] == doc["metadata"]["name"])
                base_containers = {c["name"] for c in base["spec"]["template"]["spec"]["containers"]}
                for container in doc["spec"]["template"]["spec"]["containers"]:
                    assert container["name"] in base_containers
        base_image = kustomization(K8S / "base")["images"][0]
        for image in spec.get("images", []):
            assert image["name"] == base_image["newName"], "an overlay must match the image name the base set"


# --- control-plane settings and commands -------------------------------------------------------------
def settings_env_names() -> set[str]:
    config = pytest.importorskip("starkpel_cp.config")
    return {"STARKPEL_CP_" + name.upper() for name in config.Settings.model_fields}


def used_env_names() -> dict[str, set[str]]:
    pattern = re.compile(r"\bSTARKPEL_CP_[A-Z0-9_]+\b")
    found: dict[str, set[str]] = {}
    for path in [*YAML_FILES, COMPOSE / ".env.example", DOCKERFILE]:
        hits = set(pattern.findall(path.read_text(encoding="utf-8")))
        if hits:
            found[str(path.relative_to(ROOT))] = hits
    return found


def test_every_control_plane_variable_exists() -> None:
    real = settings_env_names()
    used = used_env_names()
    assert used, "no STARKPEL_CP_ variable found: the scan is broken"
    unknown = {path: sorted(hits - real) for path, hits in used.items() if hits - real}
    assert unknown == {}


def test_required_settings_are_provided_to_every_process() -> None:
    required = {"STARKPEL_CP_DATABASE_URL", "STARKPEL_CP_JWT_ISSUER", "STARKPEL_CP_JWT_AUDIENCE",
                "STARKPEL_CP_JWT_JWKS_FILE", "STARKPEL_CP_STORAGE_BACKEND", "STARKPEL_CP_S3_BUCKET"}
    config = {k for doc in RESOURCES if doc["kind"] == "ConfigMap" and doc["metadata"]["name"] == "control-plane-config"
              for k in doc["data"]}
    secret = {k for doc in RESOURCES if doc["kind"] == "Secret" and doc["metadata"]["name"] == "control-plane-secrets"
              for k in doc["stringData"]}
    assert required <= config | secret
    compose = load_all(COMPOSE / "docker-compose.yml")[0]
    for service in ("api", "bridge"):
        assert required <= set(compose["services"][service]["environment"])
    assert "STARKPEL_CP_KEY_PROVIDER_LOCAL_DIR" in compose["services"]["api"]["environment"]
    assert "STARKPEL_CP_KEY_PROVIDER_LOCAL_DIR" not in compose["services"]["bridge"]["environment"]


def test_compose_commands_and_dependencies() -> None:
    compose = load_all(COMPOSE / "docker-compose.yml")[0]
    services = compose["services"]
    assert services["bridge"]["command"] == BRIDGE_COMMAND
    assert services["migrate"]["command"] == MIGRATE_COMMAND
    assert "command" not in services["api"], "the API uses the image default command"
    for name, service in services.items():
        for dependency in service.get("depends_on", {}):
            assert dependency in services, (name, dependency)
        image = service["image"]
        if not image.startswith("${"):
            assert re.fullmatch(r"[a-z0-9./-]+:[0-9][0-9A-Za-z.-]*", image), f"{name}: pin an exact version tag"


def test_compose_bind_mounts_exist() -> None:
    for path in (COMPOSE / "docker-compose.yml", COMPOSE / "docker-compose.hardened.yml"):
        for name, service in load_all(path)[0]["services"].items():
            for volume in service.get("volumes", []):
                source = volume["source"] if isinstance(volume, dict) else volume.split(":")[0]
                if source.startswith("./") and not source.startswith("./local/"):
                    assert (COMPOSE / source).exists(), (path.name, name, source)


def test_dockerfile_copies_existing_paths_and_runs_the_api() -> None:
    text = DOCKERFILE.read_text(encoding="utf-8")
    logical = re.sub(r"\\\n", " ", text)
    sources = []
    for line in logical.splitlines():
        parts = line.split()
        if parts and parts[0] == "COPY" and not any(p.startswith("--from") for p in parts):
            sources.extend(parts[1:-1])
    assert sources
    for source in sources:
        assert (ROOT / source).exists(), source
    cmd = re.search(r"^CMD (\[.*\])$", logical, re.MULTILINE)
    assert cmd is not None
    assert yaml.safe_load(cmd.group(1)) == API_COMMAND
    assert re.search(r"^USER 10001:10001$", text, re.MULTILINE)
    assert "STARKPEL_CP_CONTRACTS_DIR=/app/contracts" in text


def test_bridge_acl_grants_exactly_the_bridge_subscriptions() -> None:
    ingest = pytest.importorskip("starkpel_cp.bridge.ingest")
    lines = [line.split() for line in (COMPOSE / "mosquitto/hardened/acl-bridge").read_text().splitlines()
             if line and not line.startswith("#")]
    assert lines[0] == ["user", "starkpel-cp-bridge"]
    reads = {topic for kind, access, topic in lines[1:] if kind == "topic" and access == "read"}
    writes = {topic for kind, access, topic in lines[1:] if kind == "topic" and access == "write"}
    assert reads == set(ingest.SUBSCRIPTIONS)
    assert writes == {"starkpel/v1/+/devices/+/state/desired", "starkpel/v1/+/devices/+/cmd/req/+"}
    assert all(kind == "topic" and access in {"read", "write"} for kind, access, _topic in lines[1:])


# --- secrets -----------------------------------------------------------------------------------------
TEXT_FILES = sorted(p for p in [*DEPLOY.rglob("*"), DOCKERFILE]
                    if p.is_file() and ".venv" not in p.parts and "__pycache__" not in p.parts)
SECRET_PATTERNS = [
    re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
    re.compile(r"\bAKIA[0-9A-Z]{16}\b"),
    re.compile(r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\."),  # a compact JWT
    re.compile(r"(?i)\b(gh[pousr]_[A-Za-z0-9]{20,})"),
]


@pytest.mark.parametrize("path", TEXT_FILES, ids=lambda p: str(p.relative_to(ROOT)))
def test_no_secret_material(path: Path) -> None:
    text = path.read_text(encoding="utf-8", errors="replace")
    for pattern in SECRET_PATTERNS:
        assert not pattern.search(text), (path, pattern.pattern)


def test_env_example_has_no_secret_values() -> None:
    for line in (COMPOSE / ".env.example").read_text(encoding="utf-8").splitlines():
        if line and not line.startswith("#"):
            key, _, value = line.partition("=")
            if re.search(r"PASSWORD|SECRET|ACCESS_KEY", key):
                assert value == "", key


def test_kubernetes_secrets_hold_markers_only() -> None:
    for doc in RESOURCES:
        if doc["kind"] == "Secret":
            assert "data" not in doc
            for key, value in doc["stringData"].items():
                assert "REPLACE" in value, (doc["metadata"]["name"], key)
