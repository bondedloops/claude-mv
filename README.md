# claude-mv

Cleanly and safely move/rename a coding project folder, without breaking or losing Claude context.

Available: macOS (Apple Silicon) and Linux (x86_64, arm64). Windows is supported only via WSL.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/bondedloops/claude-mv/main/install.sh | sh
```

The installer picks the release asset for your OS and CPU, verifies it against the
release's `SHA256SUMS`, and installs it to `~/.local/bin/claude-mv` (no sudo). 
Please add that location in $PATH if you haven't already, with:

```
export PATH="$PATH:$HOME/.local/bin"
```

and put it in your shell's profile file such as ~/.zshrc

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
