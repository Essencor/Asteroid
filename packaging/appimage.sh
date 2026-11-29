#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")/.."
root=$PWD
arch=$(uname -m)
tools=${TOOLS_DIR:-$root/dist/tools}

if [ -z "${SKIP_DEPS:-}" ]; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends build-essential pkg-config curl ca-certificates file git \
    libmpv-dev libfontconfig-dev libfreetype-dev libxkbcommon-dev libsqlite3-dev libdbus-1-dev \
    libwayland-dev libx11-dev libxcursor-dev libxrandr-dev libxi-dev libgl-dev libegl-dev >/dev/null
fi
if ! command -v cargo >/dev/null; then
  curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal >/dev/null
  . "$HOME/.cargo/env"
fi

cargo build --release --locked
target=${CARGO_TARGET_DIR:-$root/target}

mkdir -p "$tools"
for t in linuxdeploy; do
  [ -x "$tools/$t" ] || { curl -sSfL -o "$tools/$t" "https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-$arch.AppImage"; chmod +x "$tools/$t"; }
done

app=$root/dist/AppDir
rm -rf "$app"
install -Dm755 "$target/release/korimako" "$app/usr/bin/korimako"
install -Dm644 data/korimako.desktop "$app/usr/share/applications/korimako.desktop"
install -Dm644 data/korimako.png "$app/usr/share/icons/hicolor/256x256/apps/korimako.png"
install -Dm644 data/korimako.svg "$app/usr/share/icons/hicolor/scalable/apps/korimako.svg"
install -Dm644 LICENSE "$app/usr/share/licenses/korimako/LICENSE"

version=$(awk -F'"' '/^version/{print $2; exit}' Cargo.toml)
export APPIMAGE_EXTRACT_AND_RUN=1 NO_STRIP=1 LINUXDEPLOY_OUTPUT_VERSION=$version
"$tools/linuxdeploy" --appdir "$app" \
  --desktop-file "$app/usr/share/applications/korimako.desktop" \
  --icon-file "$app/usr/share/icons/hicolor/256x256/apps/korimako.png" \
  --exclude-library 'libwayland-*' --exclude-library 'libdrm*' --exclude-library 'libgbm*' \
  --exclude-library 'libvulkan*' --exclude-library 'libEGL*' --exclude-library 'libGL*' \
  --output appimage >/dev/null
mkdir -p dist
mv korimako-"$version"-"$arch".AppImage dist/ 2>/dev/null || mv korimako*.AppImage dist/
ls -la dist
