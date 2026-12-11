# claude-mv

```sh
curl -fsSL https://raw.githubusercontent.com/bondedloops/claude-mv/main/install.sh | sh
```

macOS (Apple Silicon) and Linux (x86_64, arm64). Windows via WSL.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/bondedloops/claude-mv/main/install.sh | sh
```

It installes claude-mv binary under ~/.local/bin. Please add that location in $PATH if you haven't already, with:

```
export PATH="$PATH:$HOME/.local/bin"
```

and put it in your shell's profile file such as ~/.zshrc

The installer picks the release asset for your OS and CPU, verifies it against the
release's `SHA256SUMS`, and installs it to `~/.local/bin/claude-mv` (no sudo). If that
directory is not on your `PATH` it prints the line to add. Options (environment):

| Variable | Default | Meaning |
|---|---|---|
| `CLAUDE_MV_VERSION` | latest release | release tag to install, e.g. `v0.2.0` |
| `CLAUDE_MV_INSTALL_DIR` | `$HOME/.local/bin` | install directory |
| `CLAUDE_MV_DOWNLOAD_URL` | `https://github.com/bondedloops/claude-mv/releases` | base URL of a mirror |

```sh
curl -fsSL https://raw.githubusercontent.com/bondedloops/claude-mv/main/install.sh | CLAUDE_MV_VERSION=v0.2.0 sh
```

## Usage

Move (or copy) a project folder **and** the Claude Code state that is keyed by
its path, so `/resume`, memory, per-project settings and history keep working at
the new location.

```sh
claude-mv ~/code/proj ~/work/proj            # dry run: prints exactly what would change
claude-mv --apply ~/code/proj ~/work/proj    # do it (backup first, auto-rollback on failure)
```

Default is a **dry run** that changes nothing. Nothing happens without `--apply`.

A single static binary written in Rust. It has no runtime dependencies (no bash, python
or lsof needed).

## Supported platforms

| Platform | Release asset |
|---|---|
| macOS on Apple Silicon | `claude-mv-macos-arm64` |
| Linux x86_64 (static, musl) | `claude-mv-linux-x86_64` |
| Linux aarch64 (static, musl) | `claude-mv-linux-arm64` |
| Windows | via WSL, using the Linux binary |

Intel Macs are not supported. The Linux binaries are statically linked and run on any
distribution.

## What it moves

| State | Where | How |
|---|---|---|
| Transcripts, subagents, tool results, `*.meta.json`, memory | `~/.claude/projects/<encoded-path>/` for the folder **and every subfolder/worktree** | dir renamed to the new encoding, old path rewritten inside every file |
| Per-project settings | `"projects"` keys in `~/.claude.json` | keys moved (other content preserved) |
| Prompt history | `~/.claude/history.jsonl` | old path rewritten |
| Session records | `~/.claude/sessions/*.json` | rewritten **only if the session is over** (its pid is gone, or now belongs to a non-Claude process); live ones are left alone |
| Project config | `.mcp.json`, `.claude/settings.json`, `.claude/settings.local.json` in the folder and its git worktrees | rewritten, JSON validated |
| Git worktrees | `.git/worktrees/*`, worktree `.git` files | `git worktree repair` |
| Herdr panes | `~/.config/herdr/session.json` | rewritten only while the Herdr server is **not** running (it would overwrite the file); otherwise the stale entries are listed |
| Xcode (macOS only) | `.app` bundles, `DerivedData*` | apps unregistered from LaunchServices; a `DerivedData*` dir is deleted after success only if it looks like Xcode's (has `ModuleCache.noindex`, `Build`, `Index.noindex`, `Index`, `Logs` or `info.plist` at its top level); others are listed and left alone. On Linux neither is touched |

Which `projects` dirs belong to the folder is decided from the `cwd` recorded in
their transcripts, never from the (lossy) dir name alone, so a sibling such as
`proj2` or `proj-old` is never touched.

The old path is rewritten only at a clean boundary: it must not be preceded by a
name character, and must be followed by `/ " ' \` whitespace `` ) ] } , ; : ` < > | & ? # ``
or the end of the data. `/x/proj2`, `/x/proj-old`, `/x/proj.bak` and `/pre/x/proj`
are never changed.

## Modes and options

```text
claude-mv [options] <old> <new>                  move
claude-mv [options] --copy <folder> <new>        copy folder + duplicate its Claude state
claude-mv [options] --already-moved [<old>] <new>  folder was moved by hand: fix state only
```

* **Destination follows GNU `mv`**: `<new>` that does not exist → rename; an existing
  dir with a trailing slash (`~/contrib/`) → move into it; an existing dir without
  the slash → also into it, but you are asked `[y/N]` first (or pass `-y`). A file
  or a symlink as `<new>` is refused.
