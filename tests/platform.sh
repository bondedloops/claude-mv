#!/bin/sh
# Cross-platform test driver for claude-mv. POSIX sh; the Makefile targets are thin wrappers.
#
#   tests/platform.sh detect                      host, native target, container runtime, tools
#   tests/platform.sh probe <target>              can <target> run here, and how (exit 0 ok, 3 skip)
#   tests/platform.sh run <target> [filter...]    build + run tests/run.sh for <target>
#   tests/platform.sh check-arch                  architecture guard (pure Rust, identical linux trees)
#   tests/platform.sh all                         check-arch + every target, summary table
#
# Targets: macos-silicon, linux-arm, linux-intel; aliases: native (the host's own target),
# linux (Linux for the host's arch: native on Linux, container on macOS).
#
# Exit codes: 0 pass, 3 skipped (cannot run here; loud warning on stderr), anything else = failure.
# Env: CONTAINER=container|docker forces a container runtime.

ROOT=$(cd "$(dirname "$0")/.." && pwd) || exit 1
. "$ROOT/scripts/build-env.sh"
TARGETS="macos-silicon linux-arm linux-intel"
LINUX_TRIPLES="x86_64-unknown-linux-musl aarch64-unknown-linux-musl"
ALL_TRIPLES="aarch64-apple-darwin $LINUX_TRIPLES"
PROBE_IMAGE=debian:bookworm-slim
SKIP=3

say()  { printf '%s\n' "$*" >&2; }
die()  { say "platform.sh: $*"; exit 1; }
skip() {
  say ""
  say "!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!"
  say "!!! SKIPPED $1: $2"
  say "!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!"
  say ""
  exit $SKIP
}
have() { command -v "$1" >/dev/null 2>&1; }

# ------------------------------------------------------------------ host
HOST_OS=$(uname -s)
HOST_ARCH=$(uname -m)
case $HOST_ARCH in arm64) HOST_ARCH=aarch64 ;; amd64) HOST_ARCH=x86_64 ;; esac

native_target() {
  case "$HOST_OS/$HOST_ARCH" in
    Darwin/aarch64) echo macos-silicon ;;
    Linux/aarch64)  echo linux-arm ;;
    Linux/x86_64)   echo linux-intel ;;
    *)              echo "" ;;
  esac
}

# resolve aliases to a real target name
resolve() {
  case $1 in
    native) T=$(native_target)
            [ -n "$T" ] || die "unsupported host $HOST_OS/$HOST_ARCH (no native target)"
            echo "$T" ;;
    linux)  case $HOST_ARCH in aarch64) echo linux-arm ;; x86_64) echo linux-intel ;;
              *) die "no Linux target for host arch $HOST_ARCH" ;; esac ;;
    macos-silicon|linux-arm|linux-intel) echo "$1" ;;
    *) die "unknown target '$1' (one of: $TARGETS native linux)" ;;
  esac
}

# per-target facts: T_ARCH (uname -m inside), T_CARCH (container arch), T_TRIPLE
target_facts() {
  case $1 in
    macos-silicon) T_ARCH=aarch64; T_CARCH=arm64; T_TRIPLE=aarch64-apple-darwin ;;
    linux-arm)     T_ARCH=aarch64; T_CARCH=arm64; T_TRIPLE=aarch64-unknown-linux-musl ;;
    linux-intel)   T_ARCH=x86_64;  T_CARCH=amd64; T_TRIPLE=x86_64-unknown-linux-musl ;;
  esac
}

# ------------------------------------------------------------------ container runtime
# sets RUNTIME (container|docker) or returns 1 with RT_WHY
pick_runtime() {
  RUNTIME=""; RT_WHY=""
  if [ -n "${CONTAINER:-}" ]; then
    case $CONTAINER in container|docker) ;; *) die "CONTAINER must be 'container' or 'docker'" ;; esac
    if runtime_ok "$CONTAINER"; then RUNTIME=$CONTAINER; return 0; fi
    RT_WHY="CONTAINER=$CONTAINER forced, but it is not usable ($RT_WHY)"; return 1
  fi
  if [ "$HOST_OS" = Darwin ]; then
    if runtime_ok container; then RUNTIME=container; return 0; fi
    w1=$RT_WHY
    if runtime_ok docker; then RUNTIME=docker; return 0; fi
    RT_WHY="no container runtime: Apple container: $w1; docker: $RT_WHY"; return 1
  fi
  if runtime_ok docker; then RUNTIME=docker; return 0; fi
  RT_WHY="no container runtime: docker: $RT_WHY"; return 1
}
runtime_ok() {
  case $1 in
    container)
      have container || { RT_WHY="'container' not installed"; return 1; }
      container system status 2>/dev/null | grep -q 'running' \
        || { RT_WHY="'container system status' is not running (try: container system start)"; return 1; } ;;
    docker)
      have docker || { RT_WHY="'docker' not installed"; return 1; }
      docker info >/dev/null 2>&1 || { RT_WHY="'docker info' failed (daemon not running?)"; return 1; } ;;
  esac
}
arch_flag() {  # runtime carch -> flags for run/build
  case $1 in
    container) echo "--arch $2" ;;
    docker)    echo "--platform linux/$2" ;;
  esac
}
runtime_name() { case $1 in container) echo "apple container" ;; *) echo "$1" ;; esac; }

