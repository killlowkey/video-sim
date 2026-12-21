#!/bin/sh
set -eu

case $0 in
  */*) script_dir=${0%/*} ;;
  *) script_dir=. ;;
esac
script_dir=$(CDPATH='' cd -- "$script_dir" && pwd -P)

# Load optional local overrides (e.g. VIDEOSIM_HOST, VIDEOSIM_PORT, VIDEOSIM_DB)
if [ -f "$script_dir/videosim.env" ]; then
  # shellcheck disable=SC1091
  . "$script_dir/videosim.env"
fi

HOST="${VIDEOSIM_HOST:-0.0.0.0}"
PORT="${VIDEOSIM_PORT:-8088}"
DB="${VIDEOSIM_DB:-$script_dir/data/videosim.db}"
PID_FILE="${VIDEOSIM_PID_FILE:-$script_dir/data/videosim.pid}"
LOG_FILE="${VIDEOSIM_LOG_FILE:-$script_dir/data/videosim.log}"

usage() {
  cat <<'EOF'
Usage:
  ./start.sh [start|stop|restart|status|logs|run] [options] [-- extra args]

Commands:
  start     Start VideoSim in background (daemon mode)
  stop      Stop the running VideoSim daemon
  restart   Restart the VideoSim daemon
  status    Show daemon status, PID, and listen address
  logs      Show daemon logs (pass -f to follow)
  run       Run VideoSim in foreground (default when no command is given)

Options (also configurable via videosim.env or env vars):
  --host <ip>        Listen IPv4 address (default: 0.0.0.0, env: VIDEOSIM_HOST)
  -p, --port <port>  Listen port (default: 8088, env: VIDEOSIM_PORT)
  --db <path>        SQLite database path (default: data/videosim.db, env: VIDEOSIM_DB)
  --pid <path>       PID file path (env: VIDEOSIM_PID_FILE)
  --log <path>       Log file path (env: VIDEOSIM_LOG_FILE)
  -h, --help         Show this help
EOF
}

resolve_binary() {
  if [ -x "$script_dir/videosim" ]; then
    printf '%s\n' "$script_dir/videosim"
    return 0
  fi

  root=$(CDPATH='' cd -- "$script_dir/.." && pwd -P)
  if [ -x "$root/target/release/videosim" ]; then
    printf '%s\n' "$root/target/release/videosim"
    return 0
  fi

  if [ ! -f "$root/Cargo.toml" ] || [ ! -f "$root/web/package-lock.json" ]; then
    printf '%s\n' 'Cannot find videosim next to the launcher or a complete source checkout.' >&2
    exit 1
  fi
  if ! command -v npm >/dev/null || ! command -v cargo >/dev/null; then
    printf '%s\n' 'Building from source requires Node.js 24 with npm and Rust 1.94 or newer.' >&2
    exit 127
  fi
  (
    cd -- "$root"
    npm ci --prefix web
    npm run build --prefix web
    cargo build --locked --release --package videosim --target-dir target
  ) >&2
  printf '%s\n' "$root/target/release/videosim"
}

is_running() {
  [ -f "$PID_FILE" ] || return 1
  pid=$(cat "$PID_FILE" 2>/dev/null || true)
  [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null
}

ACTION="run"
if [ $# -gt 0 ]; then
  case "$1" in
    start|stop|restart|status|logs|run)
      ACTION="$1"
      shift
      ;;
    -h|--help|help)
      usage
      exit 0
      ;;
  esac
fi

FOLLOW_LOGS=0
require_opt_arg() {
  if [ "$2" -lt 2 ]; then
    printf 'Option %s requires an argument.\n' "$1" >&2
    exit 2
  fi
}
arg_count=$#
arg_i=0
while [ "$arg_i" -lt "$arg_count" ]; do
  rem=$((arg_count - arg_i))
  case "$1" in
    --host)
      require_opt_arg "$1" "$rem"
      HOST="$2"; shift 2; arg_i=$((arg_i + 2)) ;;
    --host=*)
      HOST="${1#--host=}"; shift; arg_i=$((arg_i + 1)) ;;
    -p|--port)
      require_opt_arg "$1" "$rem"
      PORT="$2"; shift 2; arg_i=$((arg_i + 2)) ;;
    --port=*)
      PORT="${1#--port=}"; shift; arg_i=$((arg_i + 1)) ;;
    --db)
      require_opt_arg "$1" "$rem"
      DB="$2"; shift 2; arg_i=$((arg_i + 2)) ;;
    --db=*)
      DB="${1#--db=}"; shift; arg_i=$((arg_i + 1)) ;;
    --pid)
      require_opt_arg "$1" "$rem"
      PID_FILE="$2"; shift 2; arg_i=$((arg_i + 2)) ;;
    --pid=*)
      PID_FILE="${1#--pid=}"; shift; arg_i=$((arg_i + 1)) ;;
    --log)
      require_opt_arg "$1" "$rem"
      LOG_FILE="$2"; shift 2; arg_i=$((arg_i + 2)) ;;
    --log=*)
      LOG_FILE="${1#--log=}"; shift; arg_i=$((arg_i + 1)) ;;
    -f|--follow)
      FOLLOW_LOGS=1; shift; arg_i=$((arg_i + 1)) ;;
    -h|--help)
      usage; exit 0 ;;
    --)
      shift; arg_i=$((arg_i + 1))
      while [ "$arg_i" -lt "$arg_count" ]; do
        set -- "$@" "$1"
        shift
        arg_i=$((arg_i + 1))
      done
      break ;;
    *)
      set -- "$@" "$1"
      shift
      arg_i=$((arg_i + 1)) ;;
  esac
done

ensure_dirs() {
  mkdir -p "$(dirname "$PID_FILE")" "$(dirname "$LOG_FILE")" "$(dirname "$DB")"
}

do_stop() {
  if ! is_running; then
    rm -f "$PID_FILE"
    printf '%s\n' "VideoSim is not running."
    return 0
  fi
  pid=$(cat "$PID_FILE")
  printf 'Stopping VideoSim (PID %s)...\n' "$pid"
  kill "$pid" 2>/dev/null || true
  i=0
  while [ "$i" -lt 30 ]; do
    if ! kill -0 "$pid" 2>/dev/null; then
      rm -f "$PID_FILE"
      printf '%s\n' "VideoSim stopped."
      return 0
    fi
    sleep 0.2
    i=$((i + 1))
  done
  kill -9 "$pid" 2>/dev/null || true
  rm -f "$PID_FILE"
  printf '%s\n' "VideoSim force stopped."
}

do_start() {
  if is_running; then
    printf 'VideoSim is already running (PID %s).\n' "$(cat "$PID_FILE")"
    return 0
  fi
  bin=$(resolve_binary)
  ensure_dirs
  nohup "$bin" --host "$HOST" --port "$PORT" --db "$DB" "$@" >>"$LOG_FILE" 2>&1 </dev/null &
  pid=$!
  printf '%s\n' "$pid" >"$PID_FILE"
  sleep 0.5
  if kill -0 "$pid" 2>/dev/null; then
    printf 'VideoSim started (PID %s)\nURL: http://%s:%s\nLog: %s\n' "$pid" "$HOST" "$PORT" "$LOG_FILE"
  else
    rm -f "$PID_FILE"
    printf '%s\n' "VideoSim failed to start. Recent log:" >&2
    tail -n 30 "$LOG_FILE" >&2 || true
    exit 1
  fi
}

do_status() {
  if is_running; then
    printf 'VideoSim is running (PID %s, configured http://%s:%s, log %s)\n' "$(cat "$PID_FILE")" "$HOST" "$PORT" "$LOG_FILE"
  else
    rm -f "$PID_FILE"
    printf '%s\n' "VideoSim is stopped."
    exit 3
  fi
}

do_logs() {
  if [ ! -f "$LOG_FILE" ]; then
    printf 'No log file yet at %s\n' "$LOG_FILE"
    exit 0
  fi
  if [ "$FOLLOW_LOGS" -eq 1 ]; then
    exec tail -n 100 -f "$LOG_FILE"
  else
    tail -n 100 "$LOG_FILE"
  fi
}

case "$ACTION" in
  start)
    do_start "$@" ;;
  stop)
    do_stop ;;
  restart)
    do_stop
    do_start "$@" ;;
  status)
    do_status ;;
  logs)
    do_logs ;;
  run)
    bin=$(resolve_binary)
    ensure_dirs
    exec "$bin" --host "$HOST" --port "$PORT" --db "$DB" "$@" ;;
esac
