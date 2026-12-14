#!/usr/bin/env bash
# Build Dint Voice for production (release build + installers in target/release/bundle/).
#
# Usage:
#   script/build.sh                  # release build + installers for this platform
#   script/build.sh --run            # build, then start the built app
#   script/build.sh --install        # macOS: build, copy "Dint Voice.app" to /Applications and start it
#   script/build.sh --debug          # debug build of the bundle (faster, for testing the packaging)
#   script/build.sh --dev --install  # macOS: build the side-by-side "Dint Voice Dev.app" instead
#   script/build.sh -- --bundles dmg # extra args after `--` go to `pnpm tauri build`
#
# --dev builds the Dev variant (bundle id io.dint.voice.dev, own data dir/keychain/login item,
# no auto-update) into target-dev/, so it can be installed next to the normal "Dint Voice.app".
#
# Updater signing: uses $TAURI_SIGNING_PRIVATE_KEY, else ~/.tauri/dint-voice.key (see docs/RELEASING.md).
# Without a key the build still works, but skips the signed updater artifacts.
# TAURI_SIGNING_KEY_FILE overrides the key file path.
# macOS code signing: uses $APPLE_SIGNING_IDENTITY, else the first "Developer ID Application" identity
# in the keychain (a stable signature keeps Accessibility/Microphone grants across rebuilds); else ad-hoc.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

RUN=0
INSTALL=0
VARIANT=prod
PROFILE=release
EXTRA=()

usage() { sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --run) RUN=1; shift ;;
    --install) INSTALL=1; shift ;;
    --debug) PROFILE=debug; shift ;;
    --dev) VARIANT=dev; shift ;;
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

APP_NAME="Dint Voice"
TARGET_DIR="$ROOT/target"
if [[ $VARIANT == dev ]]; then
  # Compile-time switch (dint_core::variant) + Tauri overlay (name, bundle id, no updater).
  # A separate target dir avoids recompiling everything when switching between variants.
  APP_NAME="Dint Voice Dev"
  TARGET_DIR="$ROOT/target-dev"
  export DINT_VOICE_VARIANT=dev CARGO_TARGET_DIR="$TARGET_DIR"
  ARGS+=(--config "$ROOT/apps/desktop/tauri.dev.conf.json")
else
  unset DINT_VOICE_VARIANT
fi
echo "==> Variant: $VARIANT ($APP_NAME)"

# Updater signing key (minisign). tauri.conf.json has createUpdaterArtifacts=true,
# which fails without a key, so turn it off when no key is available.
KEY_FILE="${TAURI_SIGNING_KEY_FILE:-$HOME/.tauri/dint-voice.key}"
if [[ -z "${TAURI_SIGNING_PRIVATE_KEY:-}" && -f "$KEY_FILE" ]]; then
  TAURI_SIGNING_PRIVATE_KEY="$(cat "$KEY_FILE")"
  export TAURI_SIGNING_PRIVATE_KEY
  export TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}"
fi
if [[ $VARIANT == dev ]]; then
  echo "==> Updater signing: n/a (the Dev variant does not self-update)"
elif [[ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]]; then
  echo "==> Updater signing: on"
else
  echo "==> Updater signing: off (no key found at $KEY_FILE), skipping updater artifacts"
  ARGS+=(--config '{"bundle":{"createUpdaterArtifacts":false}}')
fi

if [[ "$(uname -s)" == "Darwin" ]]; then
  if [[ -z "${APPLE_SIGNING_IDENTITY:-}" ]]; then
    APPLE_SIGNING_IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null \
      | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | head -1)"
  fi
  if [[ -n "$APPLE_SIGNING_IDENTITY" ]]; then
    export APPLE_SIGNING_IDENTITY
    echo "==> Code signing: $APPLE_SIGNING_IDENTITY"
  else
    echo "==> Code signing: ad-hoc (no Developer ID identity; macOS permissions reset on every rebuild)"
  fi
fi

# `${X[@]+...}` keeps empty arrays safe under `set -u` on macOS's bash 3.2.
echo "==> pnpm tauri build ${ARGS[*]:-} ${EXTRA[*]:-}"
pnpm tauri build ${ARGS[@]+"${ARGS[@]}"} ${EXTRA[@]+"${EXTRA[@]}"}

BUNDLE_DIR="$TARGET_DIR/$PROFILE/bundle"
echo
echo "==> Done. Bundles in $BUNDLE_DIR:"
find "$BUNDLE_DIR" -maxdepth 2 -mindepth 2 \( -name '*.app' -o -name '*.dmg' -o -name '*.exe' -o -name '*.msi' \
  -o -name '*.AppImage' -o -name '*.deb' -o -name '*.rpm' -o -name '*.tar.gz' -o -name '*.sig' \) -print 2>/dev/null | sed "s|^$ROOT/|  |"

APP="$BUNDLE_DIR/macos/$APP_NAME.app"
DEST="/Applications/$APP_NAME.app"
if [[ ($INSTALL -eq 1 || $RUN -eq 1) && "$(uname -s)" == "Darwin" && ! -d "$APP" ]]; then
  echo "No app bundle at $APP (was the 'app' bundle skipped?)" >&2
  exit 1
fi
if [[ $INSTALL -eq 1 ]]; then
  # A fixed location keeps macOS permission grants (Accessibility, Microphone) across rebuilds.
  echo "==> Installing to $DEST"
  osascript -e "quit app \"$APP_NAME\"" >/dev/null 2>&1 || true
  # Wait for the old instance to exit (it holds the single-instance lock), max ~10s.
  for _ in $(seq 1 20); do
    pgrep -f "/$APP_NAME.app/Contents/MacOS/dint-voice" >/dev/null || break
    sleep 0.5
  done
  rm -rf "$DEST"
  ditto "$APP" "$DEST"
  open "$DEST" || { sleep 2; open "$DEST"; }
elif [[ $RUN -eq 1 ]]; then
  case "$(uname -s)" in
    Darwin) open "$APP" ;;
    MINGW*|MSYS*|CYGWIN*) exec "$TARGET_DIR/$PROFILE/dint-voice.exe" ;;
    *) exec "$TARGET_DIR/$PROFILE/dint-voice" ;;
  esac
fi
