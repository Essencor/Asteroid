<div align="center">
      <img width="140" height="140" alt="asteroid-logo"
      src="https://github.com/user-attachments/assets/93a18b4e-06e1-4670-ae0c-7c2a01cb2e40"
      />
      <h1>Asteroid</h1>
    </div>


An opinionated music player for Linux and Android that streams from YouTube Music without an account, ads or tracking. Signing in is optional and only used to import your library. Based on [Korimako](https://github.com/Fiordland-Linux/korimako), a project from [Fiordland Linux](https://fiordlandlinux.org/).

- Search songs, albums, artists and playlists, with a home page built from what you play
- Import liked songs and playlists from YouTube Music or Spotify
- Download songs to play offline, and play your own music folder
- Seamless AutoMix transitions using beat, key, and 3-band EQ
- Synced lyrics from LRCLIB, word by word where available
- Colours taken from the album art, and an optional cava visualizer on Linux
- Optional Cloudflare WARP tunnel inside the app, so YouTube only sees a Cloudflare address
- Last.fm, Discord status, and MPRIS media keys on Linux

## What Sets Us Apart From [Korimako](https://github.com/Fiordland-Linux/korimako)
Unlike Korimako, we have more features!
We have things like Asteroid Collision which is like Spotify Wrapped
And a Android Version!

## Install

### Any distro: AppImage

Download `asteroid-x86_64.AppImage` from the [latest release](https://github.com/Fiordland-Linux/asteroid/releases/latest), then:

```sh
chmod +x asteroid-*-x86_64.AppImage
./asteroid-*-x86_64.AppImage
```

It runs on distros from about 2023 onwards: Ubuntu 23.04+, Linux Mint 22+, Debian 12+, Fedora 37+, openSUSE Tumbleweed, Arch and others. If your distro doesn't have FUSE 2, run it with `--appimage-extract-and-run`.

### Fiordland Linux

```text
Not Available At The Moment
```

### Android

Download `Asteroid.apk` (`arm64-v8a`, Android 8.0+) from the [latest release](https://github.com/Fiordland-Linux/asteroid/releases/latest) and install it. `yt-dlp`, QuickJS, and Opus decoding are bundled inside the APK (~27 MB), so no extra setup is needed.

## Full songs

YouTube only hands out full-length streams through [yt-dlp](https://github.com/yt-dlp/yt-dlp), which needs a JavaScript runtime.

- **Linux**: If `yt-dlp` and `deno`, `node`, `bun` or QuickJS are already installed, Asteroid uses them. If not, on first launch it downloads the official `yt-dlp` and `deno` builds from their GitHub into `~/.local/share/korimako/bin`, checks them against the published SHA-256 sums, and updates `yt-dlp` once a day. Nothing is installed system-wide. Optional: `cava` for the visualizer, and `wl-clipboard` or `xclip` for copying links.
- **Android**: `yt-dlp` and QuickJS are bundled inside the APK, so nothing is downloaded on first launch.

## Importing your library

Everything here is under Settings, in Accounts and import. Imported songs go into Asteroid's own liked songs and playlists. Importing again adds new songs and removes nothing.

### YouTube Music

On Linux, choose Sign in and a small window opens on Google's sign-in page for YouTube Music. Sign in there and the window closes by itself. It keeps only the `youtube.com` cookies. The window is `korimako-login`, which runs WebKitGTK on Linux, and it must sit next to `korimako`. Alternatively, pick a browser you are already signed in to, give a `cookies.txt` file, or paste a `Cookie` header.

The cookies give full access to your Google account. They are stored in the `google` folder next to your library until you sign out. Asteroid uses them to read your library and passes them to `yt-dlp` to play full songs, while search and browsing stay signed out. `yt-dlp` works on a copy of the cookies, so the copy's refreshed values aren't saved back. YouTube replaces cookies while you keep browsing, so a sign-in can expire; sign in again when that happens.

### Spotify

Without logging in, paste a public playlist link to import its first 100 songs, or give the path of a CSV from [Exportify](https://exportify.net) or TuneMyMusic.

To import private playlists and Liked Songs, you need your own Spotify app, because Spotify limits new apps to five listed users and requires the owner to have Premium:

1. Create an app in the [Spotify dashboard](https://developer.spotify.com/dashboard) and choose Web API.
2. Add the redirect URI `http://127.0.0.1:43821/callback`.
3. Under User Management, add your Spotify account.
4. In Asteroid, choose Log in and paste the app's Client ID.

Asteroid asks only for read access. Spotify lists the songs of playlists you own or collaborate on; for playlists you follow, only the first 100 public songs can be read. Spotify logins expire after six months.

Each Spotify song is searched for on YouTube Music. Songs that can't be matched are skipped, and you can copy the list of them after the import.

### Last.fm

Click **Connect** under Connections in Settings. If the build doesn't include built-in API keys, Asteroid prompts you to enter your own 32-character Last.fm API key and shared secret (from `https://www.last.fm/api/account/create`), then opens Last.fm to authorize scrobbling.

## Build from source

You need Rust 1.95 or newer, ALSA (`libasound2-dev`), fontconfig, freetype, libxkbcommon, sqlite and dbus development files. On Linux you also need WebKitGTK 4.1 development files (`libwebkit2gtk-4.1-dev`). Build everything with `cargo build --release --workspace` so that `korimako-login` is built alongside `korimako`.

```sh
cargo build --release --workspace
./target/release/korimako
```

Last.fm scrobbling can optionally use build-time API keys (`KORIMAKO_LASTFM_KEY` and `KORIMAKO_LASTFM_SECRET`), or users can enter their own in Settings.

Setting `KORIMAKO_SPOTIFY_ID` at build time fills in a default Spotify Client ID.

To build the AppImage in a Debian 12 container:

```sh
podman run --rm -v "$PWD":/src -w /src debian:12 packaging/appimage.sh
```

## Where things are kept

On Linux, your library, settings and downloads are in `~/.local/share/korimako`, and cover art is cached in `~/.cache/korimako`. On Android, data is stored in the app's internal storage.

## License

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](https://www.gnu.org/licenses/gpl-3.0). Asteroid is not affiliated with YouTube, Google or Spotify.
<p align="center">
      <a href="https://fiordlandlinux.org"><img
      src="https://fiordlandlinux.org/assets/fiordland-88x31.gif" width="88" height="31"
      alt="Powered by Fiordland Linux"></a>
    </p>
