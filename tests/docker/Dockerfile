# Linux test image for claude-mv. Architecture comes from the build/run platform
# (Apple `container build --arch arm64|amd64` or `docker build --platform linux/...`).
#
# tests/platform.sh mounts a staging dir at /mnt/src containing:
#   /mnt/src/claude-mv   the static musl binary, built with --features test-hooks
#   /mnt/src/tests/      the repo's tests/ directory
#   /mnt/src/VERSION, /mnt/src/README.md   read by tests/run.sh (--version, exit-code table)
# The entrypoint copies it into the tester's home (so every file is owned by the
# non-root test user) and runs tests/run.sh; arguments are passed through as test filters.
FROM debian:bookworm-slim

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      python3 git procps util-linux gcc libc6-dev tar ca-certificates \
 && rm -rf /var/lib/apt/lists/*

RUN useradd --create-home --shell /bin/bash tester
USER tester
WORKDIR /home/tester
ENV HOME=/home/tester

ENTRYPOINT ["/bin/sh", "-c", "set -e; rm -rf \"$HOME/src\"; mkdir \"$HOME/src\"; cp -R /mnt/src/. \"$HOME/src/\"; chmod +x \"$HOME/src/claude-mv\"; export CLAUDE_MV_BIN=\"$HOME/src/claude-mv\"; echo \"container: $(uname -sm), user $(id -un) (uid $(id -u))\"; exec bash \"$HOME/src/tests/run.sh\" \"$@\"", "run-tests"]
