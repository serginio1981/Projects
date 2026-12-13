# Control-plane image: the same image runs the API, the MQTT bridge and the migrations.
#
# Build context = project root (starkpel-project/), because the image needs
# contracts/jsonschema and deploy/image/*:
#   docker build -f cloud/control-plane/Dockerfile -t starkpel-control-plane:dev .
#
# Commands (see deploy/README.md):
#   API (default):  uvicorn --factory starkpel_cp.main:create_app ...
#   MQTT bridge:    python -m starkpel_cp.bridge
#   Migrations:     alembic -c /app/alembic.ini upgrade head
#
# No secret is baked in: every STARKPEL_CP_* secret comes from the environment at run time.
# Not built in the build environment (no Docker daemon there).

ARG PYTHON_IMAGE=python:3.13.18-slim

# --- build stage: a virtual environment with the package and its pinned runtime dependencies ---
FROM ${PYTHON_IMAGE} AS build

ENV PIP_NO_CACHE_DIR=1 \
    PIP_DISABLE_PIP_VERSION_CHECK=1

RUN python -m venv /opt/venv

COPY deploy/image/constraints.txt /tmp/constraints.txt
COPY cloud/control-plane/pyproject.toml /src/control-plane/pyproject.toml
COPY cloud/control-plane/src /src/control-plane/src

RUN find /src -name __pycache__ -prune -exec rm -rf {} + \
 && /opt/venv/bin/pip install --constraint /tmp/constraints.txt "/src/control-plane[server,postgres]" \
 && /opt/venv/bin/pip check \
 && /opt/venv/bin/python -c "import starkpel_cp.main, starkpel_cp.bridge.runner"

# --- runtime stage: no compiler, no sources, unprivileged user ---------------------------------
FROM ${PYTHON_IMAGE} AS runtime

LABEL org.opencontainers.image.title="starkpel-control-plane" \
      org.opencontainers.image.description="STARKPEL control plane (API, MQTT bridge, migrations). Research prototype, not a medical device."

RUN groupadd --system --gid 10001 starkpel \
 && useradd --system --uid 10001 --gid starkpel --no-create-home --home-dir /nonexistent \
        --shell /usr/sbin/nologin starkpel \
 && install -d -m 0755 /var/lib/starkpel \
 && install -d -o 10001 -g 10001 -m 0700 /var/lib/starkpel/keys

COPY --from=build /opt/venv /opt/venv
COPY cloud/control-plane/alembic.ini /app/alembic.ini
COPY cloud/control-plane/migrations /app/migrations
COPY contracts/jsonschema /app/contracts/jsonschema
COPY deploy/image/uvicorn-logging.json /app/uvicorn-logging.json

RUN find /app -name __pycache__ -prune -exec rm -rf {} +

# STARKPEL_CP_CONTRACTS_DIR: the default in config.py assumes the source tree layout, which does
# not exist inside the image. Only contracts/jsonschema is read at run time.
ENV PATH=/opt/venv/bin:$PATH \
    PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1 \
    STARKPEL_CP_CONTRACTS_DIR=/app/contracts

WORKDIR /app
USER 10001:10001
EXPOSE 8000

CMD ["uvicorn", "--factory", "starkpel_cp.main:create_app", "--host", "0.0.0.0", "--port", "8000", \
     "--no-access-log", "--no-server-header", "--log-config", "/app/uvicorn-logging.json"]
