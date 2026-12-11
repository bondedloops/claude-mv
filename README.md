# claude-mv

**ATTENTION:** Current script is Mac-only! It will soon be a Mac/Linux binary. 

Move (or copy) a project folder **and** the Claude Code state that is keyed by
its path, so `/resume`, memory, per-project settings and history keep working at
the new location.

```sh
claude-mv ~/code/proj ~/work/proj            # dry run: prints exactly what would change
claude-mv --apply ~/code/proj ~/work/proj    # do it (backup first, auto-rollback on failure)
```

Default is a **dry run** that changes nothing. Nothing happens without `--apply`.

## What it moves

| State | Where | How |
|---|---|---|
| Transcripts, subagents, tool results, `*.meta.json`, memory | `~/.claude/projects/<encoded-path>/` for the folder **and every subfolder/worktree** | dir renamed to the new encoding, old path rewritten inside every file |
| Per-project settings | `"projects"` keys in `~/.claude.json` | keys moved (other content preserved) |
| Prompt history | `~/.claude/history.jsonl` | old path rewritten |
| Session records | `~/.claude/sessions/*.json` | rewritten **only if the process is dead**; live ones are left alone |
| Project config | `.mcp.json`, `.claude/settings.json`, `.claude/settings.local.json` in the folder and its git worktrees | rewritten, JSON validated |
| Git worktrees | `.git/worktrees/*`, worktree `.git` files | `git worktree repair` |
| Herdr panes | `~/.config/herdr/session.json` | rewritten only while the Herdr server is **not** running (it would overwrite the file); otherwise the stale entries are listed |
| Xcode | `.app` bundles, `DerivedData*` | apps unregistered from LaunchServices; DerivedData deleted after success |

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
  `claude` process inside the folder, no target projects dir already present (no
  merging), no `~/.claude.json` key collision, and a **permission preflight** of every
  file and directory it will read or write (with a suggested `chmod`/`chown` fix).
* **Backup**: a `tar.gz` of every affected file in `~/.claude-mv-backups/`.
* **Automatic rollback**: every change is journaled before it is made (originals are
  kept as hard links or copies). If any step fails, verification fails, or you press
  Ctrl-C / send SIGTERM, everything is restored — folder, projects dirs, every
  rewritten file, `~/.claude.json`, history, sessions, Herdr, worktree links — and it
  exits with code 4. If the rollback itself fails, the journal is kept and manual
  UNDO commands are printed (exit 6).
* **Verification** after applying: no old path left, JSON still valid, and every
  rewritten file has the same number of lines as before.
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
locations (used by the tests).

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

## Tests

```sh
make test     # fixture-based; never touches real state
```

Requires macOS `/bin/bash` (3.2 is fine), `/usr/bin/python3` (3.9 is fine), git,
and `script(1)`; the busy/live-session tests also need a C compiler (skipped otherwise).
# claude-mv
