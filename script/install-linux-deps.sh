#!/usr/bin/env bash
# Build dependencies for Dint Voice on Debian/Ubuntu (GPUI: Wayland + X11 + Vulkan).
set -euo pipefail
sudo apt-get update
sudo apt-get install -y \
  gcc g++ clang pkg-config \
  libfontconfig-dev libwayland-dev libxkbcommon-x11-dev libx11-xcb-dev \
  libssl-dev libzstd-dev libasound2-dev \
  libvulkan1 mesa-vulkan-drivers
