# Setup and checks for a checkout with no network after `make setup`.
# tools/full-gate.sh is still the full gate to run before a release.
#
# Cargo's downloads go under target/, so only the checkout is written to.

SHELL := /bin/bash
.SHELLFLAGS := -eo pipefail -c

export PATH := $(HOME)/.cargo/bin:$(PATH)
export CARGO_HOME := $(CURDIR)/target/cargo-home
export CARGO_BUILD_JOBS ?= 4
export RUST_TEST_THREADS ?= 4
# Keep target/ small: no incremental files, and only the line numbers that backtraces need.
export CARGO_INCREMENTAL ?= 0
export CARGO_PROFILE_DEV_DEBUG ?= line-tables-only

PY := crates/pikapro-py
VENV := $(CURDIR)/$(PY)/.venv
CARGO_FLAGS := --offline --locked

.PHONY: help setup test test-rust test-python build-python lint fmt

help: ## List the targets
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | sed -E 's/:.*## /\t/'

setup: ## Download the crates and Python packages (the only target that needs the network)
	cargo fetch --locked
	test -x $(VENV)/bin/python || uv venv --python '>=3.10' $(VENV)
	uv pip install --python $(VENV)/bin/python -q 'maturin>=1.9.4,<2' pytest numpy gymnasium pettingzoo websockets

test: test-rust test-python ## Every test

test-rust: ## The Rust tests, with the recorded Showdown battles. ARGS="-p crate --test name" for some
	cargo test $(CARGO_FLAGS) $(or $(ARGS),--workspace)

build-python: ## Build the Python extension into its virtualenv
	cd $(PY) && VIRTUAL_ENV=$(VENV) $(VENV)/bin/maturin develop --uv $(CARGO_FLAGS)

test-python: build-python ## Build the Python extension and run its tests
	cargo build -p pikapro-cli -p pikapro-showdown-server $(CARGO_FLAGS)
	cd $(PY) && PIKAPRO_CLI=$(CURDIR)/target/debug/pikapro \
	  PIKAPRO_SHOWDOWN_SERVER=$(CURDIR)/target/debug/pikapro-showdown-server \
	  $(VENV)/bin/python -m pytest -q -ra

lint: ## rustfmt, clippy (with the Python layer) and the dependency rule
	cargo fmt --all --check
	cargo clippy --workspace --all-targets $(CARGO_FLAGS) -- -D warnings
	PYO3_PYTHON=$(VENV)/bin/python cargo clippy -p pikapro-py --features python,pyo3/abi3-py310 --all-targets $(CARGO_FLAGS) -- -D warnings
	cargo metadata --no-deps --format-version 1 $(CARGO_FLAGS) | python3 .github/scripts/no_external_deps.py

fmt: ## Format the Rust code
	cargo fmt --all
