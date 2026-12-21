#!/bin/sh
set -eu

case $0 in
  */*) script_dir=${0%/*} ;;
  *) script_dir=. ;;
esac
script_dir=$(CDPATH='' cd -- "$script_dir" && pwd -P)

# Load optional local overrides (e.g. VIDEOSIM_MIRRORS, GITHUB_TOKEN, VIDEOSIM_INSTALL_DIR)
if [ -f "$script_dir/videosim.env" ]; then
  # shellcheck disable=SC1091
  . "$script_dir/videosim.env"
fi

REPO="${VIDEOSIM_REPO:-killlowkey/video-sim}"
INSTALL_DIR="${VIDEOSIM_INSTALL_DIR:-$script_dir}"
REQUESTED_VERSION="${VIDEOSIM_VERSION:-latest}"
MIRRORS="${VIDEOSIM_MIRRORS:-https://hk.gh-proxy.org/ https://gh-proxy.org/ https://gh-proxy.com/ https://v6.gh-proxy.org/}"
API_BASE="${VIDEOSIM_API_BASE:-https://api.github.com}"
TOKEN="${GITHUB_TOKEN:-${GH_TOKEN:-}}"
CHECK_ONLY=0
FORCE=0
NO_RESTART=0

usage() {
  cat <<'EOF'
Usage:
  ./update.sh [options]

Options:
  --version <tag>   Install a specific release tag (default: latest)
  --dir <path>      Target install directory (default: directory of update.sh)
  --mirror <url>    Override China mirror prefix (e.g. https://hk.gh-proxy.org/)
  --check           Check for updates without downloading or installing
  --force           Reinstall even if already on the latest version
  --no-restart      Do not restart VideoSim after updating
  -h, --help        Show this help

Environment variables (also supported in videosim.env):
  VIDEOSIM_MIRRORS      Space-separated mirror prefixes (default: gh-proxy mirrors)
  VIDEOSIM_INSTALL_DIR  Target install directory
  VIDEOSIM_REPO         GitHub repository (default: killlowkey/video-sim)
  GITHUB_TOKEN          GitHub token (required while repository is private)
  VIDEOSIM_API_BASE     GitHub API base URL (default: https://api.github.com)
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --version)
      REQUESTED_VERSION="$2"; shift 2 ;;
    --version=*)
      REQUESTED_VERSION="${1#--version=}"; shift ;;
    --dir)
      INSTALL_DIR="$2"; shift 2 ;;
    --dir=*)
      INSTALL_DIR="${1#--dir=}"; shift ;;
    --mirror)
      MIRRORS="$2"; shift 2 ;;
    --mirror=*)
      MIRRORS="${1#--mirror=}"; shift ;;
    --check)
      CHECK_ONLY=1; shift ;;
    --force)
      FORCE=1; shift ;;
    --no-restart)
      NO_RESTART=1; shift ;;
    -h|--help)
      usage; exit 0 ;;
    *)
      printf 'Unknown option: %s\n' "$1" >&2
      usage >&2
      exit 2 ;;
  esac
done

for cmd in curl tar awk sed grep; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    printf 'Missing required command: %s\n' "$cmd" >&2
    exit 127
  fi
done

detect_target() {
  os=$(uname -s)
  arch=$(uname -m)
  case "$os" in
    Linux)
      case "$arch" in
        x86_64|amd64) printf '%s\n' 'x86_64-unknown-linux-musl' ;;
        aarch64|arm64) printf '%s\n' 'aarch64-unknown-linux-musl' ;;
        *) printf 'Unsupported Linux architecture: %s\n' "$arch" >&2; exit 1 ;;
      esac
      ;;
    Darwin)
      case "$arch" in
        x86_64) printf '%s\n' 'x86_64-apple-darwin' ;;
        arm64|aarch64) printf '%s\n' 'aarch64-apple-darwin' ;;
        *) printf 'Unsupported macOS architecture: %s\n' "$arch" >&2; exit 1 ;;
      esac
      ;;
    *)
      printf 'Unsupported OS: %s\n' "$os" >&2
      exit 1
      ;;
  esac
}

normalize_prefix() {
  case "$1" in
    ""|*/) printf '%s' "$1" ;;
    *) printf '%s/' "$1" ;;
  esac
}

verify_sha256() {
  file=$1
  expected=$2
  if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum "$file" | awk '{print $1}')
  elif command -v shasum >/dev/null 2>&1; then
    actual=$(shasum -a 256 "$file" | awk '{print $1}')
  else
    printf '%s\n' 'Warning: neither sha256sum nor shasum found, skipping checksum verification.' >&2
    return 0
  fi
  if [ "$actual" != "$expected" ]; then
    printf 'SHA-256 mismatch!\n  expected: %s\n  actual:   %s\n' "$expected" "$actual" >&2
    exit 1
  fi
}

install_atomic() {
  src=$1
  dst=$2
  mode=$3
  tmp_dst="${dst}.new.$$"
  cp "$src" "$tmp_dst"
  chmod "$mode" "$tmp_dst"
  mv -f "$tmp_dst" "$dst"
}

