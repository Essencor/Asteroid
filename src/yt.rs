use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Result, anyhow};
use rustypipe::client::{ClientType, RustyPipe};
use rustypipe::model::richtext::ToPlaintext;
use rustypipe::model::{
    AlbumItem, AlbumType, ArtistId, ArtistItem, MusicItem, MusicPlaylistItem, Thumbnail, TrackItem,
};
use rustypipe::param::Country;

use crate::model::{Artist, Card, Collection, Kind, Shelf, Track};

pub struct Yt {
    rp: RustyPipe,
    http: reqwest::Client,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Ios,
    Ytdlp,
}

#[derive(Clone, Debug)]
pub struct Stream {
    pub url: String,
    pub mime: String,
    pub size: u64,
    pub loudness: Option<f32>,
    pub headers: Vec<(String, String)>,
    pub source: Source,
    pub itag: u32,
    pub ready: u64,
}

pub fn ytdlp_bin() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "android")]
    {
        return crate::tools::android_native_lib_dir()
            .map(|d| d.join("libpython3_bin.so"))
            .filter(|p| p.is_file());
    }
    #[cfg(not(target_os = "android"))]
    crate::tools::ytdlp()
}

static COPIES: AtomicU64 = AtomicU64::new(0);

struct TempCookies(PathBuf);

