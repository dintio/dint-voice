#!/usr/bin/env bash
# Start Dint Voice in development mode (debug build, hot-reloading UI via Vite).
#
# Runs the "Dint Voice Dev" variant (bundle id io.dint.voice.dev, own data dir, keychain service and
# login item, no auto-update), so it never touches the installed "Dint Voice" app or its data.
#
# Usage:
#   script/dev.sh                     # Dint Voice Dev on its own data directory
#   script/dev.sh --prod              # the normal variant instead (shares data with the installed app)
#   script/dev.sh --data-dir /tmp/dv  # run on a separate data directory (coexists with the normal app)
#   script/dev.sh --seed              # same, but on /tmp/dv filled with sample data (seeds once)
#   script/dev.sh -- --release        # extra args after `--` go to `pnpm tauri dev`
#
# Env: DINT_LOG (or RUST_LOG) sets the log level, default `info,dint=debug`.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

DATA_DIR=""
SEED=0
VARIANT=dev
EXTRA=()

usage() { sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --data-dir) DATA_DIR="${2:?--data-dir needs a path}"; shift 2 ;;
    --seed) SEED=1; shift ;;
    --prod) VARIANT=prod; shift ;;
    -h|--help) usage; exit 0 ;;
    --) shift; EXTRA=("$@"); break ;;
    *) echo "Unknown option: $1" >&2; usage >&2; exit 1 ;;
  esac
done

need() {
  command -v "$1" >/dev/null 2>&1 || { echo "Missing '$1': $2" >&2; exit 1; }
}
need cargo "install Rust via https://rustup.rs"
need pnpm "install pnpm (https://pnpm.io), Node 22+"
need cmake "needed to build transcribe-cpp (brew install cmake)"

# Install JS deps when missing or when the lockfile is newer than node_modules.
if [[ ! -d node_modules || ! -d apps/desktop/ui/node_modules || pnpm-lock.yaml -nt node_modules/.modules.yaml ]]; then
  echo "==> pnpm install"
  pnpm install
fi

CONFIG=()
if [[ $VARIANT == dev ]]; then
  # Same compile-time switch and target dir as `script/build.sh --dev`.
  export DINT_VOICE_VARIANT=dev CARGO_TARGET_DIR="$ROOT/target-dev"
  CONFIG=(--config "$ROOT/apps/desktop/tauri.dev.conf.json")
else
  unset DINT_VOICE_VARIANT
fi
echo "==> Variant: $VARIANT"

# Vite needs a fixed port; 1420 is the Tauri default, so another Tauri app's dev server may hold it.
PORT=1420
if command -v lsof >/dev/null 2>&1; then
  port_free() { ! lsof -nP -iTCP:"$1" -sTCP:LISTEN >/dev/null 2>&1; }
  while ! port_free "$PORT" || ! port_free "$((PORT + 1))"; do PORT=$((PORT + 2)); done
else
  echo "==> lsof not found: not checking whether port $PORT is free"
fi
export DINT_DEV_PORT=$PORT
CONFIG+=(--config "{\"build\":{\"devUrl\":\"http://localhost:$PORT\"}}")
echo "==> UI dev server: http://localhost:$PORT"

if [[ $SEED -eq 1 ]]; then
  DATA_DIR="${DATA_DIR:-/tmp/dv}"
  if [[ -f "$DATA_DIR/voice.db" ]]; then
    echo "==> $DATA_DIR/voice.db exists, not seeding again (delete $DATA_DIR to reseed)"
  else
    echo "==> Seeding sample data into $DATA_DIR"
    # `generate_context!` embeds ui/dist, so cargo needs a UI build first.
    [[ -d apps/desktop/ui/dist ]] || pnpm --dir apps/desktop/ui build
    DINT_VOICE_DATA_DIR="$DATA_DIR" cargo run -p dint-store --example seed
  fi
fi

if [[ -n "$DATA_DIR" ]]; then
  export DINT_VOICE_DATA_DIR="$DATA_DIR"
  echo "==> Data directory: $DINT_VOICE_DATA_DIR"
fi

echo "==> pnpm tauri dev ${CONFIG[*]:-} ${EXTRA[*]:-}"
exec pnpm tauri dev ${CONFIG[@]+"${CONFIG[@]}"} ${EXTRA[@]+"${EXTRA[@]}"}