TARGET="${VIDEOSIM_TARGET:-$(detect_target)}"
mkdir -p "$INSTALL_DIR"
INSTALL_DIR=$(CDPATH='' cd -- "$INSTALL_DIR" && pwd -P)
VERSION_FILE="$INSTALL_DIR/data/.version"
CURRENT_TAG=""
if [ -f "$VERSION_FILE" ]; then
  CURRENT_TAG=$(tr -d ' \r\n' < "$VERSION_FILE" 2>/dev/null || true)
fi

TMP_DIR=$(mktemp -d "${TMPDIR:-/tmp}/videosim-update.XXXXXX")
trap 'rm -rf "$TMP_DIR"' EXIT INT TERM HUP

SUMS_FILE="$TMP_DIR/SHA256SUMS"
ACTIVE_MIRROR=""
ASSET_API_URL=""
SUMS_API_URL=""

fetch_via_mirrors() {
  if [ "$REQUESTED_VERSION" = "latest" ]; then
    sums_origin="https://github.com/${REPO}/releases/latest/download/SHA256SUMS"
  else
    sums_origin="https://github.com/${REPO}/releases/download/${REQUESTED_VERSION}/SHA256SUMS"
  fi

  for raw_mirror in $MIRRORS; do
    mirror=$(normalize_prefix "$raw_mirror")
    printf 'Checking release via %s ...\n' "$mirror"
    if curl -fsSL --connect-timeout 8 --max-time 25 --retry 2 "${mirror}${sums_origin}" -o "$SUMS_FILE" 2>/dev/null; then
      if grep -qE '^[0-9a-fA-F]{64}[[:space:]]+videosim-' "$SUMS_FILE"; then
        ACTIVE_MIRROR="$mirror"
        return 0
      fi
    fi
  done

  printf 'Failed to fetch SHA256SUMS from all mirrors.\n' >&2
  printf 'If %s is a private repository, set GITHUB_TOKEN (or make the repo public).\n' "$REPO" >&2
  exit 1
}