impl Drop for TempCookies {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn temp_cookies(src: &Path) -> Result<TempCookies> {
    let n = COPIES.fetch_add(1, Ordering::Relaxed);
    let dst = src.with_file_name(format!("ytdlp-{}-{n}.txt", std::process::id()));
    std::fs::copy(src, &dst)?;
    Ok(TempCookies(dst))
}

pub async fn ytdlp_stream(
    id: &str,
    proxy: Option<SocketAddr>,
    itag: Option<u32>,
    cookies: Option<&Path>,
) -> Result<Stream> {
    #[cfg(target_os = "android")]
    let mut cmd = {
        let lib_dir = crate::tools::android_native_lib_dir()
            .ok_or_else(|| anyhow!("android native lib dir not found"))?;
        let py = lib_dir.join("libpython3_bin.so");
        if !py.is_file() {
            return Err(anyhow!("bundled python not found at {}", py.display()));
        }
        let bin_dir = crate::tools::android_ensure_bundle()?;
        let stdlib = bin_dir.join("python314.zip");
        let cacert = bin_dir.join("cacert.pem");
        let ytdlp = bin_dir.join("yt-dlp");
        let mut c = tokio::process::Command::new(py);
        c.arg(&ytdlp)
            .arg("--no-cache-dir")
            .env("PYTHONHOME", &stdlib)
            .env("PYTHONPATH", &stdlib)
            .env("SSL_CERT_FILE", &cacert);
        c
    };
    #[cfg(not(target_os = "android"))]
    let mut cmd = {
        let bin = ytdlp_bin().ok_or_else(|| anyhow!("yt-dlp is not installed"))?;
        tokio::process::Command::new(bin)
    };
    let copy = cookies.map(temp_cookies).transpose()?;
    if let Some(c) = &copy {
        cmd.arg("--cookies").arg(&c.0);
    }
    let fmt = match itag {
        Some(i) => format!("{i}/bestaudio[acodec=opus]/bestaudio/best"),
        None => "bestaudio[acodec=opus]/bestaudio/best".to_string(),
    };
    cmd.args(["-J", "--no-warnings", "--no-playlist", "-f", &fmt]);
    if let Some(p) = proxy {
        cmd.arg("--proxy").arg(format!("socks5h://{p}"));
    }
    if let Some(rt) = crate::tools::js_runtime() {
        cmd.arg("--js-runtimes").arg(rt);
    }
    cmd.arg(format!("https://music.youtube.com/watch?v={id}"));
    cmd.kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .map_err(|_| anyhow!("yt-dlp timed out"))??;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err
            .lines()
            .rev()
            .find(|l| l.contains("ERROR"))
            .unwrap_or("yt-dlp failed")
            .to_string();
        return Err(anyhow!(line));
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let f = if v["requested_downloads"][0].is_object() {
        &v["requested_downloads"][0]
    } else {
        &v
    };
    let url = f["url"]
        .as_str()
        .or(v["url"].as_str())
        .ok_or_else(|| anyhow!("yt-dlp gave no url"))?
        .to_string();
    let size = f["filesize"]
        .as_u64()
        .or(v["filesize"].as_u64())
        .or(f["filesize_approx"].as_u64())
        .unwrap_or(0);
    let ext = f["ext"].as_str().or(v["ext"].as_str()).unwrap_or("webm");
    let mime = if ext == "m4a" || ext == "mp4" {
        "audio/mp4"
    } else {
        "audio/webm"
    }
    .to_string();
    let mut headers = Vec::new();
    if let Some(h) = f["http_headers"]
        .as_object()
        .or(v["http_headers"].as_object())
    {
        for (k, x) in h {
            if let Some(x) = x.as_str() {
                headers.push((k.clone(), x.to_string()));
            }
        }
    }
    let itag = f["format_id"]
        .as_str()
        .or(v["format_id"].as_str())
        .and_then(|x| x.split('-').next()?.parse().ok())
        .unwrap_or(0);
    let ready = f["available_at"]
        .as_u64()
        .or(v["available_at"].as_u64())
        .unwrap_or(0);
    Ok(Stream {
        url,
        mime,
        size,
        loudness: None,
        headers,
        source: Source::Ytdlp,
        itag,
        ready,
    })
}

#[derive(Clone, Debug)]
pub struct Genre {
    pub id: String,
    pub name: String,
    pub mood: bool,
    pub color: u32,
}

#[derive(Clone, Debug, Default)]
pub struct SearchAll {
    pub corrected: Option<String>,
    pub top: Vec<Card>,
    pub tracks: Vec<Track>,
    pub albums: Vec<Card>,
    pub artists: Vec<Card>,
    pub playlists: Vec<Card>,
}

pub fn client_builder(proxy: Option<SocketAddr>) -> reqwest::ClientBuilder {
    let mut b = reqwest::Client::builder()
        .http2_max_header_list_size(256 * 1024)
        .connect_timeout(Duration::from_secs(15))
        .pool_idle_timeout(Duration::from_secs(30));
    if let Some(p) = proxy
        && let Ok(px) = reqwest::Proxy::all(format!("socks5h://{p}"))
    {
        b = b.proxy(px);
    }
    b
}

pub fn best_thumb(t: &[Thumbnail], size: u32) -> String {
    let Some(best) = t.iter().max_by_key(|t| t.width * t.height) else {
        return String::new();
    };
    let u = &best.url;
    if (u.contains("googleusercontent.com") || u.contains("ggpht.com"))
        && let Some(i) = u.rfind('=')
    {
        return format!("{}=w{size}-h{size}-l90-rj", &u[..i]);
    }
    u.clone()
}

fn artists(a: &[ArtistId]) -> Vec<Artist> {
    a.iter()
        .map(|a| Artist {
            id: a.id.clone(),
            name: a.name.clone(),
        })
        .collect()
}

pub fn track(t: &TrackItem) -> Track {
    Track {
        id: t.id.clone(),
        title: t.name.clone(),
        artists: artists(&t.artists),
        album: t.album.as_ref().map(|a| (a.id.clone(), a.name.clone())),
        duration: t.duration.unwrap_or(0),
        cover: best_thumb(&t.cover, 544),
        path: None,
    }
}

fn album_card(a: &AlbumItem) -> Card {
    let names: Vec<&str> = a.artists.iter().map(|x| x.name.as_str()).collect();
    let mut sub = format!("{:?}", a.album_type);
    if !names.is_empty() {
        sub = format!("{sub} · {}", names.join(", "));
    }
    if let Some(y) = a.year {
        sub = format!("{sub} · {y}");
    }
    Card {
        kind: Kind::Album,
        id: a.id.clone(),
        title: a.name.clone(),
        subtitle: sub,
        cover: best_thumb(&a.cover, 544),
    }
}

fn release_card(a: &AlbumItem) -> Card {
    let kind = match a.album_type {
        AlbumType::Album => "Album",
        AlbumType::Ep => "EP",
        AlbumType::Single => "Single",
        AlbumType::Audiobook => "Audiobook",
        AlbumType::Show => "Show",
        #[allow(unreachable_patterns)]
        _ => "Release",
    };
    let sub = a
        .year
        .map(|y| format!("{kind} · {y}"))
        .unwrap_or_else(|| kind.to_string());
    Card {
        kind: Kind::Album,
        id: a.id.clone(),
        title: a.name.clone(),
        subtitle: sub,
        cover: best_thumb(&a.cover, 544),
    }
}

fn artist_card(a: &ArtistItem) -> Card {
    let sub = a
        .subscriber_count
        .map(|c| format!("{} subscribers", compact(c)))
        .unwrap_or_else(|| "Artist".into());
    Card {
        kind: Kind::Artist,
        id: a.id.clone(),
        title: a.name.clone(),
        subtitle: sub,
        cover: best_thumb(&a.avatar, 544),
    }
}

fn playlist_card(p: &MusicPlaylistItem) -> Card {
    let mut sub = p
        .channel
        .as_ref()
        .map(|c| c.name.clone())
        .unwrap_or_else(|| "Playlist".into());
    if let Some(n) = p.track_count {
        sub = format!("{sub} · {n} songs");
    }
    Card {
        kind: Kind::Playlist,
        id: p.id.clone(),
        title: p.name.clone(),
        subtitle: sub,
        cover: best_thumb(&p.thumbnail, 544),
    }
}

fn track_card(t: &TrackItem) -> Card {
    let tr = track(t);
    Card {
        kind: Kind::Track,
        id: tr.id.clone(),
        title: tr.title.clone(),
        subtitle: tr.artist_line(),
        cover: tr.cover,
    }
}

pub fn compact(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}K", n as f64 / 1e3).replace(".0K", "K"),
        1_000_000..=999_999_999 => format!("{:.1}M", n as f64 / 1e6).replace(".0M", "M"),
        _ => format!("{:.1}B", n as f64 / 1e9).replace(".0B", "B"),
    }
}

