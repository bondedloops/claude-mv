# Build environment for claude-mv. POSIX sh; source it, do not run it:
#   ROOT=<repo root>; . "$ROOT/scripts/build-env.sh"
#
# Sets CARGO_ENCODED_RUSTFLAGS so that rustc writes no build-machine paths into the
# binaries (docs/architecture.md, ADR-003). Flags already in CARGO_ENCODED_RUSTFLAGS or
# RUSTFLAGS are kept. Also defines no_local_paths <file>: exit 0 if the file contains
# none of those paths, else prints the paths it found and exits 1.

: "${ROOT:?build-env.sh: set ROOT to the repository root first}"
CLAUDE_MV_CARGO_HOME=${CARGO_HOME:-${HOME:+$HOME/.cargo}}

_cmv_us=$(printf '\037')
if [ -z "${CLAUDE_MV_BUILD_ENV:-}" ]; then
  if [ -n "${CARGO_ENCODED_RUSTFLAGS:-}" ]; then
    _cmv_flags=$CARGO_ENCODED_RUSTFLAGS
  else
    _cmv_flags=$(printf '%s' "${RUSTFLAGS:-}" | awk -v us="$_cmv_us" '{ $1 = $1; gsub(/ /, us); printf "%s", $0 }')
  fi
  # rustc applies the last matching prefix, so the widest folder ($HOME) comes first
  for _cmv_map in ${HOME:+"$HOME=/home"} ${CLAUDE_MV_CARGO_HOME:+"$CLAUDE_MV_CARGO_HOME=/cargo"} "$ROOT=/build/claude-mv"; do
    _cmv_flags=${_cmv_flags:+$_cmv_flags$_cmv_us}--remap-path-prefix=$_cmv_map
  done
  CARGO_ENCODED_RUSTFLAGS=$_cmv_flags
  export CARGO_ENCODED_RUSTFLAGS
  CLAUDE_MV_BUILD_ENV=1
  export CLAUDE_MV_BUILD_ENV
  unset _cmv_flags _cmv_map
fi

no_local_paths() {
  _cmv_found=
  for _cmv_p in "$ROOT" "${CLAUDE_MV_CARGO_HOME:-}" "${HOME:-}"; do
    case $_cmv_p in "" | /) continue ;; esac
    if LC_ALL=C grep -a -q -F -e "$_cmv_p/" "$1"; then
      _cmv_found="$_cmv_found $_cmv_p"
    fi
  done
  if [ -n "$_cmv_found" ]; then
    printf '%s contains build-machine paths:%s\n' "$1" "$_cmv_found" >&2
    return 1
  fi
  return 0
}