# ------------------------------------------------------------------ probe
# sets MODE (native|container), HOW, EMU; skips (exit 3) when impossible
classify() {
  target_facts "$1"
  EMU=""
  [ "$T_ARCH" = "$HOST_ARCH" ] || EMU=" [emulated]"
  if [ "$1" = "$(native_target)" ]; then
    MODE=native; HOW="native"; EMU=""; return 0
  fi
  case $1 in
    macos-silicon) skip "$1" "macOS can only be tested on a macOS Apple Silicon host (this is $HOST_OS/$HOST_ARCH)" ;;
  esac
  pick_runtime || skip "$1" "$RT_WHY"
  # shellcheck disable=SC2046
  got=$($RUNTIME run --rm $(arch_flag "$RUNTIME" "$T_CARCH") "$PROBE_IMAGE" uname -m 2>/dev/null | tr -d '\r' | tail -n 1)
  if [ "$got" != "$T_ARCH" ]; then
    skip "$1" "$(runtime_name "$RUNTIME") cannot run linux/$T_CARCH containers (probe '$PROBE_IMAGE uname -m' gave '${got:-nothing}', want '$T_ARCH')"
  fi
  MODE=container; HOW="container ($(runtime_name "$RUNTIME"))$EMU"
}

cmd_probe() {
  t=$(resolve "$1") || exit 1
  classify "$t"
  echo "$t: OK, $HOW"
}

# ------------------------------------------------------------------ build
# build_bin <triple> [cargo args...] ; echo path of the binary
build_bin() {
  triple=$1; shift
  have cargo || { say "cargo not found"; return 1; }
  if [ "$HOST_OS" = Darwin ] && [ "$triple" = aarch64-apple-darwin ]; then
    (cd "$ROOT" && cargo build --release "$@" >&2) || return 1
    bin=$ROOT/target/release/claude-mv
  else
    # plain cargo build only for the host's own arch on Linux; zigbuild for everything else
    builder="cargo build"; foreign=1
    case $triple in "$HOST_ARCH"-*) [ "$HOST_OS" = Linux ] && foreign=0 ;; esac
    if [ $foreign -eq 1 ]; then
      have cargo-zigbuild || { say "cargo-zigbuild is required to build $triple on $HOST_OS/$HOST_ARCH (cargo install cargo-zigbuild; needs zig)"; return 1; }
      builder="cargo zigbuild"
    fi
    target_installed "$triple" || return 1
    # shellcheck disable=SC2086
    (cd "$ROOT" && $builder --release --target "$triple" "$@" >&2) || return 1
    bin=$ROOT/target/$triple/release/claude-mv
  fi
  [ -x "$bin" ] || { say "build produced no binary at $bin"; return 1; }
  echo "$bin"
}
target_installed() {
  have rustup || return 0
  rustup target list --installed 2>/dev/null | grep -qx "$1" && return 0
  say "Rust target $1 is not installed. Run: rustup target add $1"
  return 1
}

# ------------------------------------------------------------------ run
linux_deps_ok() {
  missing=""
  for c in python3 git script ps tar; do have "$c" || missing="$missing $c"; done
  [ -z "$missing" ] && return 0
  say "missing test dependencies:$missing"
  say "install them with:"
  say "  sudo apt install python3 git procps util-linux tar gcc libc6-dev"
  return 1
}

