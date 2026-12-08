#!/usr/bin/env bash
# Build dependencies for Dint Voice on Debian/Ubuntu (tested on Ubuntu 22.04 and 24.04).
#
# - Tauri 2 (WebKitGTK 4.1, GTK 3, tray, SVG, libsoup 3)
# - crates/capture: ALSA headers for cpal
# - crates/engine: cmake + C/C++ toolchain for transcribe-cpp
# - crates/insertion: libxdo for enigo
#
# Idempotent: apt-get only installs what is missing; safe to run repeatedly (also in CI).
set -euo pipefail

packages=(
  # Tauri 2
  build-essential
  curl
  wget
  file
  pkg-config
  libssl-dev
  libwebkit2gtk-4.1-dev
  libjavascriptcoregtk-4.1-dev
  libsoup-3.0-dev
  libgtk-3-dev
  libayatana-appindicator3-dev
  librsvg2-dev
  libxdo-dev
  # Audio capture (cpal)
  libasound2-dev
  # Speech engine (transcribe-cpp)
  cmake
  clang
)

missing=()
for pkg in "${packages[@]}"; do
  if ! dpkg-query -W -f='${Status}' "$pkg" 2>/dev/null | grep -q "install ok installed"; then
    missing+=("$pkg")
  fi
done

if [ ${#missing[@]} -eq 0 ]; then
  echo "All Linux build dependencies are already installed."
  exit 0
fi

SUDO=""
if [ "$(id -u)" -ne 0 ]; then
  SUDO="sudo"
fi

echo "Installing: ${missing[*]}"
$SUDO apt-get update
$SUDO env DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "${missing[@]}"
