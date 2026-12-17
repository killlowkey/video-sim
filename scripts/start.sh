#!/bin/sh
set -eu

case $0 in
  */*) script_dir=${0%/*} ;;
  *) script_dir=. ;;
esac
script_dir=$(CDPATH='' cd -- "$script_dir" && pwd -P)

if [ -x "$script_dir/videosim" ]; then
  exec "$script_dir/videosim" "$@"
fi

root=$(CDPATH='' cd -- "$script_dir/.." && pwd -P)
if [ ! -f "$root/Cargo.toml" ] || [ ! -f "$root/web/package-lock.json" ]; then
  printf '%s\n' 'Cannot find videosim next to the launcher or a complete source checkout.' >&2
  exit 1
fi

if ! command -v npm >/dev/null || ! command -v cargo >/dev/null; then
  printf '%s\n' 'Building from source requires Node.js 24 with npm and Rust 1.94 or newer.' >&2
  exit 127
fi

# Build in the checkout, but keep relative database paths relative to the caller.
(
  cd -- "$root"
  npm ci --prefix web
  npm run build --prefix web
  cargo build --locked --release --package videosim --target-dir target
)
exec "$root/target/release/videosim" "$@"