impl Yt {
    pub fn new(dir: &Path, proxy: Option<SocketAddr>) -> Result<Yt> {
        let http = client_builder(proxy).build()?;
        let rp = RustyPipe::builder()
            .storage_dir(dir)
            .timeout(Duration::from_secs(20))
            .build_with_client(client_builder(proxy))?;
        Ok(Yt { rp, http })
    }

    pub async fn search(&self, q: &str) -> Result<SearchAll> {
        guarded(async move {
            let qy = self.rp.query();
            let (main, tracks, albums, artists, playlists) = tokio::join!(
                qy.music_search_main(q),
                qy.music_search_tracks(q),
                qy.music_search_albums(q),
                qy.music_search_artists(q),
                qy.music_search_playlists(q, false),
            );
            let mut out = SearchAll::default();
            if let Ok(m) = main {
                out.corrected = m.corrected_query.clone();
                for it in m.items.items.iter().take(8) {
                    match it {
                        MusicItem::Track(t) => out.top.push(track_card(t)),
                        MusicItem::Album(a) => out.top.push(album_card(a)),
                        MusicItem::Artist(a) => out.top.push(artist_card(a)),
                        MusicItem::Playlist(p) => out.top.push(playlist_card(p)),
                        _ => {}
                    }
                }
            }
            let tracks = tracks?;
            out.tracks = tracks.items.items.iter().map(track).collect();
            if let Ok(a) = albums {
                out.albums = a.items.items.iter().map(album_card).collect();
            }
            if let Ok(a) = artists {
                out.artists = a.items.items.iter().map(artist_card).collect();
            }
            if let Ok(p) = playlists {
                out.playlists = p.items.items.iter().map(playlist_card).collect();
            }
            let key = |x: &str| {
                x.to_lowercase()
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .collect::<String>()
            };
            let qk = key(out.corrected.as_deref().unwrap_or(q));
            if let Some(i) = out
                .top
                .iter()
                .position(|c| c.kind == Kind::Artist && key(&c.title) == qk)
            {
                let c = out.top.remove(i);
                out.top.insert(0, c);
            } else if let Some(c) = out.artists.iter().find(|c| key(&c.title) == qk).cloned()
                && out
                    .top
                    .first()
                    .map(|t| t.kind != Kind::Track || !key(&t.title).contains(&qk))
                    .unwrap_or(true)
            {
                out.top.retain(|t| t.id != c.id);
                out.top.insert(0, c);
            }
            Ok(out)
        })
        .await
    }

