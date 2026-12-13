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
FW_BUILD  := $(ROOT)/build/pn
# Bundle written by cloud/pipeline for the cross test of starkpel-scene (tests/pipeline_bundle.rs).
# Fixed path, written once (make clean writes a new one): starkpel-scene's build script rebuilds
# the crate and its dependents whenever STARKPEL_PIPELINE_BUNDLE changes.
PIPELINE_REF := $(ROOT)/build/pipeline-ref
EDGE_TEST_ENV = STARKPEL_PIPELINE_BUNDLE=$(PIPELINE_REF)/bundle \
	STARKPEL_PIPELINE_PUBLIC_KEY_HEX=$$(cat $(PIPELINE_REF)/public_key.hex)
# The configurations of firmware/pedal-node/tools/run_all_checks.sh. clang + ASan/UBSan needs the
# sanitizer runtime of clang (libclang-rt-<version>-dev), absent from some machines: without it that
# configuration is reported as NOT RUN, never as passed. PN_CLANG_CFLAGS reaches the clang builds.
FW_CONFIGS := gcc:OFF gcc:ON clang:OFF clang:ON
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
	@echo "  firmware       pedal node CTest suite with gcc, gcc + ASan/UBSan, clang and, when its"
	@echo "                 sanitizer runtime is installed, clang + ASan/UBSan"
	@echo "  edge           release build of starkpel-edge; cargo test with the pipeline cross test,"
	@echo "                 clippy -D warnings and rustfmt (needs make setup: the pipeline writes the bundle)"
	@echo "  pipeline       tests, lint and mypy of cloud/pipeline"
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
	for cfg in $(FW_CONFIGS); do \
		cc=$${cfg%%:*}; san=$${cfg##*:}; dir=$(FW_BUILD)-$$cc-san$$san; \
		extra=; if [ "$$cc" = clang ]; then extra="$${PN_CLANG_CFLAGS:-}"; fi; \
		if [ "$$san" = ON ] && ! echo 'int main(void){return 0;}' | \
			$$cc $$extra -x c -fsanitize=address,undefined -o /dev/null - 2>/dev/null; then \
			echo "firmware: $$cc + ASan/UBSan NOT RUN: $$cc cannot link its sanitizer runtime"; continue; fi; \
		echo "==== firmware: $$cc, sanitizers $$san"; \
		cmake -S $(ROOT)/firmware/pedal-node -B $$dir -DCMAKE_C_COMPILER=$$cc -DPN_SANITIZE=$$san \
			-DCMAKE_C_FLAGS="$$extra" >/dev/null; \
		cmake --build $$dir -j $(JOBS) >/dev/null; \
		(cd $$dir && ctest --output-on-failure -j $(JOBS)) | tail -n 3; \
	done

$(PIPELINE_REF)/public_key.hex:
	$(ROOT)/cloud/pipeline/scripts/make_reference_bundle.sh $(PIPELINE_REF) >/dev/null

edge: $(PIPELINE_REF)/public_key.hex
	cd $(ROOT)/edge && $(CARGO) build --release -p starkpel-runtime
	cd $(ROOT)/edge && $(EDGE_TEST_ENV) $(CARGO) test --workspace
	cd $(ROOT)/edge && $(EDGE_TEST_ENV) $(CARGO) clippy --workspace --all-targets -- -D warnings
	cd $(ROOT)/edge && $(CARGO) fmt --all -- --check

pipeline:
	cd $(ROOT)/cloud/pipeline && .venv/bin/python $(PYTEST) && .venv/bin/ruff check --no-cache . && .venv/bin/mypy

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
