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
    libwayland-dev libx11-dev libxcursor-dev libxrandr-dev libxi-dev libgl-dev libegl-dev libwebkit2gtk-4.1-dev >/dev/null
fi
if ! command -v cargo >/dev/null; then
  curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal >/dev/null
  . "$HOME/.cargo/env"
fi

cargo build --release --locked --workspace
target=${CARGO_TARGET_DIR:-$root/target}

mkdir -p "$tools"
for t in linuxdeploy; do
  [ -x "$tools/$t" ] || { curl -sSfL -o "$tools/$t" "https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-$arch.AppImage"; chmod +x "$tools/$t"; }
done

app=$root/dist/AppDir
rm -rf "$app"
install -Dm755 "$target/release/korimako" "$app/usr/bin/korimako"
install -Dm755 "$target/release/korimako-login" "$app/usr/bin/korimako-login"
install -Dm644 data/korimako.desktop "$app/usr/share/applications/korimako.desktop"
install -Dm644 data/korimako.png "$app/usr/share/icons/hicolor/256x256/apps/korimako.png"
install -Dm644 data/korimako.svg "$app/usr/share/icons/hicolor/scalable/apps/korimako.svg"
install -Dm644 LICENSE "$app/usr/share/licenses/korimako/LICENSE"

version=$(awk -F'"' '/^version/{print $2; exit}' Cargo.toml)
export APPIMAGE_EXTRACT_AND_RUN=1 NO_STRIP=1 LINUXDEPLOY_OUTPUT_VERSION=$version
deploy() {
  "$tools/linuxdeploy" --appdir "$app" \
    --desktop-file "$app/usr/share/applications/korimako.desktop" \
    --icon-file "$app/usr/share/icons/hicolor/256x256/apps/korimako.png" \
    --exclude-library 'libdrm*' --exclude-library 'libgbm*' \
    --exclude-library 'libEGL*' --exclude-library 'libGL*' --exclude-library 'libxkbcommon*' "$@" >/dev/null
}
deploy
libdir=$(dirname "$(ldconfig -p | awk '/libasound.so.2 .*x86-64|libasound.so.2 .*AArch64/{print $NF; exit}')")
for l in libasound.so.2 libharfbuzz.so.0 libfribidi.so.0 libusb-1.0.so.0 libvulkan.so.1 \
         libwayland-client.so.0 libwayland-cursor.so.0 libwayland-egl.so.1 libgraphite2.so.3 libjack.so.0 libpipewire-0.3.so.0 libcom_err.so.2; do
  [ -e "$app/usr/lib/$l" ] || cp -L "$libdir/$l" "$app/usr/lib/$l"
done
deploy --output appimage
mkdir -p dist
mv korimako-"$version"-"$arch".AppImage dist/ 2>/dev/null || mv korimako*.AppImage dist/
ls -la dist