    pub async fn search_songs(&self, q: &str) -> Result<Vec<Track>> {
        guarded(async move {
            let r = self.rp.query().music_search_tracks(q).await?;
            Ok(r.items.items.iter().map(track).collect())
        })
        .await
    }

    pub async fn search_videos(&self, q: &str) -> Result<Vec<Track>> {
        guarded(async move {
            let r = self.rp.query().music_search_videos(q).await?;
            Ok(r.items.items.iter().map(track).collect())
        })
        .await
    }

    pub async fn find_album(&self, artist: &str, title: &str) -> Result<Option<Card>> {
        guarded(async move {
            let r = self
                .rp
                .query()
                .music_search_albums(format!("{artist} {title}"))
                .await?;
            let norm = |x: &str| {
                let mut t = x.to_lowercase();
                for (o, c) in [('(', ')'), ('[', ']')] {
                    while let (Some(a), Some(b)) = (t.find(o), t.find(c)) {
                        if b <= a {
                            break;
                        }
                        t.replace_range(a..=b, "");
                    }
                }
                t.replace("the ", "")
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .collect::<String>()
            };
            let (tk, ak) = (norm(title), norm(artist));
            Ok(r.items
                .items
                .iter()
                .find(|a| norm(&a.name) == tk && a.artists.iter().any(|x| norm(&x.name) == ak))
                .map(album_card))
        })
        .await
    }

    pub async fn suggest(&self, q: &str) -> Vec<String> {
        guard(async move {
            match self.rp.query().music_search_suggestion(q).await {
                Ok(s) => s.terms.into_iter().take(6).collect(),
                Err(_) => Vec::new(),
            }
        })
        .await
    }

    pub async fn home(&self) -> Result<Vec<Shelf>> {
        guarded(async move {
            let qy = self.rp.query();
            let (charts, albums) = tokio::join!(qy.music_charts(None), qy.music_new_albums());
            let mut shelves = Vec::new();
            let mut err = None;
            match charts {
                Ok(c) => {
                    if !c.trending_tracks.is_empty() {
                        shelves.push(Shelf {
                            title: "Trending now".into(),
                            cards: vec![],
                            tracks: c.trending_tracks.iter().map(track).collect(),
                        });
                    }
                    if !c.top_tracks.is_empty() {
                        shelves.push(Shelf {
                            title: "Top songs".into(),
                            cards: vec![],
                            tracks: c.top_tracks.iter().map(track).collect(),
                        });
                    }
                    if !c.artists.is_empty() {
                        shelves.push(Shelf {
                            title: "Top artists".into(),
                            cards: c.artists.iter().map(artist_card).collect(),
                            tracks: vec![],
                        });
                    }
                    if !c.playlists.is_empty() {
                        shelves.push(Shelf {
                            title: "Charts".into(),
                            cards: c.playlists.iter().map(playlist_card).collect(),
                            tracks: vec![],
                        });
                    }
                }
                Err(e) => err = Some(e),
            }
            if let Ok(a) = albums
                && !a.is_empty()
            {
                shelves.insert(
                    shelves.len().min(1),
                    Shelf {
                        title: "New releases".into(),
                        cards: a.iter().map(album_card).collect(),
                        tracks: vec![],
                    },
                );
            }
            if shelves.is_empty() {
                return Err(err
                    .map(|e| anyhow!(e))
                    .unwrap_or_else(|| anyhow!("nothing to show")));
            }
            Ok(shelves)
        })
        .await
    }

