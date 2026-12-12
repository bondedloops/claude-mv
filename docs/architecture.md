# claude-mv architecture

This document records the architecture decisions for claude-mv.
It uses ASD-STE100 Simplified Technical English.

## ADR-001: Help text shows paths relative to the home folder

**Status:** Accepted.

**Context:** The help text shows the default locations of the Claude state.
Before this decision, the help text showed the full expanded path of each location.

**Decision:**

- The help text shows a path below `$HOME` as `~/<rest>`.
  For example: `CLAUDE_HOME=~/.claude`.
- This rule also applies to a path that comes from an environment override.
- A path that is not below `$HOME` is shown as it is.
- This rule applies only to the help text.
  The plan, the log and the `--json` report show the real paths,
  because the operator must see the exact paths that the tool changes.

**Consequence:** The help text is the same on all computers.
You can copy it into documents and issue reports.

## ADR-002: Running without arguments shows what the tool does

**Status:** Accepted.

**Decision:**

- When you run `claude-mv` without arguments, it writes to stderr:
  1. One line that tells what the tool does:
     "Cleanly and safely move/rename a coding project folder,
     without breaking or losing Claude context."
  2. The short usage lines.
  3. A reference to `--help`.
- The exit code is 1, the same as for all other usage errors.
- The first line of `--help` is the same description.

## ADR-003: Release builds contain no build-machine paths

**Status:** Accepted.

**Context:** The Rust compiler writes source file paths into the binary
(for example, in panic messages). These paths include the location of the
repository and of the Cargo registry on the build computer.

**Decision:**

- `scripts/build-env.sh` sets `CARGO_ENCODED_RUSTFLAGS` with
  `--remap-path-prefix` for these folders:

  | Build-machine folder       | Path in the binary |
  |----------------------------|--------------------|
  | the repository root        | `/build/claude-mv` |
  | `$CARGO_HOME` (`~/.cargo`) | `/cargo`           |
  | `$HOME`                    | `/home`            |

- `make build`, `tests/platform.sh` and `scripts/release.sh` load this file
  before they build. All builds thus use the same flags and share the build cache.
- Flags that are already in `CARGO_ENCODED_RUSTFLAGS` or `RUSTFLAGS` are kept.
- `scripts/release.sh` and `make check-arch` examine each binary.
  If a binary contains the repository root, `$HOME` or `$CARGO_HOME`,
  the check fails and the release stops.

**Consequence:** Release builds are more reproducible.
Two computers with the same toolchain make binaries that are more similar.
