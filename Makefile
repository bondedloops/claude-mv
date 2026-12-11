# Thin wrappers; the logic lives in tests/platform.sh and scripts/release.sh.
# A target that cannot run on this host (e.g. no container runtime) prints a loud
# SKIPPED warning and exits 3, which make reports as an error.
SHELL := /bin/sh
PLATFORM := sh tests/platform.sh

.PHONY: build test test-linux test-macos-silicon test-linux-arm test-linux-intel \
        test-all check-arch lint release

build:
	cargo build --release

test:
	$(PLATFORM) run native

test-linux:
	$(PLATFORM) run linux

test-macos-silicon:
	$(PLATFORM) run macos-silicon

test-linux-arm:
	$(PLATFORM) run linux-arm

test-linux-intel:
	$(PLATFORM) run linux-intel

test-all:
	$(PLATFORM) all

check-arch:
	$(PLATFORM) check-arch

lint:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings
	cargo clippy --all-targets --features test-hooks -- -D warnings
	sh -n tests/platform.sh
	sh -n install.sh
	sh -n scripts/release.sh
	bash -n tests/run.sh

# make release TAG=v0.2.0            build + verify assets, print the gh command
# make release TAG=v0.2.0 PUBLISH=1  ... and run it
release:
	@test -n "$(TAG)" || { echo "usage: make release TAG=v<VERSION> [PUBLISH=1]" >&2; exit 1; }
	sh scripts/release.sh $(TAG) $(if $(PUBLISH),--publish)