    pub async fn album(&self, id: &str) -> Result<Collection> {
        guarded(async move {
            let a = self.rp.query().music_album(id).await?;
            let cover = best_thumb(&a.cover, 800);
            let names: Vec<&str> = a.artists.iter().map(|x| x.name.as_str()).collect();
            let mut sub = format!("{:?}", a.album_type);
            if !names.is_empty() {
                sub = format!("{sub} · {}", names.join(", "));
            }
            if let Some(y) = a.year {
                sub = format!("{sub} · {y}");
            }
            let total: u32 = a.tracks.iter().filter_map(|t| t.duration).sum();
            sub = format!(
                "{sub} · {} songs · {}",
                a.tracks.len(),
                crate::model::fmt_time(total)
            );
            let tracks = a
                .tracks
                .iter()
                .map(|t| {
                    let mut tr = track(t);
                    if tr.cover.is_empty() {
                        tr.cover = best_thumb(&a.cover, 544);
                    }
                    if tr.album.is_none() {
                        tr.album = Some((a.id.clone(), a.name.clone()));
                    }
                    if tr.artists.is_empty() {
                        tr.artists = artists(&a.artists);
                    }
                    tr
                })
                .collect();
            let mut shelves = Vec::new();
            if !a.variants.is_empty() {
                shelves.push(Shelf {
                    title: "Other versions".into(),
                    cards: a.variants.iter().map(album_card).collect(),
                    tracks: vec![],
                });
            }
            Ok(Collection {
                kind: Some(Kind::Album),
                id: a.id,
                title: a.name,
                subtitle: sub,
                description: a.description.map(|d| d.to_plaintext()).unwrap_or_default(),
                cover,
                tracks,
                shelves,
                more: None,
            })
        })
        .await
    }

    pub async fn artist(&self, id: &str) -> Result<Collection> {
        guarded(async move {
            let qy = self.rp.query();
            let a = match qy.music_artist(id, true).await {
                Ok(a) => a,
                Err(_) => qy.music_artist(id, false).await?,
            };
            let vids = match &a.videos_playlist_id {
                Some(v) => qy.music_playlist(v).await.ok(),
                None => None,
            };
            let mut albums: Vec<&AlbumItem> = a.albums.iter().collect();
            albums.sort_by_key(|x| std::cmp::Reverse(x.year));
            let full: Vec<Card> = albums
                .iter()
                .filter(|x| x.album_type == AlbumType::Album)
                .map(|x| release_card(x))
                .collect();
            let singles: Vec<Card> = albums
                .iter()
                .filter(|x| matches!(x.album_type, AlbumType::Single | AlbumType::Ep))
                .map(|x| release_card(x))
                .collect();
            let other: Vec<Card> = albums
                .iter()
                .filter(|x| {
                    !matches!(
                        x.album_type,
                        AlbumType::Album | AlbumType::Single | AlbumType::Ep
                    )
                })
                .map(|x| release_card(x))
                .collect();
            let mut shelves = Vec::new();
            let mut add = |title: &str, cards: Vec<Card>| {
                if !cards.is_empty() {
                    shelves.push(Shelf {
                        title: title.into(),
                        cards,
                        tracks: vec![],
                    });
                }
            };
            add("Albums", full);
            add("Singles & EPs", singles);
            add("More releases", other);
            if let Some(v) = vids {
                add(
                    "Videos",
                    v.tracks.items.iter().take(24).map(track_card).collect(),
                );
            }
            add(
                "Featured on",
                a.playlists.iter().map(playlist_card).collect(),
            );
            add(
                "Fans also like",
                a.similar_artists.iter().map(artist_card).collect(),
            );
            let mut sub = a
                .subscriber_count
                .map(|c| format!("{} subscribers", compact(c)))
                .unwrap_or_else(|| "Artist".into());
            if !a.albums.is_empty() {
                sub = format!("{sub} · {} releases", a.albums.len());
            }
            Ok(Collection {
                kind: Some(Kind::Artist),
                id: a.id,
                title: a.name,
                subtitle: sub,
                description: a.description.unwrap_or_default(),
                cover: best_thumb(&a.header_image, 1200),
                tracks: a.tracks.iter().map(track).collect(),
                shelves,
                more: a.tracks_playlist_id,
            })
        })
        .await
    }

    pub async fn genres(&self) -> Result<Vec<Genre>> {
        guarded(async move {
            let g = self.rp.query().music_genres().await?;
            Ok(g.into_iter()
                .map(|g| Genre {
                    id: g.id,
                    name: g.name,
                    mood: g.is_mood,
                    color: g.color,
                })
                .collect())
        })
        .await
    }