* `--copy`: the original folder and all of its state stay untouched; the copy gets
  its own projects dirs and `~/.claude.json` keys; history lines are duplicated.
* `--already-moved <new>`: `<old>` is detected from Claude's records (same folder
  name, path no longer exists). If more than one candidate matches they are listed
  and nothing is done.
* `--symlink`: leave `old -> new`.
* `--json`: machine-readable report on stdout (human log on stderr), including per-file
  occurrence counts and line counts before/after.
* `--encode <path>`: print the `~/.claude/projects` folder name for a path.
* `--version`, `-h/--help`.

## Safety

* **Checks before anything changes**: paths, GNU-mv destination rules, no running
  Claude session inside the folder (see below), no target projects dir already present (no
  merging), no `~/.claude.json` key collision, and a **permission preflight** of every
  file and directory it will read or write (with a suggested `chmod`/`chown` fix).
* **Running sessions**: a Claude Code process (a process named `claude`, or a `node`
  process running Claude Code) whose working directory is inside the folder, or a live
  `~/.claude/sessions/*.json` record whose cwd is inside it, blocks the move (exit 3).
  A record is live when its pid is a running Claude process by the same rule; a pid
  that exists but cannot be inspected (another user's process) is counted as live, a
  pid reused by some other program is not.
  Processes are read from `/proc` on Linux and the process table on macOS (no `lsof`);
  a process whose working directory cannot be read produces a warning. The check is
  repeated right before the folder is moved.
* **Backup**: a `tar.gz` of every affected file in `~/.claude-mv-backups/`, named
  `<timestamp>-<folder>.tar.gz` (`-1`, `-2`, ... appended if that name exists).
* **Automatic rollback**: every change is journaled before it is made (originals are
  kept as hard links or copies). If any step fails, verification fails, or you press
  Ctrl-C / send SIGTERM, everything is restored — folder, projects dirs, every
  rewritten file, `~/.claude.json`, history, sessions, Herdr, worktree links — and it
  exits with code 4. If the rollback itself fails, the journal is kept and manual
  UNDO commands are printed (exit 6).
* **Verification** after applying: no old path left (including the Herdr
  `session.json` when it was rewritten), JSON still valid, and every rewritten file has
  the same number of lines as before.
* Moving to a **different filesystem** copies first and deletes the original only
  after verification succeeded.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | ok (or dry run ok) |
| 1 | error / refused (bad arguments, checks or preflight failed) |
| 2 | nothing to do |
| 3 | Claude sessions are running inside the folder |
| 4 | failed during `--apply`; everything was rolled back |
| 5 | cancelled by the user (answered no, or Ctrl-C before any change) |
| 6 | rollback failed; follow the printed manual UNDO |

## Path encoding (verified)

Claude Code (checked on 2.1.341) names `~/.claude/projects/<dir>` by replacing
**every** non-alphanumeric character of the absolute path with `-` (a folder
`a b@c+d` becomes `a-b-c-d`). Paths whose encoding is longer than 200 characters
are cut to 200 and get `-<hash>` appended, where the hash is the base-36 absolute
value of a Java-style 32-bit string hash of the raw path. Both were confirmed with a
real `claude -p` run; `tests/run.sh` includes that observation as a test vector.

## Environment

`CLAUDE_HOME`, `CLAUDE_JSON`, `HERDR_HOME`, `CLAUDE_MV_BACKUPS` override the real
locations (used by the tests). `CLAUDE_MV_HERDR_RUNNING`, `CLAUDE_MV_LSREGISTER` and
`CLAUDE_MV_FORCE_CROSSFS` override detection of the Herdr server, the LaunchServices
tool and cross-filesystem moves.

## Limitations

* Only the `"projects"` keys of `~/.claude.json` are moved; other mentions (e.g.
  `githubRepoPaths`) are counted and reported, not changed.
* A Claude session running **anywhere** may rewrite `~/.claude.json` from memory;
  quit other sessions for the cleanest result (verification catches a lost key).
* Paths containing a newline, `"` or `\` are refused. Text that stores paths
  JSON-escaped as `\uXXXX` is not rewritten.
* Only the canonical (realpath) form of the old path is matched (`/private/tmp/x`,
  not `/tmp/x`).
* `--copy`: worktrees outside the folder stay attached to the original repo only.
* No cross-account / cross-machine copying.

## Building from source

Requires a Rust toolchain ([rustup](https://rustup.rs)).

```sh
make build                       # cargo build --release -> target/release/claude-mv
```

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
