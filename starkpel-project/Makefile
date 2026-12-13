# STARKPEL: build, tests and end-to-end demonstration on one machine.
# Research prototype, not a medical device.
#
#   make setup      local environments (Python with uv, simulator with pnpm)
#   make test       every component's tests, one after the other
#   make demo       end-to-end demonstration (tools/e2e/run_demo.py)
#   make help       list of targets
#
# Nothing here needs Docker or a cluster. Keys, certificates and case bundles are generated at
# run time in temporary directories; none is written to the repository.

SHELL := /bin/bash
.SHELLFLAGS := -euo pipefail -c
.DEFAULT_GOAL := help

ROOT      := $(abspath $(dir $(lastword $(MAKEFILE_LIST))))
UV        ?= uv
PNPM      ?= pnpm
CARGO     ?= cargo
JOBS      ?= $(shell nproc 2>/dev/null || echo 2)
FW_BUILD  := $(ROOT)/build/pn-gcc
EDGE_BIN  := $(ROOT)/edge/target/release/starkpel-edge
E2E_PY    := $(ROOT)/tools/e2e/.venv/bin/python
SCREENSHOT := $(ROOT)/docs/img/simulador.png
PYTEST    := -m pytest -q -p no:cacheprovider
export PYTHONDONTWRITEBYTECODE := 1

.PHONY: help setup contracts firmware edge pipeline control-plane simulator deploy e2e-unit test demo bench clean

help:
	@echo "Targets:"
	@echo "  setup          Python environments (uv) and simulator dependencies (pnpm)"
	@echo "  contracts      validate schemas, examples, vectors and generators"
	@echo "  firmware       build the pedal node (host build) and run its CTest suite"
	@echo "  edge           cargo build --release of starkpel-edge and cargo test of the workspace"
	@echo "  pipeline       tests and lint of cloud/pipeline"
	@echo "  control-plane  tests and lint of cloud/control-plane"
	@echo "  simulator      build of the web simulator, unit tests and browser tests"
	@echo "  deploy         tests of the deployment artefacts (no Docker, no cluster)"
	@echo "  e2e-unit       tests and lint of tools/e2e"
	@echo "  test           all of the above except setup"
	@echo "  demo           end-to-end demonstration; writes docs/img/simulador.png"
	@echo "  bench          starkpel-edge bench on a reference bundle generated in a temporary directory"
	@echo "  clean          remove regenerable outputs (keeps .venv, node_modules and edge/target)"

# --- environments ------------------------------------------------------------------------------

comma := ,

define venv
	cd $(1) && { test -x .venv/bin/python || $(UV) venv -q -p 3.13 .venv; } && \
		$(UV) pip install -q --python .venv/bin/python $(2)
endef

setup:
	$(call venv,$(ROOT)/cloud/pipeline,-e ".[dev]")
	$(call venv,$(ROOT)/cloud/control-plane,-e ".[dev$(comma)server]")
	$(call venv,$(ROOT)/tools/e2e,-e ".[dev]")
	$(call venv,$(ROOT)/deploy,-r pyproject.toml --extra dev -e "../cloud/control-plane[server$(comma)postgres]")
	cd $(ROOT)/simulator && $(PNPM) install --frozen-lockfile

# --- components --------------------------------------------------------------------------------

contracts:
	$(E2E_PY) $(ROOT)/contracts/tools/validate.py

firmware:
	cmake -S $(ROOT)/firmware/pedal-node -B $(FW_BUILD) -DCMAKE_C_COMPILER=gcc >/dev/null
	cmake --build $(FW_BUILD) -j $(JOBS)
	cd $(FW_BUILD) && ctest --output-on-failure

edge:
	cd $(ROOT)/edge && $(CARGO) build --release -p starkpel-runtime
	cd $(ROOT)/edge && $(CARGO) test --workspace

pipeline:
	cd $(ROOT)/cloud/pipeline && .venv/bin/python $(PYTEST) && .venv/bin/ruff check --no-cache .

control-plane:
	cd $(ROOT)/cloud/control-plane && .venv/bin/python $(PYTEST) && .venv/bin/ruff check --no-cache .

simulator:
	cd $(ROOT)/simulator && $(PNPM) build && $(PNPM) test && $(PNPM) e2e

deploy:
	cd $(ROOT)/deploy && .venv/bin/python $(PYTEST) tests && .venv/bin/ruff check --no-cache .

e2e-unit:
	cd $(ROOT)/tools/e2e && .venv/bin/python $(PYTEST) && .venv/bin/ruff check --no-cache .

test: contracts firmware edge pipeline control-plane simulator deploy e2e-unit
	@echo "make test: every suite passed"

# --- demonstration and measurements ------------------------------------------------------------

demo:
	cd $(ROOT)/simulator && test -f dist/index.html || $(PNPM) build
	cd $(ROOT)/tools/e2e && $(E2E_PY) run_demo.py --screenshot $(SCREENSHOT)

bench:
	cd $(ROOT)/edge && $(CARGO) build --release -p starkpel-runtime
	tmp="$$(mktemp -d)"; trap 'rm -rf "$$tmp"' EXIT; \
		$(ROOT)/cloud/pipeline/scripts/make_reference_bundle.sh "$$tmp/ref" >/dev/null; \
		echo "nproc: $$(nproc); CPU: $$(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2- | sed 's/^ //')"; \
		$(EDGE_BIN) bench --bundle "$$tmp/ref/bundle" --pubkey "$$tmp/ref/public_key.json" --seconds 10 --markdown

clean:
	rm -rf $(ROOT)/build $(ROOT)/simulator/dist
	find $(ROOT) -path $(ROOT)/edge/target -prune -o -path '*/node_modules' -prune -o -path '*/.venv' -prune -o \
		\( -name __pycache__ -o -name .pytest_cache -o -name .ruff_cache \) -type d -print0 | xargs -0 rm -rf
	@echo "edge/target, .venv and node_modules are kept (cargo clean in edge/ removes the Rust outputs)"