    pub async fn genre(&self, id: &str) -> Result<Collection> {
        guarded(async move {
            let g = self.rp.query().music_genre(id).await?;
            let shelves: Vec<Shelf> = g
                .sections
                .iter()
                .filter(|s| !s.playlists.is_empty())
                .map(|s| Shelf {
                    title: s.name.clone(),
                    cards: s.playlists.iter().map(playlist_card).collect(),
                    tracks: vec![],
                })
                .collect();
            let n: usize = shelves.iter().map(|s| s.cards.len()).sum();
            let cover = shelves
                .first()
                .and_then(|s| s.cards.first())
                .map(|c| c.cover.clone())
                .unwrap_or_default();
            Ok(Collection {
                kind: None,
                id: g.id,
                title: g.name,
                subtitle: format!("{n} playlists"),
                cover,
                shelves,
                ..Default::default()
            })
        })
        .await
    }

    pub async fn genre_artists(&self, id: &str) -> Result<Vec<(String, String)>> {
        guarded(async move {
            let qy = self.rp.query();
            let g = qy.music_genre(id).await?;
            let pids: Vec<String> = g
                .sections
                .iter()
                .flat_map(|s| s.playlists.iter().map(|p| p.id.clone()))
                .take(2)
                .collect();
            let mut order: Vec<(String, String)> = Vec::new();
            let mut count: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            for pid in pids {
                let Ok(p) = qy.music_playlist(&pid).await else {
                    continue;
                };
                for t in p.tracks.items.iter().take(40) {
                    let Some(a) = t.artists.first() else { continue };
                    let Some(aid) = a.id.clone() else { continue };
                    if a.name.to_lowercase().contains("various") {
                        continue;
                    }
                    let n = count.entry(aid.clone()).or_insert(0);
                    if *n == 0 {
                        order.push((aid, a.name.clone()));
                    }
                    *n += 1;
                }
                if !order.is_empty() {
                    break;
                }
            }
            order.sort_by_key(|(id, _)| std::cmp::Reverse(count[id]));
            order.truncate(6);
            Ok(order)
        })
        .await
    }

    pub async fn artist_avatar(&self, id: &str, name: &str) -> Result<Option<String>> {
        guarded(async move {
            let r = self.rp.query().music_search_artists(name).await?;
            let hit = r
                .items
                .items
                .iter()
                .find(|a| a.id == id)
                .or(r.items.items.first());
            Ok(hit
                .map(|a| best_thumb(&a.avatar, 160))
                .filter(|u| !u.is_empty()))
        })
        .await
    }

    pub async fn charts(&self, country: &str) -> Result<Collection> {
        guarded(async move {
            let c: Option<Country> = serde_json::from_str(&format!("\"{country}\"")).ok();
            let ch = self.rp.query().music_charts(c).await?;
            let mut shelves = Vec::new();
            if !ch.trending_tracks.is_empty() {
                shelves.push(Shelf {
                    title: "Trending".into(),
                    cards: ch.trending_tracks.iter().map(track_card).collect(),
                    tracks: vec![],
                });
            }
            if !ch.artists.is_empty() {
                shelves.push(Shelf {
                    title: "Top artists".into(),
                    cards: ch.artists.iter().map(artist_card).collect(),
                    tracks: vec![],
                });
            }
            if !ch.playlists.is_empty() {
                shelves.push(Shelf {
                    title: "Chart playlists".into(),
                    cards: ch.playlists.iter().map(playlist_card).collect(),
                    tracks: vec![],
                });
            }
            let mut tracks: Vec<Track> = ch.top_tracks.iter().map(track).collect();
            if tracks.is_empty() {
                let qy = self.rp.query();
                let top = ch.top_playlist_id.clone().or_else(|| {
                    let pick = |w: &str| {
                        ch.playlists.iter().find(|p| {
                            let n = p.name.to_lowercase();
                            n.contains(w) && !n.contains("trending")
                        })
                    };
                    pick("weekly").or_else(|| pick("")).map(|p| p.id.clone())
                });
                let trend = ch.trending_playlist_id.clone().or_else(|| {
                    ch.playlists
                        .iter()
                        .find(|p| p.name.to_lowercase().contains("trending"))
                        .map(|p| p.id.clone())
                });
                let fetch = |id: Option<String>| {
                    let qy = qy.clone();
                    async move {
                        match id {
                            Some(id) => qy
                                .music_playlist(&id)
                                .await
                                .ok()
                                .map(|p| p.tracks.items)
                                .unwrap_or_default(),
                            None => vec![],
                        }
                    }
                };
                let (a, b) = tokio::join!(fetch(top), fetch(trend));
                tracks = a.iter().map(track).collect();
                if !b.is_empty() && ch.trending_tracks.is_empty() {
                    shelves.insert(
                        0,
                        Shelf {
                            title: "Trending".into(),
                            cards: b.iter().map(track_card).collect(),
                            tracks: vec![],
                        },
                    );
                }
            }
            let cover = tracks.first().map(|t| t.cover.clone()).unwrap_or_default();
            let place = c
                .map(|c| c.name().to_string())
                .unwrap_or_else(|| "Global".into());
            Ok(Collection {
                kind: None,
                id: country.into(),
                title: "Charts".into(),
                subtitle: format!("{place} · Top {} this week", tracks.len()),
                cover,
                tracks,
                shelves,
                ..Default::default()
            })
        })
        .await
    }

