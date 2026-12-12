#!/bin/sh
# Build and verify the release assets for claude-mv; optionally publish them.
#
#   scripts/release.sh [v<VERSION>] [--publish]    (or: make release [BUMP=minor|major] [PUBLISH=1])
#
# Without a tag argument the next version is chosen for you: the VERSION file's own
# version if v<VERSION> has not been released yet (no local tag, no tag on origin, no
# GitHub release), else VERSION bumped by $BUMP (patch (default), minor or major). You
# are asked "Release vX.Y.Z? [y/N]" on the terminal. On yes, a bump updates VERSION,
# Cargo.toml and Cargo.lock and is committed as "Release vX.Y.Z". A tag argument must
# equal v<VERSION>; nothing is bumped then (the prompt still applies).
#
# Must run on macOS Apple Silicon with a clean git tree. Builds (without test hooks):
#   aarch64-apple-darwin          cargo build
#   x86_64-unknown-linux-musl     cargo zigbuild
#   aarch64-unknown-linux-musl    cargo zigbuild
# into target/release-assets/<tag>/ as the release assets
#   claude-mv-macos-arm64  claude-mv-linux-x86_64  claude-mv-linux-arm64
# with the path remapping of scripts/build-env.sh, refuses assets that contain build-machine
# paths, writes SHA256SUMS, runs `make check-arch`, then prints the shell-quoted commands to
# publish by hand (push the branch, then `gh release create ...`). Only --publish runs
# the gh command (it refuses unless the branch is already pushed).
set -eu

REPO=bondedloops/claude-mv
TRIPLES="aarch64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl"
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
. "$ROOT/scripts/build-env.sh"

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

TAG=
PUBLISH=0
BUMP=${BUMP:-patch}
for a in "$@"; do
  case $a in
    --publish) PUBLISH=1 ;;
    v*) [ -z "$TAG" ] || die "usage: scripts/release.sh [v<VERSION>] [--publish]"; TAG=$a ;;
    *) die "usage: scripts/release.sh [v<VERSION>] [--publish]" ;;
  esac
done
case $BUMP in patch|minor|major) ;; *) die "BUMP must be patch, minor or major (got '$BUMP')" ;; esac

# ---------------------------------------------------------------- preconditions
[ "$(uname -s)/$(uname -m)" = Darwin/arm64 ] || die "must run on macOS Apple Silicon (this is $(uname -s)/$(uname -m))"
for c in cargo cargo-zigbuild zig git shasum file make awk; do
  command -v "$c" >/dev/null 2>&1 || die "'$c' not found"
done
VERSION=$(tr -d ' \n' < VERSION)
case $VERSION in
  [0-9]*.[0-9]*.[0-9]*) ;;
  *) die "VERSION file has '$VERSION', expected MAJOR.MINOR.PATCH" ;;
esac
cargo_version() { sed -n '/^\[package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -n 1; }
[ "$(cargo_version)" = "$VERSION" ] || die "Cargo.toml version ($(cargo_version)) does not match VERSION ($VERSION)"
[ -z "$(git status --porcelain)" ] || die "working tree is not clean; commit or stash first"
if [ -n "$TAG" ] && [ "$TAG" != "v$VERSION" ]; then
  die "tag '$TAG' does not match VERSION file ($VERSION); expected v$VERSION (or omit TAG to pick the next version)"
fi

tag_taken() { # 0 if $1 exists locally or on origin; dies if origin cannot be queried
  git rev-parse -q --verify "refs/tags/$1" >/dev/null && return 0
  r=$(git ls-remote --tags origin "refs/tags/$1") || die "cannot query tags on origin"
  [ -n "$r" ]
}
release_exists() { # 0 if a GitHub release for $1 exists; warns and returns 1 if gh cannot tell
  command -v gh >/dev/null 2>&1 || { echo "release: warning: gh not found; relying on tag checks only" >&2; return 1; }
  if out=$(gh release view "$1" --repo "$REPO" 2>&1); then return 0; fi
  case $out in
    *"release not found"*) return 1 ;;
    *) echo "release: warning: gh could not check for release $1 ($out); relying on tag checks only" >&2; return 1 ;;
  esac
}

BUMPED=0
if tag_taken "v$VERSION" || release_exists "v$VERSION"; then
  [ -z "$TAG" ] || die "$TAG is already released (tag or release exists); nothing to do"
  maj=${VERSION%%.*}; rest=${VERSION#*.}; min=${rest%%.*}; pat=${rest#*.}
  case $BUMP in
    patch) pat=$((pat + 1)) ;;
    minor) min=$((min + 1)); pat=0 ;;
    major) maj=$((maj + 1)); min=0; pat=0 ;;
  esac
  NEXT=$maj.$min.$pat
  BUMPED=1
else
  NEXT=$VERSION                      # v<VERSION> was never released: release it as is
fi
TAG=v$NEXT
if [ $BUMPED -eq 1 ] && { tag_taken "$TAG" || release_exists "$TAG"; }; then
  die "$TAG already exists (tag or release); pick another BUMP"
fi

( : </dev/tty ) 2>/dev/null || die "no terminal to ask for confirmation; run this from an interactive shell"
printf 'Release %s? [y/N] ' "$TAG"
ans=
read -r ans </dev/tty || ans=
case $ans in
  y|Y|yes|YES) ;;
  *) echo "Cancelled. Nothing was changed."; exit 1 ;;
esac

if [ $BUMPED -eq 1 ]; then
  step "bump $VERSION -> $NEXT"
  printf '%s\n' "$NEXT" > VERSION
  awk -v v="$NEXT" '
    /^\[/ { inpkg = ($0 == "[package]") }
    inpkg && !done && /^version *=/ { print "version = \"" v "\""; done = 1; next }
    { print }' Cargo.toml > Cargo.toml.new && mv Cargo.toml.new Cargo.toml
  cargo update -p claude-mv --offline
  git add VERSION Cargo.toml Cargo.lock
  git commit -q -m "Release $TAG"
  VERSION=$NEXT
fi
[ -z "$(git status --porcelain)" ] || die "working tree is not clean after the version bump"
SHA=$(git rev-parse HEAD)
BRANCH=$(git rev-parse --abbrev-ref HEAD)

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
  no_local_paths "$f" || die "$a contains build-machine paths; build it with scripts/build-env.sh loaded"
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

if [ "$BRANCH" = HEAD ]; then TARGET=$SHA; else TARGET=$BRANCH; fi
set -- gh release create "$TAG" --repo "$REPO" --target "$TARGET" --title "claude-mv $TAG" --generate-notes \
  "$OUT/claude-mv-macos-arm64" "$OUT/claude-mv-linux-x86_64" "$OUT/claude-mv-linux-arm64" "$OUT/SHA256SUMS"

if [ $PUBLISH -eq 1 ]; then
  command -v gh >/dev/null 2>&1 || die "'gh' not found"
  [ "$TARGET" != "$SHA" ] || die "detached HEAD: check out a branch and push it first"
  remote=$(git ls-remote origin "refs/heads/$BRANCH" | cut -f1)
  [ "$remote" = "$SHA" ] || die "origin/$BRANCH is not at $SHA; run: git push origin $BRANCH"
  step "publishing"
  "$@"
  exit 0
fi

step "to publish by hand"
cat <<EOF
Not published. Release $TAG is commit $SHA on branch $BRANCH.
1. Push the branch first (gh creates tag $TAG from it on GitHub):

  git push origin $(quote_cmd "$BRANCH")

2. Then verify the assets and publish:

  (cd $(quote_cmd "$OUT") && shasum -a 256 -c SHA256SUMS)
  $(quote_cmd "$@")
EOF
