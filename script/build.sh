#!/usr/bin/env bash
# Build Dint Voice for production (release build + installers in target/release/bundle/).
#
# Usage:
#   script/build.sh                  # release build + installers for this platform
#   script/build.sh --run            # build, then start the built app
#   script/build.sh --install        # macOS: build, copy "Dint Voice.app" to /Applications and start it
#   script/build.sh --debug          # debug build of the bundle (faster, for testing the packaging)
#   script/build.sh -- --bundles dmg # extra args after `--` go to `pnpm tauri build`
#
# Updater signing: uses $TAURI_SIGNING_PRIVATE_KEY, else ~/.tauri/dint-voice.key (see docs/RELEASING.md).
# Without a key the build still works, but skips the signed updater artifacts.
# TAURI_SIGNING_KEY_FILE overrides the key file path.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

RUN=0
INSTALL=0
PROFILE=release
EXTRA=()

usage() { sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --run) RUN=1; shift ;;
    --install) INSTALL=1; shift ;;
    --debug) PROFILE=debug; shift ;;
    -h|--help) usage; exit 0 ;;
    --) shift; EXTRA=("$@"); break ;;
    *) echo "Unknown option: $1" >&2; usage >&2; exit 1 ;;
  esac
done

if [[ $INSTALL -eq 1 && "$(uname -s)" != "Darwin" ]]; then
  echo "--install is only supported on macOS; use the installer in target/$PROFILE/bundle/." >&2
  exit 1
fi

need() {
  command -v "$1" >/dev/null 2>&1 || { echo "Missing '$1': $2" >&2; exit 1; }
}
need cargo "install Rust via https://rustup.rs"
need pnpm "install pnpm (https://pnpm.io), Node 22+"
need cmake "needed to build transcribe-cpp (brew install cmake)"

echo "==> pnpm install --frozen-lockfile"
pnpm install --frozen-lockfile

ARGS=()
[[ $PROFILE == debug ]] && ARGS+=(--debug)

# Updater signing key (minisign). tauri.conf.json has createUpdaterArtifacts=true,
# which fails without a key, so turn it off when no key is available.
KEY_FILE="${TAURI_SIGNING_KEY_FILE:-$HOME/.tauri/dint-voice.key}"
if [[ -z "${TAURI_SIGNING_PRIVATE_KEY:-}" && -f "$KEY_FILE" ]]; then
  TAURI_SIGNING_PRIVATE_KEY="$(cat "$KEY_FILE")"
  export TAURI_SIGNING_PRIVATE_KEY
  export TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}"
fi
if [[ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]]; then
  echo "==> Updater signing: on"
else
  echo "==> Updater signing: off (no key found at $KEY_FILE), skipping updater artifacts"
  ARGS+=(--config '{"bundle":{"createUpdaterArtifacts":false}}')
fi

# `${X[@]+...}` keeps empty arrays safe under `set -u` on macOS's bash 3.2.
echo "==> pnpm tauri build ${ARGS[*]:-} ${EXTRA[*]:-}"
pnpm tauri build ${ARGS[@]+"${ARGS[@]}"} ${EXTRA[@]+"${EXTRA[@]}"}

BUNDLE_DIR="$ROOT/target/$PROFILE/bundle"
echo
echo "==> Done. Bundles in $BUNDLE_DIR:"
find "$BUNDLE_DIR" -maxdepth 2 -mindepth 2 \( -name '*.app' -o -name '*.dmg' -o -name '*.exe' -o -name '*.msi' \
  -o -name '*.AppImage' -o -name '*.deb' -o -name '*.rpm' -o -name '*.tar.gz' -o -name '*.sig' \) -print 2>/dev/null | sed "s|^$ROOT/|  |"

APP="$BUNDLE_DIR/macos/Dint Voice.app"
if [[ ($INSTALL -eq 1 || $RUN -eq 1) && "$(uname -s)" == "Darwin" && ! -d "$APP" ]]; then
  echo "No app bundle at $APP (was the 'app' bundle skipped?)" >&2
  exit 1
fi
if [[ $INSTALL -eq 1 ]]; then
  # A fixed location keeps macOS permission grants (Accessibility, Microphone) across rebuilds.
  echo "==> Installing to /Applications/Dint Voice.app"
  osascript -e 'quit app "Dint Voice"' >/dev/null 2>&1 || true
  rm -rf "/Applications/Dint Voice.app"
  ditto "$APP" "/Applications/Dint Voice.app"
  open "/Applications/Dint Voice.app"
elif [[ $RUN -eq 1 ]]; then
  case "$(uname -s)" in
    Darwin) open "$APP" ;;
    MINGW*|MSYS*|CYGWIN*) exec "$ROOT/target/$PROFILE/dint-voice.exe" ;;
    *) exec "$ROOT/target/$PROFILE/dint-voice" ;;
  esac
fi
