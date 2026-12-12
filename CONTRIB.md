## Building from source

Requires a Rust toolchain ([rustup](https://rustup.rs)).

```sh
make build                       # cargo build --release -> target/release/claude-mv
```

`make build`, `tests/platform.sh` and `scripts/release.sh` load `scripts/build-env.sh`.
It remaps the repository, Cargo and home folders with `--remap-path-prefix`, so the
binaries contain no build-machine paths. `make check-arch` and the release script stop
if a binary contains such a path (see `docs/architecture.md`, ADR-003).

Cross-building the Linux binaries from macOS needs `zig` and
[`cargo-zigbuild`](https://github.com/rust-cross/cargo-zigbuild) plus the targets:

```sh
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl
cargo install cargo-zigbuild     # and: brew install zig
```

The code is kept architecture-neutral: only pure-Rust dependencies (no C code), no
`target_arch` conditionals, and identical dependency trees for both Linux targets.
`make check-arch` enforces this.

## Testing

`tests/run.sh` is a black-box acceptance suite. It runs the binary named in
`CLAUDE_MV_BIN` against fixture state built under a temp dir and never touches real
Claude, Herdr or project state. The binary must be built with `--features test-hooks`
(failure/pause injection used by the rollback tests; release builds do not contain it).
The make targets build that binary and run the suite:

| Target | What it does |
|---|---|
| `make test` | the host's own platform, run directly on the host |
| `make test-linux` | Linux for the host's CPU: directly on Linux, in a container on macOS |
| `make test-macos-silicon` | macOS Apple Silicon (only possible on such a Mac) |
| `make test-linux-arm` | Linux aarch64 (native, or in a container) |
| `make test-linux-intel` | Linux x86_64 (native, or in a container) |
| `make test-all` | `check-arch`, then every target above, then a summary table |
| `make check-arch` | builds both Linux targets, runs clippy for both, compares their dependency trees, checks there is no `cc` crate and no `target_arch` in `src/`, and that the x86_64 binary is a statically linked x86-64 ELF |
| `make lint` | `cargo fmt --check`, clippy with `-D warnings` (with and without test hooks), shell syntax checks |

Each Linux target in a container uses the static musl binary (built with
`cargo zigbuild` when cross-compiling) and an image from `tests/docker/Dockerfile`
(Debian bookworm with python3, git, procps, util-linux, gcc, tar). The suite runs as
the non-root user `tester`. On macOS the container runtime is Apple `container`
(when `container system status` reports it running), else Docker; on Linux it is
Docker. Set `CONTAINER=container` or `CONTAINER=docker` to force one. A target whose
CPU differs from the host runs under emulation and is marked `[emulated]`.

A target that cannot run on this host (macOS on Linux, no working container runtime,
no emulation for the other CPU) is **skipped** with a loud warning and exit code 3;
`make test-all` reports it as SKIP and does not count it as a failure. It exits
non-zero only if something that ran failed. Example summary on an Apple Silicon Mac:

```text
TARGET         RESULT HOW
check-arch     PASS  -
macos-silicon  PASS  native
linux-arm      PASS  container (apple container)
linux-intel    PASS  container (apple container) [emulated]
```

`tests/platform.sh detect` shows the host, its native target, the container runtime
and the tools found; `tests/platform.sh probe <target>` says whether and how a target
can run. Test filters can be passed through: `sh tests/platform.sh run linux-arm <name>`.

To run the suite on Linux directly you need: python3, git, procps, util-linux
(`script`), tar, and optionally gcc + libc6-dev (for the fake `claude` process tests):

```sh
sudo apt install python3 git procps util-linux tar gcc libc6-dev
```

When run as root, the tests that rely on file-permission denial are skipped.

## Releasing

`make help` lists every make target and variable. To release, on a macOS Apple Silicon
machine with a clean tree:

```sh
make release                  # next version; asks "Release vX.Y.Z? [y/N]"
make release BUMP=minor       # bump minor (BUMP=major for major; default is patch)
make release PUBLISH=1        # ... and run the gh command
```

The version comes from the `VERSION` file. If `v<VERSION>` has not been released yet (no
local tag, no tag on origin, no GitHub release) that version is offered as it is.
Otherwise it is bumped (`patch` by default, or `BUMP=minor` / `BUMP=major`). Nothing
happens unless you answer `y` at the prompt (it reads the terminal, so a shell without
one is refused); the tree must be clean and the tag must not exist locally or on origin.
On yes, a bump updates `VERSION`, `Cargo.toml` and `Cargo.lock` and is committed as
`Release vX.Y.Z`. `TAG=vX.Y.Z` is still accepted but must equal `v<VERSION>`; it never
bumps.

`scripts/release.sh` then builds the three release binaries without test hooks
(`cargo build` for macOS, `cargo zigbuild` for Linux) into
`target/release-assets/<tag>/` as `claude-mv-macos-arm64`, `claude-mv-linux-x86_64`
and `claude-mv-linux-arm64`, checks that none contains test-hook code and that the macOS
binary reports the right version, writes and verifies `SHA256SUMS`, runs
`make check-arch`, and ends by printing the shell-quoted commands to publish by hand:
first `git push origin <branch>` (the release commit must be on GitHub), then
`gh release create` with the tag, title, the four files and `--target <branch>`. It only
runs the gh command with `PUBLISH=1`, and refuses if the branch is not pushed. The
installer always downloads from the latest GitHub release, so publishing is what makes a
version installable.