# run_target <target> [filters...]  (after classify)
run_target() {
  t=$1; shift
  if [ "$MODE" = native ]; then
    [ "$HOST_OS" = Linux ] && { linux_deps_ok || return 1; }
    if [ "$HOST_OS" = Darwin ]; then
      bin=$(build_bin aarch64-apple-darwin --features test-hooks) || { say "build failed"; return 1; }
    else
      bin=$(build_bin "$T_TRIPLE" --features test-hooks) || { say "build failed"; return 1; }
    fi
    say "== $t ($HOW): CLAUDE_MV_BIN=$bin bash tests/run.sh $*"
    CLAUDE_MV_BIN=$bin bash "$ROOT/tests/run.sh" "$@"
    return $?
  fi

  bin=$(build_bin "$T_TRIPLE" --features test-hooks) || { say "build failed"; return 1; }
  image=claude-mv-test:$T_CARCH
  say "== $t: building image $image with $(runtime_name "$RUNTIME")"
  # shellcheck disable=SC2046
  $RUNTIME build $(arch_flag "$RUNTIME" "$T_CARCH") -t "$image" \
    -f "$ROOT/tests/docker/Dockerfile" "$ROOT/tests/docker" >&2 || { say "image build failed"; return 1; }

  stage=$(mktemp -d "${TMPDIR:-/tmp}/claude-mv-stage.XXXXXX") || return 1
  stage=$(cd "$stage" && pwd -P)
  # tests/run.sh also reads ../VERSION and ../README.md, so stage them next to tests/
  cp "$bin" "$stage/claude-mv" && cp -R "$ROOT/tests" "$stage/tests" \
    && cp "$ROOT/VERSION" "$ROOT/README.md" "$stage/" || { rm -rf "$stage"; return 1; }
  chmod -R a+rX "$stage"
  say "== $t ($HOW): running tests/run.sh $* in $image as non-root user"
  # shellcheck disable=SC2046
  $RUNTIME run --rm --init $(arch_flag "$RUNTIME" "$T_CARCH") -v "$stage:/mnt/src" "$image" "$@"
  rc=$?
  rm -rf "$stage"
  return $rc
}

cmd_run() {
  [ $# -ge 1 ] || die "usage: platform.sh run <target> [test-filter...]"
  t=$(resolve "$1") || exit 1; shift
  classify "$t"
  run_target "$t" "$@"
  rc=$?
  if [ $rc -eq 0 ]; then say "== $t: PASS ($HOW)"
  else say "== $t: FAIL ($HOW, exit $rc)"; [ $rc -eq $SKIP ] && rc=1; fi
  exit $rc
}

# ------------------------------------------------------------------ check-arch
cmd_check_arch() {
  fails=0
  bad() { say "check-arch: FAIL: $*"; fails=$((fails + 1)); }
  ok()  { say "check-arch: ok: $*"; }
  [ -f "$ROOT/Cargo.toml" ] || die "check-arch: no Cargo.toml in $ROOT"
  have cargo || die "check-arch: cargo not found"

  for tr in $LINUX_TRIPLES; do
    if bin=$(build_bin "$tr"); then ok "built $tr"; else bad "build for $tr"; fi
  done
  for tr in $LINUX_TRIPLES; do
    for feat in "" "--features test-hooks"; do
      # shellcheck disable=SC2086
      if (cd "$ROOT" && cargo clippy --release --target "$tr" $feat -- -D warnings >&2); then
        ok "clippy $tr $feat"; else bad "clippy $tr $feat"; fi
    done
  done

  tmp=$(mktemp -d "${TMPDIR:-/tmp}/claude-mv-arch.XXXXXX") || exit 1
  set -- $LINUX_TRIPLES
  (cd "$ROOT" && cargo tree -e normal --target "$1") > "$tmp/a" 2>&1 || bad "cargo tree --target $1"
  (cd "$ROOT" && cargo tree -e normal --target "$2") > "$tmp/b" 2>&1 || bad "cargo tree --target $2"
  if diff -u "$tmp/a" "$tmp/b" > "$tmp/diff"; then ok "dependency trees identical for $1 and $2"
  else bad "dependency trees differ between $1 and $2:"; cat "$tmp/diff" >&2; fi

  for tr in $ALL_TRIPLES; do
    out=$(cd "$ROOT" && cargo tree -i cc --target "$tr" 2>&1)
    rc=$?
    if [ $rc -eq 0 ] && [ -n "$out" ]; then bad "C build dependency 'cc' present for $tr:"; say "$out"
    elif [ $rc -ne 0 ] && ! printf '%s' "$out" | grep -q 'did not match any packages'; then
      bad "cargo tree -i cc --target $tr failed unexpectedly:"; say "$out"
    else ok "no 'cc' crate for $tr"; fi
  done

  if have rg; then out=$(rg -n target_arch "$ROOT/src" 2>&1); rc=$?
  else out=$(grep -rn target_arch "$ROOT/src" 2>&1); rc=$?; fi
  case $rc in
    1) ok "no target_arch in src/" ;;
    0) bad "target_arch found in src/:"; say "$out" ;;
    *) bad "searching src/ failed: $out" ;;
  esac

  for tr in $LINUX_TRIPLES; do
    f=$ROOT/target/$tr/release/claude-mv
    case $tr in x86_64-*) want="x86-64" ;; *) want="aarch64" ;; esac
    if [ ! -f "$f" ]; then bad "$f missing"; continue; fi
    desc=$(file -b "$f")
    case $desc in
      *ELF\ 64-bit*"$want"*static*linked*|*ELF\ 64-bit*"$want"*static-pie\ linked*) ok "$tr: $desc" ;;
      *) bad "$tr binary is not a statically linked $want ELF: $desc" ;;
    esac
    if no_local_paths "$f"; then ok "$tr: no build-machine paths"; else bad "$tr binary contains build-machine paths"; fi
  done
  rm -rf "$tmp"

  if [ $fails -ne 0 ]; then say "check-arch: $fails check(s) FAILED"; exit 1; fi
  say "check-arch: all checks passed"
}