    pub async fn playlist(&self, id: &str) -> Result<Collection> {
        guarded(async move {
            let mut p = self.rp.query().music_playlist(id).await?;
            let _ = p.tracks.extend_limit(self.rp.query(), 200).await;
            let mut sub = p
                .channel
                .as_ref()
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "Playlist".into());
            let n = p.track_count.unwrap_or(p.tracks.items.len() as u64);
            sub = format!("{sub} · {n} songs");
            let mut shelves = Vec::new();
            if !p.related_playlists.items.is_empty() {
                shelves.push(Shelf {
                    title: "Related playlists".into(),
                    cards: p
                        .related_playlists
                        .items
                        .iter()
                        .map(playlist_card)
                        .collect(),
                    tracks: vec![],
                });
            }
            Ok(Collection {
                kind: Some(Kind::Playlist),
                id: p.id,
                title: p.name,
                subtitle: sub,
                description: p.description.map(|d| d.to_plaintext()).unwrap_or_default(),
                cover: best_thumb(&p.thumbnail, 800),
                tracks: p.tracks.items.iter().map(track).collect(),
                shelves,
                more: None,
            })
        })
        .await
    }

    pub async fn radio(&self, id: &str) -> Result<Vec<Track>> {
        guarded(async move {
            let r = self.rp.query().music_radio_track(id).await?;
            Ok(r.items.iter().map(track).collect())
        })
        .await
    }

    pub async fn lyrics(&self, id: &str) -> Result<Option<String>> {
        guarded(async move {
            let d = self.rp.query().music_details(id).await?;
            let Some(lid) = d.lyrics_id else {
                return Ok(None);
            };
            let l = self.rp.query().music_lyrics(lid).await?;
            Ok(Some(if l.footer.is_empty() {
                l.body
            } else {
                format!("{}\n\n{}", l.body, l.footer)
            }))
        })
        .await
    }

    pub async fn details(&self, id: &str) -> Result<Track> {
        guarded(async move { Ok(track(&self.rp.query().music_details(id).await?.track)) }).await
    }

    pub async fn stream(&self, id: &str) -> Result<Stream> {
        let http = self.http.clone();
        let id_vr = id.to_string();
        let prefer_mp4 = ytdlp_bin().is_none();
        match android_vr_stream(&http, &id_vr, prefer_mp4).await {
            Ok(Some(st)) => {
                #[cfg(target_os = "android")]
                crate::android_log(&format!("stream ct=AndroidVr mime={} size={}", st.mime, st.size));
                return Ok(st);
            }
            Ok(None) => {
                #[cfg(target_os = "android")]
                crate::android_log("android_vr_stream returned None");
            }
            Err(e) => {
                #[cfg(target_os = "android")]
                crate::android_log(&format!("android_vr_stream err: {e}"));
            }
        }
        guarded(async move {
            let mut first: Option<anyhow::Error> = None;
            let clients: &[ClientType] = if cfg!(target_os = "android") && ytdlp_bin().is_some() {
                &[ClientType::Tv, ClientType::DesktopMusic, ClientType::Desktop, ClientType::Mobile]
            } else {
                &[ClientType::Tv, ClientType::DesktopMusic, ClientType::Desktop, ClientType::Mobile, ClientType::Ios]
            };
            for &ct in clients {
                match self.rp.query().player_from_client(id, ct).await {
                    Ok(p) => {
                        let best = p
                            .audio_streams
                            .iter()
                            .filter(|a| a.drm_systems.is_empty())
                            .max_by_key(|a| {
                                (
                                    a.track.as_ref().map(|t| t.is_default).unwrap_or(true),
                                    if prefer_mp4 { a.mime.contains("mp4") } else { true },
                                    a.bitrate,
                                )
                            });
                        if let Some(a) = best {
                            #[cfg(target_os = "android")]
                            crate::android_log(&format!("stream ct={ct:?} mime={} size={}", a.mime, a.size));
                            return Ok(Stream {
                                url: a.url.clone(),
                                mime: a.mime.clone(),
                                size: a.size,
                                loudness: a.loudness_db,
                                headers: vec![(
                                    "User-Agent".into(),
                                    self.rp.query().user_agent(ct).into_owned(),
                                )],
                                source: Source::Ios,
                                itag: a.itag,
                                ready: 0,
                            });
                        }
                    }
                    Err(e) => {
                        #[cfg(target_os = "android")]
                        crate::android_log(&format!("player_from_client {ct:?} err: {e}"));
                        if first.is_none() {
                            first = Some(anyhow!(e));
                        }
                    }
                }
            }
            Err(first.unwrap_or_else(|| anyhow!("no audio stream")))
        })
        .await
    }
}

