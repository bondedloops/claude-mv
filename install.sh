#!/bin/sh
# claude-mv installer.
#
#   curl -fsSL https://raw.githubusercontent.com/bondedloops/claude-mv/main/install.sh | sh
#
# Env:
#   CLAUDE_MV_VERSION      release tag to install (e.g. v0.2.0); default: latest release
#   CLAUDE_MV_INSTALL_DIR  where to put the binary; default: $HOME/.local/bin
#   CLAUDE_MV_DOWNLOAD_URL base URL of the releases (a mirror); default: https://github.com/bondedloops/claude-mv/releases
#
# Downloads the release asset for this OS/arch and SHA256SUMS from GitHub Releases,
# verifies the checksum, and installs. Never uses sudo.
set -eu

# Everything is inside main(), called on the last line, so a truncated download
# (curl | sh cut off mid-stream) defines a partial function and runs nothing.
main() {
  REPO=bondedloops/claude-mv
  BASE_URL=${CLAUDE_MV_DOWNLOAD_URL:-https://github.com/$REPO/releases}
  VERSION=${CLAUDE_MV_VERSION:-}
  INSTALL_DIR=${CLAUDE_MV_INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}

  err() { printf 'claude-mv install: %s\n' "$*" >&2; exit 1; }
  info() { printf '%s\n' "$*"; }

  # ---------------------------------------------------------------- platform
  os=$(uname -s)
  arch=$(uname -m)
  case $os in
    Darwin)
      # a shell running under Rosetta reports x86_64 on Apple Silicon
      if [ "$arch" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then
        arch=arm64
      fi
      case $arch in
        arm64|aarch64) triple=aarch64-apple-darwin ;;
        *) err "Intel Macs are not supported; claude-mv ships for Apple Silicon (arm64) only." ;;
      esac ;;
    Linux)
      case $arch in
        x86_64|amd64)  triple=x86_64-unknown-linux-musl ;;
        aarch64|arm64) triple=aarch64-unknown-linux-musl ;;
        *) err "unsupported Linux architecture '$arch'; supported: x86_64, aarch64." ;;
      esac ;;
    MINGW*|MSYS*|CYGWIN*|Windows_NT)
      err "Windows is not supported natively. Install inside WSL (Windows Subsystem for Linux) instead." ;;
    *)
      err "unsupported OS '$os'; supported: macOS (Apple Silicon), Linux (x86_64, aarch64), Windows via WSL." ;;
  esac
  asset=claude-mv-$triple

  # ---------------------------------------------------------------- tools
  if command -v curl >/dev/null 2>&1; then
    fetch() { curl -fsSL --retry 3 -o "$2" "$1"; }
  elif command -v wget >/dev/null 2>&1; then
    fetch() { wget -q -O "$2" "$1"; }
  else
    err "need curl or wget"
  fi
  if command -v sha256sum >/dev/null 2>&1; then
    sha256() { sha256sum "$1" | cut -d' ' -f1; }
  elif command -v shasum >/dev/null 2>&1; then
    sha256() { shasum -a 256 "$1" | cut -d' ' -f1; }
  else
    err "need sha256sum or shasum to verify the download"
  fi

  if [ -n "$VERSION" ]; then
    url=$BASE_URL/download/$VERSION
  else
    url=$BASE_URL/latest/download
  fi

  tmp=$(mktemp -d "${TMPDIR:-/tmp}/claude-mv-install.XXXXXX")
  trap 'rm -rf "$tmp"' EXIT
  trap 'exit 130' INT TERM   # exit (running the EXIT trap) instead of carrying on

  info "downloading $asset (${VERSION:-latest release})"
  fetch "$url/$asset" "$tmp/$asset" || err "download failed: $url/$asset"
  fetch "$url/SHA256SUMS" "$tmp/SHA256SUMS" || err "download failed: $url/SHA256SUMS"

  want=$(awk -v f="$asset" '$2 == f || $2 == "*" f { print $1 }' "$tmp/SHA256SUMS")
  [ -n "$want" ] || err "SHA256SUMS has no entry for $asset"
  got=$(sha256 "$tmp/$asset")
  [ "$got" = "$want" ] || err "checksum mismatch for $asset (expected $want, got $got); not installing"
  info "checksum ok ($got)"

  mkdir -p "$INSTALL_DIR" || err "cannot create $INSTALL_DIR"
  chmod +x "$tmp/$asset"
  # copy next to the target, then rename: atomic, and safe if an old claude-mv is running
  cp "$tmp/$asset" "$INSTALL_DIR/.claude-mv.new.$$" || err "cannot write to $INSTALL_DIR"
  mv -f "$INSTALL_DIR/.claude-mv.new.$$" "$INSTALL_DIR/claude-mv" || err "cannot install into $INSTALL_DIR"
  dest=$INSTALL_DIR/claude-mv

  ver=$("$dest" --version 2>&1) || err "installed $dest but it does not run: $ver"
  info "installed $dest ($ver)"

  case ":${PATH:-}:" in
    *":$INSTALL_DIR:"*) ;;
    *)
      info ""
      info "WARNING: $INSTALL_DIR is not on your PATH. Add it, e.g. in your shell profile:"
      info "  export PATH=\"$INSTALL_DIR:\$PATH\""
      ;;
  esac
}

main "$@"