# ------------------------------------------------------------------ detect
cmd_detect() {
  echo "host:            $HOST_OS/$HOST_ARCH"
  echo "native target:   $(native_target || true)"
  if pick_runtime; then echo "container:       $(runtime_name "$RUNTIME")"
  else echo "container:       none ($RT_WHY)"; fi
  for c in cargo cargo-zigbuild zig rustup python3 git script; do
    if have "$c"; then printf 'tool %-16s %s\n' "$c:" "$(command -v "$c")"
    else printf 'tool %-16s %s\n' "$c:" "MISSING"; fi
  done
  if have rustup; then echo "rust targets:    $(rustup target list --installed 2>/dev/null | tr '\n' ' ')"; fi
}

# ------------------------------------------------------------------ all
cmd_all() {
  sum=$(mktemp "${TMPDIR:-/tmp}/claude-mv-sum.XXXXXX") || exit 1
  failed=0
  if (cmd_check_arch); then printf '%s|%s|%s\n' check-arch PASS "-" >> "$sum"
  else printf '%s|%s|%s\n' check-arch FAIL "-" >> "$sum"; failed=1; fi
  for t in $TARGETS; do
    # classify in a subshell so a skip (exit 3) does not end this loop
    info=$( (classify "$t" && printf '%s|%s|%s' "$MODE" "$RUNTIME" "$HOW") 2>"$sum.err")
    rc=$?
    if [ $rc -eq $SKIP ]; then
      cat "$sum.err" >&2
      why=$(sed -n 's/^!!! SKIPPED [^:]*: //p' "$sum.err")
      printf '%s|%s|%s\n' "$t" SKIP "$why" >> "$sum"; continue
    elif [ $rc -ne 0 ]; then
      cat "$sum.err" >&2
      printf '%s|%s|%s\n' "$t" FAIL "probe failed" >> "$sum"; failed=1; continue
    fi
    MODE=${info%%|*}; rest=${info#*|}; RUNTIME=${rest%%|*}; HOW=${rest#*|}
    target_facts "$t"
    if (run_target "$t"); then printf '%s|%s|%s\n' "$t" PASS "$HOW" >> "$sum"
    else printf '%s|%s|%s\n' "$t" FAIL "$HOW" >> "$sum"; failed=1; fi
  done
  echo
  echo "================ summary ================"
  printf '%-14s %-5s %s\n' TARGET RESULT HOW
  while IFS='|' read -r a b c; do printf '%-14s %-5s %s\n' "$a" "$b" "$c"; done < "$sum"
  rm -f "$sum" "$sum.err"
  exit $failed
}

# ------------------------------------------------------------------ main
case ${1:-} in
  detect)     cmd_detect ;;
  probe)      [ $# -eq 2 ] || die "usage: platform.sh probe <target>"; cmd_probe "$2" ;;
  run)        shift; cmd_run "$@" ;;
  check-arch) cmd_check_arch ;;
  all)        cmd_all ;;
  *)          sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; exit 1 ;;
esac
