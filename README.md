# korimako

A music player for Linux and Windows that streams from YouTube Music without an account, ads or tracking.

- Search songs, albums, artists and playlists, with a home page built from what you play
- Download songs to play offline, and play your own music folder
- Synced lyrics from LRCLIB, word by word where available
- Colours taken from the album art, and an optional cava visualizer on Linux
- Optional Cloudflare WARP tunnel inside the app, so YouTube only sees a Cloudflare address
- Last.fm scrobbling, Discord status, and media keys (MPRIS on Linux, the media overlay on Windows)

## Install

### Any distro: AppImage

Download `korimako-x86_64.AppImage` from the [latest release](https://github.com/Fiordland-Linux/korimako/releases/latest), then:

```
chmod +x korimako-*-x86_64.AppImage
./korimako-*-x86_64.AppImage
```

It runs on distros from about 2023 onwards: Ubuntu 23.04+, Linux Mint 22+, Debian 12+, Fedora 37+, openSUSE Tumbleweed, Arch and others. If your distro doesn't have FUSE 2, run it with `--appimage-extract-and-run`.

### Windows

Download `korimako-windows-x86_64.zip` from the [latest release](https://github.com/Fiordland-Linux/korimako/releases/latest), extract it anywhere and run `korimako.exe`. Windows 10 or 11, 64-bit. SmartScreen may warn the first time because the app isn't signed: click More info, then Run anyway.

### Fiordland Linux

```
tawaki install korimako
```

## Full songs

YouTube only hands out full-length streams through [yt-dlp](https://github.com/yt-dlp/yt-dlp), which needs a JavaScript runtime. If yt-dlp and deno, node, bun or QuickJS are already installed, korimako uses them. If not, on first launch it downloads the official yt-dlp and deno builds from their GitHub releases into `~/.local/share/korimako/bin` (`%APPDATA%\korimako\bin` on Windows), checks them against the published SHA-256 sums, and updates yt-dlp once a day. Nothing is installed system-wide.

Optional: `cava` for the visualizer, and `wl-clipboard` or `xclip` for copying links.

## Build from source

You need Rust 1.95 or newer, libmpv (mpv 0.35 or newer), fontconfig, freetype, libxkbcommon, sqlite and dbus development files.

```
cargo build --release
./target/release/korimako
```

Last.fm scrobbling needs an API key at build time: set `KORIMAKO_LASTFM_KEY` and `KORIMAKO_LASTFM_SECRET`. Without them the Last.fm row says it is not available in this build.

To build the AppImage, or cross-build the Windows zip, in a Debian 12 container:

```
podman run --rm -v "$PWD":/src -w /src debian:12 packaging/appimage.sh
podman run --rm -v "$PWD":/src -w /src debian:12 packaging/windows.sh
```

## Where things are kept

Your library, settings and downloads are in `~/.local/share/korimako`. Cover art is cached in `~/.cache/korimako`. On Windows they are in `%APPDATA%\korimako` and `%LOCALAPPDATA%\korimako`.

## License

GPL-3.0. korimako is not affiliated with YouTube or Google.
