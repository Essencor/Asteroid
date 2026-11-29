#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$(readlink -f "$0")")/.."
root=$PWD
target=x86_64-pc-windows-gnu
mpv_tag=20261111
mpv_file=mpv-dev-x86_64-20261111-git-bcde6b93cc.7z
mpv_sum=273c079b11ea5575822f972756f4c9a71149a5c10130353abeb8586738938452
cache=${WIN_CACHE:-$root/dist/win-cache}

if [ -z "${SKIP_DEPS:-}" ]; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends build-essential gcc-mingw-w64-x86-64-posix g++-mingw-w64-x86-64-posix \
    curl ca-certificates p7zip-full zip >/dev/null
fi
if ! command -v cargo >/dev/null; then
  curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal >/dev/null
  . "${CARGO_HOME:-$HOME/.cargo}/env"
fi
rustup target add "$target" >/dev/null

mpv=$cache/mpv
mkdir -p "$mpv"
if [ ! -f "$mpv/libmpv.dll.a" ]; then
  curl -sSfL -o "$cache/$mpv_file" "https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/$mpv_tag/$mpv_file"
  echo "$mpv_sum  $cache/$mpv_file" | sha256sum -c --quiet
  7z x -y -o"$mpv" "$cache/$mpv_file" >/dev/null
fi

export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc-posix
export CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc-posix
export CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++-posix
export AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar
export WINDRES=x86_64-w64-mingw32-windres
export RUSTFLAGS="-L native=$mpv -C target-feature=+crt-static"
cargo build --release --locked --workspace --target "$target"
out=${CARGO_TARGET_DIR:-$root/target}/$target/release

pkg=$root/dist/korimako
rm -rf "$pkg"
mkdir -p "$pkg"
cp "$out/korimako.exe" "$out/korimako-login.exe" "$pkg/"
x86_64-w64-mingw32-strip "$pkg/korimako.exe" "$pkg/korimako-login.exe"
cp "$mpv/libmpv-2.dll" "$pkg/"
cp README.md LICENSE "$pkg/"
cd "$root/dist"
rm -f korimako-windows-x86_64.zip
zip -qr korimako-windows-x86_64.zip korimako
sha256sum korimako-windows-x86_64.zip > korimako-windows-x86_64.zip.sha256
echo "built dist/korimako-windows-x86_64.zip"
