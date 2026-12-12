#!/usr/bin/env bash
# claude-mv test suite. Fixture-based only: every test builds its own fake
# CLAUDE_HOME / ~/.claude.json / Herdr dir / project folder under a temp dir.
# Never touches real Claude, Herdr or project state.
#
# Usage: CLAUDE_MV_BIN=/path/to/claude-mv tests/run.sh [test-name-substring...]
# The binary must be built with the test hooks:
#   cargo build --release --features test-hooks
#   CLAUDE_MV_BIN=$PWD/target/release/claude-mv bash tests/run.sh
# Works on macOS (BSD tools) and Linux (GNU tools). Needs python3, git, tar;
# a C compiler (cc) is optional (fake `claude`/`node` processes).

set -o pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
SRC=$(cd "$HERE/.." && pwd)
CMV=${CLAUDE_MV_BIN:-}
if [[ -z $CMV ]]; then
  echo "tests/run.sh: set CLAUDE_MV_BIN to the claude-mv binary (built with --features test-hooks)" >&2
  exit 2
fi
[[ $CMV == /* ]] || CMV=$PWD/$CMV
[[ -x $CMV && -f $CMV ]] || { echo "tests/run.sh: CLAUDE_MV_BIN is not an executable file: $CMV" >&2; exit 2; }
PY=${PY:-$(command -v python3)}
[[ -n $PY ]] || { echo "tests/run.sh: python3 not found" >&2; exit 2; }
FX="$HERE/fixture.py"
BASH_BIN=${BASH_BIN:-$(command -v bash)}
IS_ROOT=0; [[ $(id -u) == 0 ]] && IS_ROOT=1
IS_MAC=0; [[ $(uname -s) == Darwin ]] && IS_MAC=1   # Xcode handling is macOS-only

WORK=$(mktemp -d "${TMPDIR:-/tmp}/claude-mv-tests.XXXXXX")
WORK=$(cd "$WORK" && pwd -P)
trap 'rm -rf "$WORK"' EXIT

PASS=0; FAIL=0; SKIP=0; FAILED_NAMES=""

# ------------------------------------------------------------------ helpers
# fresh fixture in $R; sets env for the script
fresh() {
  R=$WORK/t$RANDOM$RANDOM/fx
  mkdir -p "$(dirname "$R")"
  OLD=$("$PY" "$FX" build "$R") || { echo "fixture build failed"; return 1; }
  R=$(cd "$R" && pwd -P)
  export CLAUDE_HOME=$R/ch CLAUDE_JSON=$R/claude.json HERDR_HOME=$R/herdr \
         CLAUDE_MV_BACKUPS=$R/backups CLAUDE_MV_HERDR_RUNNING=0 CLAUDE_MV_LSREGISTER=/usr/bin/true
  unset CLAUDE_MV_FAIL_AT CLAUDE_MV_PAUSE_AT CLAUDE_MV_PAUSE_FILE CLAUDE_MV_FAIL_ROLLBACK \
        CLAUDE_MV_FORCE_CROSSFS HC_TERMINAL_ID
  NEW="$R/dest/new place.v2"
  LOG=$(dirname "$R")/log
  cd "$R" || return 1
}
cmv() { "$CMV" "$@"; }
# run without a controlling terminal (so /dev/tty cannot be opened)
notty() { "$PY" -c 'import os,sys; os.setsid(); os.execvp(sys.argv[1], sys.argv[1:])' "$@"; }
fmode() { "$PY" -c 'import os,stat,sys; print("%o" % stat.S_IMODE(os.stat(sys.argv[1]).st_mode))' "$1"; }
snap() { "$PY" "$FX" tree "$R" backups > "$1"; }
same_tree() {  # file1 file2
  if ! diff -q "$1" "$2" >/dev/null; then
    echo "tree differs:"; diff "$1" "$2" | head -20; return 1
  fi
}
expect_rc() { [[ $1 == "$2" ]] || { echo "expected exit $2, got $1"; tail -15 "$LOG"; return 1; }; }
has() { grep -qF -- "$2" "$1" || { echo "missing in output: $2"; tail -20 "$1"; return 1; }; }
hasnt() { if grep -qF -- "$2" "$1"; then echo "unexpected in output: $2"; return 1; fi; }
check_state() { "$PY" "$FX" check "$R" "$1" "$2" || { echo "state check ($1) failed"; return 1; }; }
no_rollback_dirs() { if ls "$R/backups" 2>/dev/null | grep -q rollback; then echo "rollback dir left"; return 1; fi; }
wt_ok() { git -C "$1" status --short >/dev/null 2>&1 || { echo "worktree broken: $1"; return 1; }; }
# script(1): util-linux wants `script -qec "cmd" /dev/null`, BSD `script -q /dev/null cmd...`
pty_run() {
  if script --version 2>/dev/null | grep -q util-linux; then
    local c="" a; for a in "$@"; do c="$c $(printf '%q' "$a")"; done
    script -qec "$c" /dev/null
  else
    script -q /dev/null "$@"
  fi
}
pty_answer() {  # answer cmd... : run under a pty, type answer after a delay
  local ans=$1; shift
  { "$PY" -c 'import time; time.sleep(1.5)'; printf '%s\n' "$ans"; "$PY" -c 'import time; time.sleep(2)'; } \
    | pty_run "$@" 2>&1 | tr -d '\r'
}
# run in its own process group with default SIGINT handling, return its pid
spawn_group() {
  "$PY" -c 'import os,signal,sys
os.setpgrp(); signal.signal(signal.SIGINT, signal.SIG_DFL)
os.execvp(sys.argv[1], sys.argv[1:])' "$@" &
  SPAWNED=$!
}
wait_file() { local i=0; while [[ ! -e $1 ]] && ((i < 200)); do "$PY" -c 'import time; time.sleep(0.05)'; i=$((i + 1)); done; [[ -e $1 ]]; }
FAKE_CLAUDE=""
fake_claude_bin() {
  [[ -n $FAKE_CLAUDE ]] && return 0
  command -v cc >/dev/null 2>&1 || return 1
  mkdir -p "$WORK/fakebin"
  printf '#include <unistd.h>\nint main(){sleep(60);return 0;}\n' > "$WORK/fakebin/c.c"
  cc -o "$WORK/fakebin/claude" "$WORK/fakebin/c.c" 2>/dev/null || return 1
  FAKE_CLAUDE=$WORK/fakebin/claude
}
FAKE_NODE=""
fake_node_bin() {  # a process named `node` (argv is whatever we pass)
  [[ -n $FAKE_NODE ]] && return 0
  command -v cc >/dev/null 2>&1 || return 1
  mkdir -p "$WORK/fakenode"
  printf '#include <unistd.h>\nint main(){sleep(60);return 0;}\n' > "$WORK/fakenode/c.c"
  cc -o "$WORK/fakenode/node" "$WORK/fakenode/c.c" 2>/dev/null || return 1
  FAKE_NODE=$WORK/fakenode/node
}
skip() { echo "SKIP: $*"; return 77; }
sleep_s() { "$PY" -c 'import sys,time; time.sleep(float(sys.argv[1]))' "$1"; }

# ================================================================== tests
t_help_version_exitcodes() {
  cmv --help > "$WORK/h" || return 1
  for s in "Exit codes" "  0  ok" "  1  error" "  2  nothing to do" "  3  Claude sessions" \
           "  4  something failed" "  5  cancelled" "  6  rollback itself failed" \
           "--already-moved" "--copy" "--json" "--encode" "trailing slash"; do
    has "$WORK/h" "$s" || return 1
  done
  [[ $(cmv --version) == "claude-mv $(cat "$SRC/VERSION")" ]] || { echo "version mismatch"; return 1; }
  for s in "| 0 |" "| 6 |"; do has "$SRC/README.md" "$s" || return 1; done
}

t_usage_errors() {
  local out
  out=$(cmv 2>&1 >/dev/null); expect_rc $? 1 || return 1
  [[ $out == *"Cleanly and safely move/rename a coding project folder"* ]] || { echo "no description: $out"; return 1; }
  [[ $out == *"Usage: claude-mv"* && $out == *"--help"* ]] || { echo "no usage: $out"; return 1; }
  cmv --bogus a b > /dev/null 2>&1; expect_rc $? 1 || return 1
  cmv --copy --already-moved a b > /dev/null 2>&1; expect_rc $? 1 || return 1
  cmv --copy --symlink a b > /dev/null 2>&1; expect_rc $? 1 || return 1
  cmv onlyone > /dev/null 2>&1; expect_rc $? 1 || return 1
}

t_help_paths() {
  local out
  out=$(HOME=$WORK/home CLAUDE_HOME="$WORK/home/.claude" CLAUDE_JSON=/elsewhere/c.json cmv --help) || return 1
  [[ $(printf '%s\n' "$out" | head -n 1) == *"Cleanly and safely move/rename"* ]] || { echo "first line"; return 1; }
  [[ $out == *"CLAUDE_HOME=~/.claude"$'\n'* ]] || { echo "CLAUDE_HOME not shown as ~"; return 1; }
  [[ $out == *"CLAUDE_JSON=/elsewhere/c.json"$'\n'* ]] || { echo "outside path changed"; return 1; }
  [[ $out != *"$WORK/home"* ]] || { echo "expanded home path in help"; return 1; }
}

t_encoding_rule() {
  [[ $(cmv --encode /Users/alice/code/_quick) == -Users-alice-code--quick ]] || return 1
  [[ $(cmv --encode "/tmp/a b@c+d.e") == -tmp-a-b-c-d-e ]] || return 1
  # real observation from Claude Code 2.1.341 (long path => 200 chars + '-' + hash)
  local x y z p
  x=$(printf 'x%.0s' $(seq 1 60)); y=$(printf 'y%.0s' $(seq 1 60)); z=$(printf 'z%.0s' $(seq 1 40))
  p="/private/tmp/claude-501/s/081536728274/scratchpad/probe/a b@c+d/$x/$y/$z"
  local got; got=$(cmv --encode "$p")
  [[ $got == *-zzzzzzzzzzzzzz-2xd9iw && ${#got} == 207 ]] || { echo "long-path encoding: $got"; return 1; }
  [[ $got == $("$PY" "$FX" projname "$p") ]] || return 1
}

t_dry_run_changes_nothing() {
  fresh || return 1
  snap "$WORK/a"
  cmv "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  snap "$WORK/b"; same_tree "$WORK/a" "$WORK/b" || return 1
  has "$LOG" "Dry run complete" || return 1
  has "$LOG" "Claude projects dirs to move: 3" || return 1
  has "$LOG" "Project config files with old path: 4" || return 1
  has "$LOG" "dead.json  pid 99999  dead: rewrite" || return 1
  [[ -z $(ls "$R/backups") ]] || { echo "dry run wrote a backup"; return 1; }
}

t_apply_move_full() {
  fresh || return 1
  cmv --apply "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  check_state move "$NEW" || return 1     # every file, every boundary slot
  [[ ! -e $OLD && -d $NEW ]] || return 1
  wt_ok "$NEW/.claude/worktrees/wt1" || return 1
  [[ $(git -C "$NEW" worktree list | wc -l) -eq 2 ]] || return 1
  has "$LOG" "integrity: 21 rewritten file(s), line counts unchanged" || return 1
  if ((IS_MAC)); then
    [[ ! -e $NEW/sub/DerivedData ]] || { echo "DerivedData not deleted"; return 1; }
  else
    [[ -d $NEW/sub/DerivedData/x ]] || { echo "DerivedData deleted on non-macOS"; return 1; }
    hasnt "$LOG" "DerivedData" || return 1
  fi
  [[ $(fmode "$CLAUDE_HOME/sessions/dead.json") == 600 ]] || { echo "mode not kept"; return 1; }
  ls "$R/backups"/*.tar.gz >/dev/null || return 1
  no_rollback_dirs || return 1
}

t_boundary_each_file_type() {
  # check_state compares every generated file type byte-for-byte; this test
  # additionally spot-checks the slots in each kind of file
  fresh || return 1
  cmv --apply "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  local pd f
  pd=$CLAUDE_HOME/projects/$("$PY" "$FX" projname "$NEW")
  for f in "$pd/s1.jsonl" "$pd/s1/tool-results/r.txt" "$pd/s1/subagents/agent-a1.jsonl" \
           "$pd/s1/subagents/agent-a1.meta.json" "$pd/memory/MEMORY.md" "$CLAUDE_HOME/history.jsonl" \
           "$CLAUDE_HOME/sessions/dead.json" "$NEW/.mcp.json" "$NEW/.claude/settings.json"; do
    for s in "A:$NEW " "B:$NEW/x" "D:'$NEW'" "K:\`$NEW\`" "L:($NEW)" "M:$NEW," "N:$NEW:12" "O:[$NEW]" \
             "G:${OLD}2" "H:/pre$OLD" "I:$OLD-x" "R:$OLD.bak" "S:${OLD}_x" "T:$OLD+y"; do
      grep -qF -- "$s" "$f" || { echo "$f: missing slot $s"; return 1; }
    done
  done
  grep -qF -- "J:$NEW" "$pd/s1/tool-results/r.txt" || return 1   # end of data
  for f in "$NEW/.mcp.json" "$NEW/.claude/settings.json" "$NEW/.claude/settings.local.json" \
           "$NEW/.claude/worktrees/wt1/.mcp.json" "$CLAUDE_HOME/sessions/dead.json" "$CLAUDE_JSON"; do
    "$PY" -c 'import json,sys; json.load(open(sys.argv[1]))' "$f" || { echo "invalid JSON: $f"; return 1; }
  done
}

t_sibling_and_others_untouched() {
  fresh || return 1
  local sib="$R/code/my proj.v12"
  "$PY" "$FX" tree "$CLAUDE_HOME/projects/$("$PY" "$FX" projname "$sib")" > "$WORK/a"
  cp "$CLAUDE_HOME/sessions/other.json" "$WORK/other"
  cmv --apply "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  "$PY" "$FX" tree "$CLAUDE_HOME/projects/$("$PY" "$FX" projname "$sib")" > "$WORK/b"
  same_tree "$WORK/a" "$WORK/b" || return 1
  cmp -s "$WORK/other" "$CLAUDE_HOME/sessions/other.json" || { echo "other session changed"; return 1; }
  [[ -d $CLAUDE_HOME/projects/$("$PY" "$FX" projname "$OLD")-ghost ]] || return 1
  has "$LOG" "name is ambiguous; NOT touched" || return 1
}

rollback_at() {  # failpoint [extra env...]
  fresh || return 1
  snap "$WORK/a"
  env CLAUDE_MV_FAIL_AT="$1" "${@:2}" "$CMV" --apply "$OLD" "$NEW" > "$LOG" 2>&1
  expect_rc $? 4 || return 1
  has "$LOG" "Rolled back. Everything is as it was before." || return 1
  snap "$WORK/b"; same_tree "$WORK/a" "$WORK/b" || return 1
  no_rollback_dirs || return 1
  wt_ok "$OLD/.claude/worktrees/wt1" || return 1
}
t_rollback_after_backup()     { rollback_at after_backup; }
t_rollback_after_move()       { rollback_at after_move; }
t_rollback_mid_projects()     { rollback_at mid_projects; }
t_rollback_after_projects()   { rollback_at after_projects; }
t_rollback_after_claudejson() { rollback_at after_claudejson; }
t_rollback_after_history()    { rollback_at after_history; }
t_rollback_after_sessions()   { rollback_at after_sessions; }
t_rollback_after_configs()    { rollback_at after_configs; }
t_rollback_after_git()        { rollback_at after_git; }
t_rollback_after_herdr()      { rollback_at after_herdr; }
t_rollback_at_verify()        { rollback_at verify; }
t_rollback_with_symlink() {
  fresh || return 1; snap "$WORK/a"
  CLAUDE_MV_FAIL_AT=after_herdr cmv --apply --symlink "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 4 || return 1
  snap "$WORK/b"; same_tree "$WORK/a" "$WORK/b" || return 1
}
t_rollback_crossfs() { rollback_at verify CLAUDE_MV_FORCE_CROSSFS=1; }

t_copy_competing_destination() {
  fresh || return 1
  local pf=$WORK/paused.$RANDOM pid rc
  # Let the copy pass preflight, then have another writer claim its destination.
  CLAUDE_MV_PAUSE_AT=before_move CLAUDE_MV_PAUSE_FILE=$pf CLAUDE_MV_FAIL_AT=after_move \
    spawn_group "$CMV" --apply --copy "$OLD" "$NEW" > "$LOG" 2>&1
  pid=$SPAWNED
  if ! wait_file "$pf" || ! mkdir "$NEW" ||
     ! printf 'competing writer\n' > "$NEW/keep.txt" || ! snap "$WORK/a"; then
    kill -KILL -- -"$pid" 2>/dev/null
    wait "$pid" 2>/dev/null
    return 1
  fi
  rm -f "$pf"
  wait "$pid"; rc=$?
  expect_rc "$rc" 4 || return 1
  snap "$WORK/b" && same_tree "$WORK/a" "$WORK/b" || return 1
  no_rollback_dirs
}

signal_at() {  # pausepoint signal expected-rc
  fresh || return 1
  snap "$WORK/a"
  local pf=$WORK/paused.$RANDOM
  CLAUDE_MV_PAUSE_AT=$1 CLAUDE_MV_PAUSE_FILE=$pf spawn_group "$CMV" --apply "$OLD" "$NEW" > "$LOG" 2>&1
  local pid=$SPAWNED
  wait_file "$pf" || { echo "never reached $1"; kill -9 -- -"$pid" 2>/dev/null; return 1; }
  kill -"$2" -- -"$pid"
  wait "$pid"; expect_rc $? "$3" || return 1
  snap "$WORK/b"; same_tree "$WORK/a" "$WORK/b" || return 1
  no_rollback_dirs || return 1
}
t_sigint_after_move()           { signal_at after_move INT 4; }
t_sigint_mid_projects()         { signal_at mid_projects INT 4; }
t_sigterm_after_git()           { signal_at after_git TERM 4; }
t_sigterm_after_claudejson()    { signal_at after_claudejson TERM 4; }
t_sigint_before_changes() {
  signal_at before_backup INT 5 || return 1
  [[ -z $(ls "$R/backups") ]] || { echo "backup written"; return 1; }
}

t_rollback_failure_manual_undo() {
  fresh || return 1
  snap "$WORK/a"
  CLAUDE_MV_FAIL_AT=after_history CLAUDE_MV_FAIL_ROLLBACK=1 cmv --apply "$OLD" "$NEW" > "$LOG" 2>&1
  expect_rc $? 6 || return 1
  has "$LOG" "ROLLBACK FAILED" || return 1
  has "$LOG" "== Manual UNDO" || return 1
  sed -n '/== Manual UNDO/,$p' "$LOG" | sed '1d' | grep -v '^ *#' | grep -v '^$' | grep -v 'claude-mv:' > "$WORK/undo.sh"
  "$BASH_BIN" -e "$WORK/undo.sh" > /dev/null 2>&1 || { echo "manual undo failed"; cat "$WORK/undo.sh"; return 1; }
  rm -rf "$R/backups"/*.rollback
  snap "$WORK/b"; same_tree "$WORK/a" "$WORK/b" || return 1
}

t_crossfs_move_success() {
  fresh || return 1
  CLAUDE_MV_FORCE_CROSSFS=1 cmv --apply "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  has "$LOG" "different filesystem" || return 1
  [[ ! -e $OLD ]] || { echo "original not deleted"; return 1; }
  check_state move "$NEW" || return 1
  wt_ok "$NEW/.claude/worktrees/wt1" || return 1
}

t_preflight_refusal() {
  ((IS_ROOT)) && { skip "running as root: permission denial cannot be tested"; return; }
  fresh || return 1
  local f=$CLAUDE_HOME/projects/$("$PY" "$FX" projname "$OLD/app")/s2.jsonl
  chmod 000 "$f"
  snap "$WORK/a"
  cmv --apply "$OLD" "$NEW" > "$LOG" 2>&1; local rc=$?
  chmod 644 "$f"
  expect_rc $rc 1 || return 1
  has "$LOG" "PREFLIGHT" || return 1
  has "$LOG" "$f  (needs read" || return 1
  has "$LOG" "fix: chmod u+rw" || return 1
  has "$LOG" "preflight failed" || return 1
  chmod 000 "$f"; snap "$WORK/b"; chmod 644 "$f"
  same_tree "$WORK/a" "$WORK/b" || return 1
  chmod 000 "$f"
  cmv "$OLD" "$NEW" > "$LOG" 2>&1; rc=$?; chmod 644 "$f"
  expect_rc $rc 0 || return 1
  has "$LOG" "WARNING: --apply will refuse until the permission problems" || return 1
}

t_busy_sessions() {
  fake_claude_bin || { skip "no C compiler for a fake 'claude' process"; return; }
  fresh || return 1
  ( cd "$OLD/app" && exec "$FAKE_CLAUDE" ) &
  local bp=$!
  "$PY" -c 'import time; time.sleep(0.4)'
  snap "$WORK/a"
  cmv --apply "$OLD" "$NEW" > "$LOG" 2>&1; local rc=$?
  cmv "$OLD" "$NEW" > "$LOG.dry" 2>&1; local rc2=$?
  kill $bp 2>/dev/null; wait $bp 2>/dev/null
  expect_rc $rc 3 || return 1
  has "$LOG" "BUSY: claude pid $bp" || return 1
  expect_rc $rc2 0 || return 1
  has "$LOG.dry" "WARNING: --apply will refuse until the Claude session(s) above are closed." || return 1
  has "$LOG.dry" "Claude projects dirs to move: 3" || return 1
  snap "$WORK/b"; same_tree "$WORK/a" "$WORK/b" || return 1
}

t_sessions_live_vs_dead() {
  # a live session record under the folder means a session is open: refuse;
  # once its process is gone the (now stale) record is rewritten.
  # The Claude process runs outside the folder, so only its record can catch it.
  fake_claude_bin || { skip "no C compiler for a fake 'claude' process"; return; }
  fresh || return 1
  ( cd "$WORK" && exec "$FAKE_CLAUDE" ) &
  local bp=$!
  printf '{"pid": %d, "cwd": "%s/app", "note": "%s"}\n' "$bp" "$OLD" "$OLD" > "$CLAUDE_HOME/sessions/live.json"
  sleep_s 0.3
  snap "$WORK/a"
  cmv "$OLD" "$NEW" > "$LOG.dry" 2>&1; local rc1=$?
  cmv --apply "$OLD" "$NEW" > "$LOG" 2>&1; local rc2=$?
  snap "$WORK/b"
  kill $bp 2>/dev/null; wait $bp 2>/dev/null
  expect_rc $rc1 0 || return 1
  has "$LOG.dry" "live.json  pid $bp  LIVE: left alone" || return 1
  has "$LOG.dry" "BUSY: claude pid $bp has cwd $OLD/app (live session record sessions/live.json)" || return 1
  expect_rc $rc2 3 || return 1
  same_tree "$WORK/a" "$WORK/b" || return 1
  cmv --apply "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  has "$LOG" "live.json  pid $bp  dead: rewrite" || return 1
  grep -qF "\"cwd\": \"$NEW/app\"" "$CLAUDE_HOME/sessions/dead.json" || { echo "dead record not rewritten"; return 1; }
  grep -qF "\"cwd\": \"$NEW/app\"" "$CLAUDE_HOME/sessions/live.json" || { echo "stale record not rewritten"; return 1; }
}

t_sessions_pid_reused_not_claude() {
  # a record whose pid is alive but is not a Claude process (pid reused) is stale:
  # not busy, and rewritten like a dead one
  fresh || return 1
  ( cd "$WORK" && exec sleep 60 ) &
  local bp=$!
  printf '{"pid": %d, "cwd": "%s/app"}\n' "$bp" "$OLD" > "$CLAUDE_HOME/sessions/reused.json"
  sleep_s 0.3
  cmv --json --apply "$OLD" "$NEW" > "$WORK/out.json" 2> "$LOG"; local rc=$?
  kill $bp 2>/dev/null; wait $bp 2>/dev/null
  expect_rc $rc 0 || return 1
  has "$LOG" "reused.json  pid $bp  stale (pid now belongs to a non-Claude process): rewrite" || return 1
  hasnt "$LOG" "BUSY:" || return 1
  grep -qF "\"cwd\": \"$NEW/app\"" "$CLAUDE_HOME/sessions/reused.json" || { echo "stale record not rewritten"; return 1; }
  "$PY" - "$WORK/out.json" <<'EOF' || return 1
import json, sys
d = json.load(open(sys.argv[1]))
s = [x for x in d['sessions'] if x['path'].endswith('reused.json')]
assert len(s) == 1, s
assert s[0]['state'] == 'not-claude' and s[0]['live'] is False and s[0]['action'] == 'rewrite', s[0]
EOF
}

t_json_dry_run() {
  fresh || return 1
  cmv --json "$OLD" "$NEW" > "$WORK/out.json" 2> "$LOG"; expect_rc $? 0 || return 1
  has "$LOG" "Dry run complete" || return 1
  "$PY" - "$WORK/out.json" "$IS_MAC" <<'EOF' || return 1
import json, sys
d = json.load(open(sys.argv[1]))
is_mac = sys.argv[2] == '1'
assert d['status'] == 'dry-run' and d['exit_code'] == 0 and d['apply'] is False, d['status']
assert d['mode'] == 'move' and len(d['projects_dirs']) == 3
f = d['projects_dirs'][0]['files_detail'][0]
assert f['hits'] > 0 and f['lines_before'] >= 0 and f['lines_after'] is None
assert len(d['project_files']) == 4 and d['sessions'][0]['action'] == 'rewrite'
assert d['git_worktrees'] and bool(d['xcode']['derived_data']) == is_mac
EOF
}

t_derived_data_not_xcode() {
  # only DerivedData* dirs that look like Xcode's are deleted, and only on macOS
  fresh || return 1
  mkdir -p "$OLD/tools/DerivedDataExport" "$OLD/tools/DerivedData"
  echo keep > "$OLD/tools/DerivedDataExport/notes.txt"
  echo keep > "$OLD/tools/DerivedData/report.csv"
  cmv --json --apply "$OLD" "$NEW" > "$WORK/out.json" 2> "$LOG"; expect_rc $? 0 || return 1
  [[ -f $NEW/tools/DerivedDataExport/notes.txt ]] || { echo "non-Xcode DerivedDataExport deleted"; return 1; }
  [[ -f $NEW/tools/DerivedData/report.csv ]] || { echo "non-Xcode DerivedData deleted"; return 1; }
  if ((IS_MAC)); then
    has "$LOG" "DerivedData* dirs that are not Xcode DerivedData, left alone: 2" || return 1
    has "$LOG" "    $NEW/tools/DerivedDataExport" || return 1
    has "$LOG" "DerivedData dirs to delete after success: 1" || return 1
    has "$LOG" "  deleted $NEW/sub/DerivedData" || return 1
    [[ ! -e $NEW/sub/DerivedData ]] || { echo "Xcode DerivedData not deleted"; return 1; }
  else
    hasnt "$LOG" "DerivedData" || return 1
    [[ -d $NEW/sub/DerivedData/ModuleCache.noindex ]] || { echo "DerivedData deleted on non-macOS"; return 1; }
  fi
  "$PY" - "$WORK/out.json" "$IS_MAC" "$NEW" <<'EOF' || return 1
import json, sys
x = json.load(open(sys.argv[1]))['xcode']
new = sys.argv[3]
if sys.argv[2] == '1':
    assert x['derived_data'] == [new + '/sub/DerivedData'], x
    assert x['derived_data_skipped'] == [new + '/tools/DerivedData', new + '/tools/DerivedDataExport'], x
else:
    assert x['derived_data'] == [] and x['derived_data_skipped'] == [], x
EOF
}

t_json_apply() {
  fresh || return 1
  cmv --json --apply "$OLD" "$NEW" > "$WORK/out.json" 2> "$LOG"; expect_rc $? 0 || return 1
  "$PY" - "$WORK/out.json" <<'EOF' || return 1
import json, sys
d = json.load(open(sys.argv[1]))
assert d['status'] == 'ok' and d['exit_code'] == 0 and d['apply'] is True
assert d['integrity_ok'] is True and d['backup'].endswith('.tar.gz')
for pd in d['projects_dirs']:
    for f in pd['files_detail']:
        assert f['lines_after'] == f['lines_before'], f
assert d['history']['lines_after'] == d['history']['total_lines']
assert all(r['lines_after'] == r['lines_before'] for r in d['rewritten_files'] if r.get('check_lines', True))
EOF
}

t_json_refused_and_rolled_back() {
  fresh || return 1
  cmv --json "$OLD" "$R/nope/x" > "$WORK/o1.json" 2> /dev/null; expect_rc $? 1 || return 1
  CLAUDE_MV_FAIL_AT=after_git cmv --json --apply "$OLD" "$NEW" > "$WORK/o2.json" 2> /dev/null; expect_rc $? 4 || return 1
  "$PY" - "$WORK/o1.json" "$WORK/o2.json" <<'EOF' || return 1
import json, sys
a = json.load(open(sys.argv[1])); b = json.load(open(sys.argv[2]))
assert a['status'] == 'refused' and a['exit_code'] == 1 and 'parent' in a['message']
assert b['status'] == 'rolled-back' and b['exit_code'] == 4 and b['rollback']['ok'] is True
assert b['rollback']['actions'], b['rollback']
EOF
}

t_already_moved_explicit() {
  fresh || return 1
  mv "$OLD" "$NEW"
  cmv --already-moved "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  has "$LOG" "ALREADY MOVED" || return 1
  cmv --already-moved --apply "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  check_state move "$NEW" || return 1
  wt_ok "$NEW/.claude/worktrees/wt1" || return 1
}

t_already_moved_refusals() {
  fresh || return 1
  cmv --already-moved "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 1 || return 1   # new missing
  has "$LOG" "new folder must exist" || return 1
  mkdir -p "$NEW"
  cmv --already-moved "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 1 || return 1   # old exists
  has "$LOG" "old path still exists" || return 1
}

t_already_moved_autodetect() {
  fresh || return 1
  mv "$OLD" "$R/dest/my proj.v1"
  cmv --already-moved --apply "$R/dest/my proj.v1" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  has "$LOG" "Detected old location from Claude's records: $OLD" || return 1
  check_state move "$R/dest/my proj.v1" || return 1
}

t_already_moved_ambiguous() {
  fresh || return 1
  mv "$OLD" "$R/dest/my proj.v1"
  "$PY" - "$CLAUDE_JSON" "$R/gone/my proj.v1" <<'EOF'
import json, sys
d = json.load(open(sys.argv[1])); d['projects'][sys.argv[2]] = {}
json.dump(d, open(sys.argv[1], 'w'), indent=2)
EOF
  snap "$WORK/a"
  cmv --already-moved --apply "$R/dest/my proj.v1" > "$LOG" 2>&1; expect_rc $? 1 || return 1
  has "$LOG" "Several recorded locations" || return 1
  has "$LOG" "$OLD" || return 1
  has "$LOG" "$R/gone/my proj.v1" || return 1
  snap "$WORK/b"; same_tree "$WORK/a" "$WORK/b" || return 1
}

t_already_moved_nothing_to_do() {
  fresh || return 1
  mkdir -p "$R/dest/unrelated"
  cmv --already-moved "$R/dest/unrelated" > "$LOG" 2>&1; expect_rc $? 2 || return 1
  cmv --already-moved "$R/nothing/here" "$R/dest/unrelated" > "$LOG" 2>&1; expect_rc $? 2 || return 1
  has "$LOG" "Nothing to do" || return 1
}

t_copy_mode() {
  fresh || return 1
  "$PY" "$FX" tree "$OLD" > "$WORK/fold_a"
  cp "$CLAUDE_JSON" "$WORK/cj"; cp "$CLAUDE_HOME/history.jsonl" "$WORK/hist"
  cmv --copy --apply "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  "$PY" "$FX" tree "$OLD" > "$WORK/fold_b"
  same_tree "$WORK/fold_a" "$WORK/fold_b" || { echo "original folder changed"; return 1; }
  check_state copy "$NEW" || return 1
  wt_ok "$OLD/.claude/worktrees/wt1" || return 1
  wt_ok "$NEW/.claude/worktrees/wt1" || return 1
  [[ $(git -C "$OLD/.claude/worktrees/wt1" rev-parse --git-common-dir) == "$OLD/.git" ]] || { echo "original wt relinked"; return 1; }
  [[ $(git -C "$NEW/.claude/worktrees/wt1" rev-parse --git-common-dir) == "$NEW/.git" ]] || { echo "copy wt not linked to copy"; return 1; }
  "$PY" - "$WORK/cj" "$CLAUDE_JSON" "$WORK/hist" "$CLAUDE_HOME/history.jsonl" "$OLD" "$NEW" <<'EOF' || return 1
import json, sys
a = json.load(open(sys.argv[1])); b = json.load(open(sys.argv[2])); old, new = sys.argv[5], sys.argv[6]
for k, v in a['projects'].items():
    assert b['projects'][k] == v, k
assert b['projects'][new] == a['projects'][old] and b['projects'][new + '/app'] == a['projects'][old + '/app']
h0 = open(sys.argv[3]).read().splitlines(); h1 = open(sys.argv[4]).read().splitlines()
assert [l for l in h1 if l in h0] == h0, 'original history lines changed'
assert len(h1) == len(h0) + 2, (len(h0), len(h1))
EOF
}

# a worktree outside the folder, on branch wt-out
add_outside_wt() {
  OUTWT=$R/outside-wt
  git -C "$OLD" worktree add -q "$OUTWT" -b wt-out 2>/dev/null || { echo "git worktree add failed"; return 1; }
}

t_worktree_outside_folder_move() {
  # moving the repo re-links a worktree that lives outside the folder
  fresh || return 1
  add_outside_wt || return 1
  cmv --apply "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  wt_ok "$NEW/.claude/worktrees/wt1" || return 1
  wt_ok "$OUTWT" || return 1
  [[ $(git -C "$OUTWT" rev-parse --git-common-dir) == "$NEW/.git" ]] || { echo "outside wt not linked to moved repo"; return 1; }
  [[ $(git -C "$NEW" worktree list | wc -l) -eq 3 ]] || { git -C "$NEW" worktree list; return 1; }
}

t_worktree_outside_folder_copy() {
  # a copy must not take over a worktree outside the folder: it stays with the original
  fresh || return 1
  add_outside_wt || return 1
  cp "$OUTWT/.git" "$WORK/outgit"
  "$PY" "$FX" tree "$OLD" > "$WORK/fold_a"
  cmv --copy --apply "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  "$PY" "$FX" tree "$OLD" > "$WORK/fold_b"
  same_tree "$WORK/fold_a" "$WORK/fold_b" || { echo "original folder changed"; return 1; }
  cmp -s "$WORK/outgit" "$OUTWT/.git" || { echo "outside wt .git changed: $(cat "$OUTWT/.git")"; return 1; }
  [[ $(git -C "$OUTWT" rev-parse --git-common-dir) == "$OLD/.git" ]] || { echo "outside wt taken over"; return 1; }
  [[ $(git -C "$NEW/.claude/worktrees/wt1" rev-parse --git-common-dir) == "$NEW/.git" ]] || { echo "copy wt not linked to copy"; return 1; }
  git -C "$NEW" worktree list > "$WORK/wl"
  if grep -qF "$OUTWT" "$WORK/wl"; then echo "copy still registers the outside worktree"; cat "$WORK/wl"; return 1; fi
  has "$LOG" "copy: dropped the registration of $OUTWT" || return 1
}

t_copy_rollback() {
  fresh || return 1; snap "$WORK/a"
  CLAUDE_MV_FAIL_AT=verify cmv --copy --apply "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 4 || return 1
  snap "$WORK/b"; same_tree "$WORK/a" "$WORK/b" || return 1
}

t_dest_rename() {
  fresh || return 1
  cmv "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  has "$LOG" "final: $NEW" || return 1; hasnt "$LOG" "moved INTO" || return 1
}
t_dest_trailing_slash_into() {
  fresh || return 1
  cmv --apply "$OLD" "$R/dest/" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  has "$LOG" "(moved INTO existing $R/dest)" || return 1
  check_state move "$R/dest/my proj.v1" || return 1
}
t_dest_no_slash_no_tty_refused() {
  fresh || return 1
  notty "$CMV" "$OLD" "$R/dest" > "$LOG" 2>&1; expect_rc $? 1 || return 1
  has "$LOG" "no terminal to confirm. Use a trailing slash ($R/dest/) or -y." || return 1
}
t_dest_yes_flag() {
  fresh || return 1
  cmv -y --apply "$OLD" "$R/dest" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  check_state move "$R/dest/my proj.v1" || return 1
}
t_dest_prompt_answers() {
  command -v script >/dev/null || { skip "no script(1)"; return; }
  fresh || return 1
  snap "$WORK/a"
  local a out
  for a in y Y yes; do
    out=$(pty_answer "$a" "$CMV" "$OLD" "$R/dest")
    echo "$out" | grep -qF "Did you really mean it? [y/N]" || { echo "no prompt"; return 1; }
    echo "$out" | grep -qF "WARNING: $R/dest already exists, so my proj.v1 will be moved INTO it:" || return 1
    echo "$out" | grep -qF "Dry run complete" || { echo "answer $a did not proceed"; echo "$out" | tail -5; return 1; }
  done
  for a in N "" nope; do
    out=$(pty_answer "$a" "$CMV" "$OLD" "$R/dest"; echo "rc=$?")
    echo "$out" | grep -qF "Cancelled. Nothing was changed." || { echo "answer '$a' did not cancel"; return 1; }
  done
  # exit code 5 on cancel (script(1) passes the child's status through)
  printf 'n\n' > /dev/null
  pty_answer N "$BASH_BIN" -c "\"$CMV\" \"$OLD\" \"$R/dest\"; echo EXIT=\$?" | grep -qF "EXIT=5" || { echo "cancel exit code"; return 1; }
  pty_answer y "$BASH_BIN" -c "\"$CMV\" --apply \"$OLD\" \"$R/dest\" >/dev/null 2>&1; echo EXIT=\$?" | grep -qF "EXIT=0" || { echo "apply after y failed"; return 1; }
  check_state move "$R/dest/my proj.v1" || return 1
}
t_dest_refusals() {
  fresh || return 1
  mkdir -p "$R/dest2/my proj.v1"; touch "$R/afile"; ln -s "$R/dest" "$R/dlink"
  snap "$WORK/a"
  cmv --apply "$OLD" "$R/dest2/" > "$LOG" 2>&1; expect_rc $? 1 || return 1; has "$LOG" "final path already exists" || return 1
  cmv --apply -y "$OLD" "$R/dest2" > "$LOG" 2>&1; expect_rc $? 1 || return 1
  cmv "$OLD" "$R/afile" > "$LOG" 2>&1; expect_rc $? 1 || return 1; has "$LOG" "not a directory" || return 1
  cmv "$OLD" "$R/dlink/" > "$LOG" 2>&1; expect_rc $? 1 || return 1; has "$LOG" "is a symlink" || return 1
  cmv -y "$OLD" "$OLD/app/" > "$LOG" 2>&1; expect_rc $? 1 || return 1; has "$LOG" "inside old" || return 1
  cmv "$OLD" "$R/nope/x" > "$LOG" 2>&1; expect_rc $? 1 || return 1
  mkdir -p "$CLAUDE_HOME/projects/$("$PY" "$FX" projname "$R/dest/my proj.v1")"
  cmv --apply "$OLD" "$R/dest/" > "$LOG" 2>&1; expect_rc $? 1 || return 1; has "$LOG" "no merging" || return 1
  rmdir "$CLAUDE_HOME/projects/$("$PY" "$FX" projname "$R/dest/my proj.v1")"
  snap "$WORK/b"; same_tree "$WORK/a" "$WORK/b" || return 1
  [[ -z $(ls "$R/backups") ]] || { echo "refusal wrote a backup"; return 1; }
}
t_bad_chars_refused() {
  fresh || return 1
  cmv "$OLD" "$R/dest/we\"ird" > "$LOG" 2>&1; expect_rc $? 1 || return 1
  has "$LOG" "not supported" || return 1
}

t_symlink_option() {
  fresh || return 1
  cmv --apply --symlink "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  [[ -L $OLD && $(readlink "$OLD") == "$NEW" ]] || return 1
}

t_herdr_running_untouched() {
  fresh || return 1
  CLAUDE_MV_HERDR_RUNNING=1 cmv --apply "$OLD" "$NEW" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  has "$LOG" "Herdr is running; session.json NOT changed" || return 1
  check_state move-herdr-running "$NEW" || return 1
}

t_long_and_special_paths() {
  fresh || return 1
  local L1 L2 x
  x=$(printf 'q%.0s' $(seq 1 120))
  L1="$R/code/a b@c+d $x"; L2="$R/dest/e f@g+h $x"
  mkdir -p "$L1"
  local pd="$CLAUDE_HOME/projects/$("$PY" "$FX" projname "$L1")"
  mkdir -p "$pd"
  printf '{"cwd":"%s","message":"see %s/x"}\n' "$L1" "$L1" > "$pd/s9.jsonl"
  [[ ${#pd} -gt 0 && $(basename "$pd") == *-* ]] || return 1
  cmv --apply "$L1" "$L2" > "$LOG" 2>&1; expect_rc $? 0 || return 1
  local nd="$CLAUDE_HOME/projects/$("$PY" "$FX" projname "$L2")"
  [[ -f $nd/s9.jsonl ]] || { echo "long-path dir not renamed to $nd"; ls "$CLAUDE_HOME/projects"; return 1; }
  [[ ${#nd} -gt 200 ]] || return 1
  grep -qF "\"cwd\":\"$L2\"" "$nd/s9.jsonl" || return 1
  [[ ! -e $pd ]] || return 1
}

t_labels() {
  fresh || return 1
  mkdir -p "$WORK/fakehc"
  printf '#!/bin/sh\necho "$*" >> "%s/hc.log"\n' "$WORK" > "$WORK/fakehc/hc"; chmod +x "$WORK/fakehc/hc"
  : > "$WORK/hc.log"
  HC_TERMINAL_ID=tX PATH="$WORK/fakehc:/usr/bin:/bin:/usr/sbin:/sbin" cmv --apply "$OLD" "$NEW" > "$LOG" 2>&1 || return 1
  for s in "1/8 checks" "2/8 backup" "4/8 moving folder" "5/8 claude state" "8/8 verify" "claude-mv=done"; do
    has "$WORK/hc.log" "$s" || return 1
  done
  fresh || return 1; : > "$WORK/hc.log"
  CLAUDE_MV_FAIL_AT=after_git HC_TERMINAL_ID=tX PATH="$WORK/fakehc:/usr/bin:/bin:/usr/sbin:/sbin" cmv --apply "$OLD" "$NEW" > "$LOG" 2>&1
  has "$WORK/hc.log" "failed: git (rolled back)" || return 1
  fresh || return 1; : > "$WORK/hc.log"
  PATH="$WORK/fakehc:/usr/bin:/bin:/usr/sbin:/sbin" cmv "$OLD" "$NEW" > "$LOG" 2>&1   # no HC_TERMINAL_ID
  [[ ! -s $WORK/hc.log ]] || { echo "labelled without HC_TERMINAL_ID"; return 1; }
}

t_binary_smoke() {
  # a real executable (not a script), version from VERSION, encode works
  [[ $(head -c 2 "$CMV") != '#!' ]] || { echo "CLAUDE_MV_BIN is a script, not the binary"; return 1; }
  [[ $(cmv --version) == "claude-mv $(cat "$SRC/VERSION")" ]] || { echo "version mismatch"; return 1; }
  [[ $(cmv --encode /a/b.c) == -a-b-c ]] || return 1
}

t_busy_node_claude_code() {
  fake_node_bin || { skip "no C compiler for a fake 'node' process"; return; }
  fresh || return 1
  ( cd "$OLD/app" && exec "$FAKE_NODE" "/opt/lib/node_modules/@anthropic-ai/claude-code/cli.js" ) &
  local np=$!
  ( cd "$OLD/app" && exec "$FAKE_NODE" "/srv/some-server.js" ) &      # unrelated node: not busy
  local op=$!
  sleep_s 0.4
  snap "$WORK/a"
  cmv --apply "$OLD" "$NEW" > "$LOG" 2>&1; local rc=$?
  kill $np $op 2>/dev/null; wait $np $op 2>/dev/null
  expect_rc $rc 3 || return 1
  has "$LOG" "BUSY: claude (node) pid $np has cwd $OLD/app" || return 1
  hasnt "$LOG" "pid $op " || return 1
  snap "$WORK/b"; same_tree "$WORK/a" "$WORK/b" || return 1
}

t_busy_recheck_before_move() {
  # a session that starts after the first check is caught right before the move
  fake_claude_bin || { skip "no C compiler for a fake 'claude' process"; return; }
  fresh || return 1
  snap "$WORK/a"
  local pf=$WORK/paused.$RANDOM
  CLAUDE_MV_PAUSE_AT=before_move CLAUDE_MV_PAUSE_FILE=$pf "$CMV" --apply "$OLD" "$NEW" > "$LOG" 2>&1 &
  local pid=$!
  wait_file "$pf" || { echo "never reached before_move"; kill $pid 2>/dev/null; return 1; }
  ( cd "$WORK" && exec "$FAKE_CLAUDE" ) &   # outside the folder: only its record says it is busy
  local bp=$!
  printf '{"pid": %d, "cwd": "%s"}\n' "$bp" "$OLD" > "$CLAUDE_HOME/sessions/late.json"
  sleep_s 0.2
  rm -f "$pf"
  wait $pid; local rc=$?
  kill $bp 2>/dev/null; wait $bp 2>/dev/null
  rm -f "$CLAUDE_HOME/sessions/late.json"
  expect_rc $rc 3 || return 1
  has "$LOG" "BUSY: claude pid $bp" || return 1
  has "$LOG" "started inside the folder meanwhile" || return 1
  snap "$WORK/b"; same_tree "$WORK/a" "$WORK/b" || return 1
  no_rollback_dirs || return 1
}

t_backup_name_collisions() {
  # existing backups (for every stamp the run could pick) -> next free -N,
  # counting up past 9 without eating the name's own trailing digits
  fresh || return 1
  "$PY" - "$R/backups" <<'EOF'
import os, sys, time
t = time.time()
for k in range(-1, 15):
    s = time.strftime('%Y%m%d-%H%M%S', time.localtime(t + k))
    for n in [''] + ['-%d' % i for i in range(1, 11)]:
        open(os.path.join(sys.argv[1], '%s-my proj.v1%s.tar.gz' % (s, n)), 'w').close()
EOF
  cmv --json --apply "$OLD" "$NEW" > "$WORK/out.json" 2> "$LOG"; expect_rc $? 0 || return 1
  "$PY" - "$WORK/out.json" <<'EOF' || return 1
import json, os, re, sys
b = json.load(open(sys.argv[1]))['backup']
assert re.fullmatch(r'\d{8}-\d{6}-my proj\.v1-11\.tar\.gz', os.path.basename(b)), b
assert os.path.getsize(b) > 0, b
EOF
  no_rollback_dirs || return 1
}

t_herdr_verify() {
  # if session.json still names the old folder after the rewrite, verify fails and rolls back
  fresh || return 1
  snap "$WORK/a"
  local pf=$WORK/paused.$RANDOM
  CLAUDE_MV_PAUSE_AT=after_herdr CLAUDE_MV_PAUSE_FILE=$pf "$CMV" --apply "$OLD" "$NEW" > "$LOG" 2>&1 &
  local pid=$!
  wait_file "$pf" || { echo "never reached after_herdr"; kill $pid 2>/dev/null; return 1; }
  "$PY" - "$HERDR_HOME/session.json" "$OLD" <<'EOF'
import json, sys
d = json.load(open(sys.argv[1])); d['workspaces'][0]['panes'].append({'cwd': sys.argv[2] + '/late'})
json.dump(d, open(sys.argv[1], 'w'), indent=2)
EOF
  rm -f "$pf"
  wait $pid; expect_rc $? 4 || return 1
  has "$LOG" "session.json: 1 value(s) still reference the old path" || return 1
  snap "$WORK/b"; same_tree "$WORK/a" "$WORK/b" || return 1
  no_rollback_dirs || return 1
}

t_herdr_rewritten_and_verified() {
  fresh || return 1
  cmv --json --apply "$OLD" "$NEW" > "$WORK/out.json" 2> "$LOG"; expect_rc $? 0 || return 1
  "$PY" - "$WORK/out.json" "$HERDR_HOME/session.json" "$OLD" <<'EOF' || return 1
import json, sys
d = json.load(open(sys.argv[1]))
assert [r for r in d['rewritten_files'] if r['kind'] == 'herdr'], 'herdr not rewritten'
assert len(d['herdr']['entries']) == 2, d['herdr']
assert sys.argv[3] + '"' not in open(sys.argv[2]).read()
EOF
}
# ------------------------------------------------------------------ runner
ALL=$(declare -F | awk '{print $3}' | grep '^t_')
for t in $ALL; do
  if (($#)); then
    m=0; for f in "$@"; do [[ $t == *"$f"* ]] && m=1; done; ((m)) || continue
  fi
  out=$( ( "$t" ) 2>&1 ); rc=$?
  if ((rc == 0)); then PASS=$((PASS + 1)); printf 'ok    %s\n' "${t#t_}"
  elif ((rc == 77)); then SKIP=$((SKIP + 1)); printf 'skip  %s  (%s)\n' "${t#t_}" "$(echo "$out" | grep '^SKIP' | head -1)"
  else
    FAIL=$((FAIL + 1)); FAILED_NAMES="$FAILED_NAMES ${t#t_}"
    printf 'FAIL  %s\n' "${t#t_}"; echo "$out" | sed 's/^/      /' | tail -25
  fi
done
printf '\n%d passed, %d failed, %d skipped  (%s; bash %s, %s)\n' "$PASS" "$FAIL" "$SKIP" \
  "$(uname -s)" "$("$BASH_BIN" -c 'echo $BASH_VERSION')" "$("$PY" --version 2>&1)"
((FAIL == 0)) || { echo "failed:$FAILED_NAMES"; exit 1; }
