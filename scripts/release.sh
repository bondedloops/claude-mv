#!/bin/sh
# Build and verify the release assets for claude-mv; optionally publish them.
#
#   scripts/release.sh v<VERSION> [--publish]      (or: make release TAG=v<VERSION> [PUBLISH=1])
#
# Must run on macOS Apple Silicon with a clean git tree. Builds (without test hooks):
#   aarch64-apple-darwin          cargo build
#   x86_64-unknown-linux-musl     cargo zigbuild
#   aarch64-unknown-linux-musl    cargo zigbuild
# into target/release-assets/<tag>/claude-mv-<triple>, writes SHA256SUMS, runs
# `make check-arch`, then prints the `gh release create` command. Only --publish runs it.
set -eu

REPO=bondedloops/claude-mv
TRIPLES="aarch64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl"
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

die() { printf 'release: %s\n' "$*" >&2; exit 1; }
step() { printf '\n== %s\n' "$*"; }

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
  cp "target/$t/release/claude-mv" "$OUT/claude-mv-$t"
done

step "verify assets"
for t in $TRIPLES; do
  f=$OUT/claude-mv-$t
  printf '%s: %s\n' "claude-mv-$t" "$(file -b "$f")"
  if LC_ALL=C grep -a -q 'CLAUDE_MV_FAIL_AT\|CLAUDE_MV_PAUSE_AT\|CLAUDE_MV_FAIL_ROLLBACK' "$f"; then
    die "claude-mv-$t contains test-hook strings; release builds must not enable feature test-hooks"
  fi
done
v=$("$OUT/claude-mv-aarch64-apple-darwin" --version)
case $v in *"$VERSION"*) printf 'darwin binary --version: %s\n' "$v" ;;
  *) die "darwin binary reports '$v', expected version $VERSION" ;; esac

(cd "$OUT" && shasum -a 256 claude-mv-* > SHA256SUMS)
step "SHA256SUMS"
cat "$OUT/SHA256SUMS"

step "make check-arch"
make check-arch

# ---------------------------------------------------------------- publish
set -- gh release create "$TAG" --repo "$REPO" --target "$SHA" --title "claude-mv $TAG" --generate-notes \
  "$OUT/claude-mv-aarch64-apple-darwin" "$OUT/claude-mv-x86_64-unknown-linux-musl" \
  "$OUT/claude-mv-aarch64-unknown-linux-musl" "$OUT/SHA256SUMS"
step "release command"
echo "$*"

if [ $PUBLISH -eq 1 ]; then
  command -v gh >/dev/null 2>&1 || die "'gh' not found"
  step "publishing"
  "$@"
else
  printf '\nnot published (pass --publish, or make release TAG=%s PUBLISH=1)\n' "$TAG"
fi
