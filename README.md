# korimako

A music player for Linux and Windows that streams from YouTube Music without an account, ads or tracking. Signing in is optional and only used to import your library.

- Search songs, albums, artists and playlists, with a home page built from what you play
- Import liked songs and playlists from YouTube Music or Spotify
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

## Importing your library

Everything here is under Settings, in Accounts and import. Imported songs go into korimako's own liked songs and playlists. Importing again adds new songs and removes nothing.

### YouTube Music

Choose Sign in and a small window opens on Google's sign-in page for YouTube Music. Sign in there and the window closes by itself. It keeps only the youtube.com cookies. The window is `korimako-login`, which runs WebKitGTK on Linux and WebView2 on Windows, and it must sit next to `korimako`. Alternatively, pick a browser you are already signed in to, give a `cookies.txt` file, or paste a `Cookie` header. On Windows, Chrome and other Chromium browsers usually lock their cookies, so use Firefox or a `cookies.txt` file.

The cookies give full access to your Google account. They are stored in the `google` folder next to your library until you sign out. korimako uses them to read your library and passes them to yt-dlp to play full songs, while search and browsing stay signed out. yt-dlp works on a copy of the cookies, so the copy's refreshed values aren't saved back. YouTube replaces cookies while you keep browsing, so a sign-in can expire; sign in again when that happens.

### Spotify

Without logging in, paste a public playlist link to import its first 100 songs, or give the path of a CSV from [Exportify](https://exportify.net) or TuneMyMusic.

To import private playlists and Liked Songs, you need your own Spotify app, because Spotify limits new apps to five listed users and requires the owner to have Premium:

1. Create an app in the [Spotify dashboard](https://developer.spotify.com/dashboard) and choose Web API.
2. Add the redirect URI `http://127.0.0.1:43821/callback`.
3. Under User Management, add your Spotify account.
4. In korimako, choose Log in and paste the app's Client ID.

korimako asks only for read access. Spotify lists the songs of playlists you own or collaborate on; for playlists you follow, only the first 100 public songs can be read. Spotify logins expire after six months.

Each Spotify song is searched for on YouTube Music. Songs that can't be matched are skipped, and you can copy the list of them after the import.

## Build from source

You need Rust 1.95 or newer, libmpv (mpv 0.35 or newer), fontconfig, freetype, libxkbcommon, sqlite and dbus development files. On Linux you also need WebKitGTK 4.1 development files (`libwebkit2gtk-4.1-dev`). Build everything with `cargo build --release --workspace` so that `korimako-login` is built alongside `korimako`.

```
cargo build --release
./target/release/korimako
```

Last.fm scrobbling needs an API key at build time: set `KORIMAKO_LASTFM_KEY` and `KORIMAKO_LASTFM_SECRET`. Without them the Last.fm row says it is not available in this build.

Setting `KORIMAKO_SPOTIFY_ID` at build time fills in a Spotify Client ID.

To build the AppImage, or cross-build the Windows zip, in a Debian 12 container:

```
podman run --rm -v "$PWD":/src -w /src debian:12 packaging/appimage.sh
podman run --rm -v "$PWD":/src -w /src debian:12 packaging/windows.sh
```

## Where things are kept

Your library, settings and downloads are in `~/.local/share/korimako`. Cover art is cached in `~/.cache/korimako`. On Windows they are in `%APPDATA%\korimako` and `%LOCALAPPDATA%\korimako`.

## License

GPL-3.0. korimako is not affiliated with YouTube, Google or Spotify.
