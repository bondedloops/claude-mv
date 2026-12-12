# Thin wrappers; the logic lives in tests/platform.sh and scripts/release.sh.
# A target that cannot run on this host (e.g. no container runtime) prints a loud
# SKIPPED warning and exits 3, which make reports as an error.
SHELL := /bin/sh
PLATFORM := sh tests/platform.sh

.DEFAULT_GOAL := help

.PHONY: build test test-linux test-macos-silicon test-linux-arm test-linux-intel \
        test-all check-arch lint release help

build: ## build the release binary (cargo build --release, no build-machine paths)
	ROOT="$(CURDIR)" && . scripts/build-env.sh && cargo build --release

test: ## run the suite on the host's own platform
	$(PLATFORM) run native

test-linux: ## run the suite on Linux for the host's CPU (container on macOS)
	$(PLATFORM) run linux

test-macos-silicon: ## run the suite on macOS Apple Silicon (only on such a Mac)
	$(PLATFORM) run macos-silicon

test-linux-arm: ## run the suite on Linux aarch64 (native or container)
	$(PLATFORM) run linux-arm

test-linux-intel: ## run the suite on Linux x86_64 (native or container)
	$(PLATFORM) run linux-intel

test-all: ## check-arch, then every platform that can run here, with a summary
	$(PLATFORM) all

check-arch: ## verify both Linux targets build and stay architecture-neutral
	$(PLATFORM) check-arch

lint: ## cargo fmt, clippy (with/without test hooks), shell syntax checks
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings
	cargo clippy --all-targets --features test-hooks -- -D warnings
	sh -n tests/platform.sh
	sh -n install.sh
	sh -n scripts/release.sh
	bash -n tests/run.sh

# make release                       pick the next version, ask, build + verify, print the commands
# make release BUMP=minor|major      same, bumping minor/major instead of patch
# make release PUBLISH=1             ... and run the gh command (the branch must be pushed)
# make release TAG=v<VERSION>        must equal the VERSION file; no bump
release: ## release the next version: prompt, bump+commit, build, verify (BUMP=, PUBLISH=1)
	BUMP="$(BUMP)" sh scripts/release.sh $(TAG) $(if $(PUBLISH),--publish)

help: ## show this help
	@echo "Targets:"
	@awk 'BEGIN { FS = ":.*## " } /^[a-zA-Z0-9_-]+:.*## / { printf "  %-20s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)
	@echo ""
	@echo "Variables:"
	@echo "  BUMP=patch|minor|major  release: which part to bump (default patch)"
	@echo "  PUBLISH=1               release: also run gh release create"
	@echo "  TAG=v<VERSION>          release: must equal the VERSION file (no bump)"
	@echo "  CONTAINER=container|docker  test targets: force the container runtime"