async fn android_vr_stream(
    http: &reqwest::Client,
    id: &str,
    prefer_mp4: bool,
) -> Result<Option<Stream>> {
    const VR_UA: &str = "com.google.android.apps.youtube.vr.oculus/1.60.19 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip";
    let body = serde_json::json!({
        "videoId": id,
        "contentCheckOk": true,
        "racyCheckOk": true,
        "context": {
            "client": {
                "clientName": "ANDROID_VR",
                "clientVersion": "1.60.19",
                "deviceMake": "Oculus",
                "deviceModel": "Quest 3",
                "androidSdkVersion": 32,
                "osName": "Android",
                "osVersion": "12L",
                "hl": "en",
                "gl": "US"
            }
        }
    });
    let resp = http
        .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
        .header("User-Agent", VR_UA)
        .header("X-YouTube-Client-Name", "28")
        .header("X-YouTube-Client-Version", "1.60.19")
        .json(&body)
        .send()
        .await?;
    if !resp.status().is_success() {
        #[cfg(target_os = "android")]
        crate::android_log(&format!("android_vr http {}", resp.status()));
        return Ok(None);
    }
    let v: serde_json::Value = resp.json().await?;
    let Some(arr) = v["streamingData"]["adaptiveFormats"].as_array() else {
        #[cfg(target_os = "android")]
        crate::android_log(&format!(
            "android_vr no formats: status={} reason={}",
            v["playabilityStatus"]["status"],
            v["playabilityStatus"]["reason"]
        ));
        return Ok(None);
    };
    let best = arr
        .iter()
        .filter_map(|f| {
            let url = f["url"].as_str()?;
            let mime = f["mimeType"].as_str()?;
            if !mime.starts_with("audio/") {
                return None;
            }
            let bitrate = f["bitrate"].as_u64().unwrap_or(0);
            let size = f["contentLength"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let itag = f["itag"].as_u64().unwrap_or(0) as u32;
            let loudness = f["loudnessDb"].as_f64().map(|x| x as f32);
            Some((url, mime, bitrate, size, itag, loudness))
        })
        .max_by_key(|(_, mime, bitrate, _, _, _)| {
            (if prefer_mp4 { mime.contains("mp4") } else { true }, *bitrate)
        });
    Ok(best.map(|(url, mime, _, size, itag, loudness)| Stream {
        url: url.to_string(),
        mime: mime.to_string(),
        size,
        loudness,
        headers: vec![("User-Agent".into(), VR_UA.to_string())],
        source: Source::Ios,
        itag,
        ready: 0,
    }))
}

async fn guard<T: Default>(f: impl std::future::Future<Output = T>) -> T {
    use futures_util::FutureExt;
    std::panic::AssertUnwindSafe(f)
        .catch_unwind()
        .await
        .unwrap_or_default()
}

pub(crate) async fn guarded<T>(f: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    use futures_util::FutureExt;
    std::panic::AssertUnwindSafe(f)
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(anyhow!("couldn't reach YouTube Music")))
}