fetch_via_api() {
  if [ "$REQUESTED_VERSION" = "latest" ]; then
    api_url="${API_BASE%/}/repos/${REPO}/releases/latest"
  else
    api_url="${API_BASE%/}/repos/${REPO}/releases/tags/${REQUESTED_VERSION}"
  fi

  printf 'Checking release via GitHub API (%s) ...\n' "$api_url"
  api_json="$TMP_DIR/release.json"
  curl -fsSL --connect-timeout 10 --max-time 30 --retry 2 \
    -H "Authorization: Bearer $TOKEN" \
    -H "Accept: application/vnd.github+json" \
    -H "X-GitHub-Api-Version: 2022-11-28" \
    "$api_url" -o "$api_json"

  assets_list="$TMP_DIR/assets.tsv"
  tr ',' '\n' < "$api_json" | awk '
    /"url"[[:space:]]*:[[:space:]]*"https?:\/\/[^"]*\/releases\/assets\/[0-9]+"/ {
      u = $0
      sub(/.*"url"[[:space:]]*:[[:space:]]*"/, "", u)
      sub(/".*/, "", u)
      last_url = u
      next
    }
    last_url != "" && /"name"[[:space:]]*:[[:space:]]*"/ {
      n = $0
      sub(/.*"name"[[:space:]]*:[[:space:]]*"/, "", n)
      sub(/".*/, "", n)
      print n "\t" last_url
      last_url = ""
    }
  ' > "$assets_list"

  SUMS_API_URL=$(awk -F '\t' '$1 == "SHA256SUMS" { print $2; exit }' "$assets_list")
  ASSET_API_URL=$(awk -F '\t' -v pat="videosim-.*-${TARGET}\\.tar\\.gz$" '$1 ~ pat { print $2; exit }' "$assets_list")

  if [ -z "$SUMS_API_URL" ] || [ -z "$ASSET_API_URL" ]; then
    printf 'Could not find release assets for %s in GitHub API response.\n' "$TARGET" >&2
    exit 1
  fi

  curl -fsSL --connect-timeout 10 --max-time 30 --retry 2 \
    -H "Authorization: Bearer $TOKEN" \
    -H "Accept: application/octet-stream" \
    "$SUMS_API_URL" -o "$SUMS_FILE"
}

if [ -n "$TOKEN" ]; then
  fetch_via_api
else
  fetch_via_mirrors
fi

MATCH_LINE=$(grep -E "^[0-9a-fA-F]{64}[[:space:]]+videosim-.*-${TARGET}\.tar\.gz$" "$SUMS_FILE" | head -n1 || true)
if [ -z "$MATCH_LINE" ]; then
  printf 'No package matching %s found in SHA256SUMS.\n' "$TARGET" >&2
  exit 1
fi

EXPECTED_SHA256=$(printf '%s\n' "$MATCH_LINE" | awk '{print $1}')
ASSET_NAME=$(printf '%s\n' "$MATCH_LINE" | awk '{print $2}')
LATEST_TAG=${ASSET_NAME#videosim-}
LATEST_TAG=${LATEST_TAG%-"${TARGET}".tar.gz}

if [ "$CHECK_ONLY" -eq 1 ]; then
  printf 'Current version: %s\nLatest version:  %s\nTarget package:  %s\n' "${CURRENT_TAG:-none}" "$LATEST_TAG" "$ASSET_NAME"
  exit 0
fi

if [ "$FORCE" -ne 1 ] && [ -n "$CURRENT_TAG" ] && [ "$CURRENT_TAG" = "$LATEST_TAG" ] && [ -x "$INSTALL_DIR/videosim" ]; then
  printf 'VideoSim is already up to date (%s).\n' "$LATEST_TAG"
  exit 0
fi

ARCHIVE_FILE="$TMP_DIR/$ASSET_NAME"

if [ -n "$TOKEN" ]; then
  printf 'Downloading %s (%s) via GitHub API ...\n' "$ASSET_NAME" "$LATEST_TAG"
  curl -fL --connect-timeout 15 --retry 3 \
    -H "Authorization: Bearer $TOKEN" \
    -H "Accept: application/octet-stream" \
    "$ASSET_API_URL" -o "$ARCHIVE_FILE"
else
  asset_origin="https://github.com/${REPO}/releases/download/${LATEST_TAG}/${ASSET_NAME}"
  downloaded=0
  for raw_mirror in "$ACTIVE_MIRROR" $MIRRORS; do
    mirror=$(normalize_prefix "$raw_mirror")
    [ -n "$mirror" ] || continue
    printf 'Downloading %s (%s) via %s ...\n' "$ASSET_NAME" "$LATEST_TAG" "$mirror"
    if curl -fL --connect-timeout 15 --retry 2 "${mirror}${asset_origin}" -o "$ARCHIVE_FILE"; then
      downloaded=1
      break
    fi
    rm -f "$ARCHIVE_FILE"
  done
  if [ "$downloaded" -ne 1 ]; then
    printf 'Failed to download %s from all mirrors.\n' "$ASSET_NAME" >&2
    exit 1
  fi
fi

printf 'Verifying SHA-256 checksum ...\n'
verify_sha256 "$ARCHIVE_FILE" "$EXPECTED_SHA256"

EXTRACT_DIR="$TMP_DIR/extract"
mkdir -p "$EXTRACT_DIR"
tar -xzf "$ARCHIVE_FILE" -C "$EXTRACT_DIR"

PKG_DIR="$EXTRACT_DIR/videosim-${LATEST_TAG}-${TARGET}"
if [ ! -x "$PKG_DIR/videosim" ]; then
  printf 'Unexpected archive layout: missing %s/videosim\n' "$PKG_DIR" >&2
  exit 1
fi

resolve_launcher() {
  if [ -x "$INSTALL_DIR/start.sh" ]; then
    printf '%s\n' "$INSTALL_DIR/start.sh"
  elif [ -x "$INSTALL_DIR/start.command" ]; then
    printf '%s\n' "$INSTALL_DIR/start.command"
  else
    printf ''
  fi
}

WAS_RUNNING=0
LAUNCHER=$(resolve_launcher)
if [ -n "$LAUNCHER" ] && "$LAUNCHER" status >/dev/null 2>&1; then
  WAS_RUNNING=1
  "$LAUNCHER" stop
fi

install_atomic "$PKG_DIR/videosim" "$INSTALL_DIR/videosim" 755
if [ -f "$PKG_DIR/start.sh" ]; then
  install_atomic "$PKG_DIR/start.sh" "$INSTALL_DIR/start.sh" 755
fi
if [ -f "$PKG_DIR/start.command" ]; then
  install_atomic "$PKG_DIR/start.command" "$INSTALL_DIR/start.command" 755
fi
if [ -f "$PKG_DIR/update.sh" ]; then
  install_atomic "$PKG_DIR/update.sh" "$INSTALL_DIR/update.sh" 755
fi
if [ -f "$PKG_DIR/README.md" ]; then
  install_atomic "$PKG_DIR/README.md" "$INSTALL_DIR/README.md" 644
fi
if [ -f "$PKG_DIR/LICENSE" ]; then
  install_atomic "$PKG_DIR/LICENSE" "$INSTALL_DIR/LICENSE" 644
fi

mkdir -p "$INSTALL_DIR/data"
printf '%s\n' "$LATEST_TAG" > "$VERSION_FILE"

LAUNCHER=$(resolve_launcher)
if [ "$WAS_RUNNING" -eq 1 ] && [ "$NO_RESTART" -ne 1 ] && [ -n "$LAUNCHER" ]; then
  "$LAUNCHER" start
fi

printf 'Updated VideoSim: %s -> %s (%s)\n' "${CURRENT_TAG:-none}" "$LATEST_TAG" "$INSTALL_DIR"
if [ "$WAS_RUNNING" -ne 1 ] && [ -n "$LAUNCHER" ]; then
  printf 'Start with: %s start\n' "$LAUNCHER"
fi
