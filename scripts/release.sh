#!/bin/sh
# Build and verify the release assets for claude-mv; optionally publish them.
#
#   scripts/release.sh v<VERSION> [--publish]      (or: make release TAG=v<VERSION> [PUBLISH=1])
#
# Must run on macOS Apple Silicon with a clean git tree. Builds (without test hooks):
#   aarch64-apple-darwin          cargo build
#   x86_64-unknown-linux-musl     cargo zigbuild
#   aarch64-unknown-linux-musl    cargo zigbuild
# into target/release-assets/<tag>/ as the release assets
#   claude-mv-macos-arm64  claude-mv-linux-x86_64  claude-mv-linux-arm64
# writes SHA256SUMS, runs `make check-arch`, then prints the shell-quoted commands to
# publish by hand (`gh release create ...`). Only --publish runs them.
set -eu

REPO=bondedloops/claude-mv
TRIPLES="aarch64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl"
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

die() { printf 'release: %s\n' "$*" >&2; exit 1; }
step() { printf '\n== %s\n' "$*"; }
# release asset name for a cargo target triple
asset() {
  case $1 in
    aarch64-apple-darwin)       echo claude-mv-macos-arm64 ;;
    x86_64-unknown-linux-musl)  echo claude-mv-linux-x86_64 ;;
    aarch64-unknown-linux-musl) echo claude-mv-linux-arm64 ;;
    *) die "no asset name for $1" ;;
  esac
}
# print the arguments as one shell-quoted command line (safe to copy-paste)
quote_cmd() {
  line=""
  for a in "$@"; do
    case $a in
      *[!A-Za-z0-9_./:=@%+,-]*|"") a="'$(printf '%s' "$a" | sed "s/'/'\\\\''/g")'" ;;
    esac
    line="$line${line:+ }$a"
  done
  printf '%s\n' "$line"
}

TAG=${1:-}
PUBLISH=0
[ $# -ge 1 ] || die "usage: scripts/release.sh v<VERSION> [--publish]"
[ $# -le 2 ] || die "usage: scripts/release.sh v<VERSION> [--publish]"
if [ $# -eq 2 ]; then
  [ "$2" = --publish ] || die "unknown option '$2'"
  PUBLISH=1
fi

# ---------------------------------------------------------------- preconditions
[ "$(uname -s)/$(uname -m)" = Darwin/arm64 ] || die "must run on macOS Apple Silicon (this is $(uname -s)/$(uname -m))"
for c in cargo cargo-zigbuild zig git shasum file make; do
  command -v "$c" >/dev/null 2>&1 || die "'$c' not found"
done
VERSION=$(tr -d ' \n' < VERSION)
[ "$TAG" = "v$VERSION" ] || die "tag '$TAG' does not match VERSION file ($VERSION); expected v$VERSION"
CARGO_VERSION=$(sed -n '/^\[package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -n 1)
[ "$CARGO_VERSION" = "$VERSION" ] || die "Cargo.toml version ($CARGO_VERSION) does not match VERSION ($VERSION)"
[ -z "$(git status --porcelain)" ] || die "working tree is not clean; commit or stash first"
SHA=$(git rev-parse HEAD)
if git rev-parse -q --verify "refs/tags/$TAG" >/dev/null; then
  [ "$(git rev-parse "$TAG^{commit}")" = "$SHA" ] || die "local tag $TAG exists but does not point at HEAD"
fi

# ---------------------------------------------------------------- build
OUT=$ROOT/target/release-assets/$TAG
rm -rf "$OUT"
mkdir -p "$OUT"
for t in $TRIPLES; do
  step "build $t"
  case $t in
    aarch64-apple-darwin) cargo build --release --locked --target "$t" ;;
    *)                    cargo zigbuild --release --locked --target "$t" ;;
  esac
  cp "target/$t/release/claude-mv" "$OUT/$(asset "$t")"
done

step "verify assets"
for t in $TRIPLES; do
  a=$(asset "$t")
  f=$OUT/$a
  printf '%s (%s): %s\n' "$a" "$t" "$(file -b "$f")"
  if LC_ALL=C grep -a -q 'CLAUDE_MV_FAIL_AT\|CLAUDE_MV_PAUSE_AT\|CLAUDE_MV_FAIL_ROLLBACK' "$f"; then
    die "$a contains test-hook strings; release builds must not enable feature test-hooks"
  fi
done
v=$("$OUT/$(asset aarch64-apple-darwin)" --version)
case $v in *"$VERSION"*) printf 'darwin binary --version: %s\n' "$v" ;;
  *) die "darwin binary reports '$v', expected version $VERSION" ;; esac

(cd "$OUT" && shasum -a 256 claude-mv-* > SHA256SUMS)
step "SHA256SUMS"
cat "$OUT/SHA256SUMS"

step "make check-arch"
make check-arch

# ---------------------------------------------------------------- publish
(cd "$OUT" && shasum -a 256 -c SHA256SUMS >/dev/null) || die "SHA256SUMS does not verify"

set -- gh release create "$TAG" --repo "$REPO" --target "$SHA" --title "claude-mv $TAG" --generate-notes \
  "$OUT/claude-mv-macos-arm64" "$OUT/claude-mv-linux-x86_64" "$OUT/claude-mv-linux-arm64" "$OUT/SHA256SUMS"

if [ $PUBLISH -eq 1 ]; then
  command -v gh >/dev/null 2>&1 || die "'gh' not found"
  step "publishing"
  "$@"
  exit 0
fi

step "to publish by hand"
cat <<EOF
Not published. Commit $SHA must be on GitHub first (gh creates tag $TAG on it).
Then run:

  (cd $(quote_cmd "$OUT") && shasum -a 256 -c SHA256SUMS)
  $(quote_cmd "$@")
EOF
