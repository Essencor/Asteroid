use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

pub const PORT: u16 = 43821;
pub const REDIRECT: &str = "http://127.0.0.1:43821/callback";
pub const DASHBOARD: &str = "https://developer.spotify.com/dashboard";

const ACCOUNTS: &str = "https://accounts.spotify.com";
const API: &str = "https://api.spotify.com/v1";
const SCOPES: &str = "playlist-read-private playlist-read-collaborative user-library-read";
pub const EMBED_LIMIT: usize = 100;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub duration: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Songs {
    pub name: String,
    pub tracks: Vec<Wanted>,
    pub partial: bool,
}

#[derive(Clone, Debug)]
pub struct Remote {
    pub id: String,
    pub name: String,
    pub owner: String,
    pub count: Option<u64>,
}

pub fn valid_client_id(id: &str) -> bool {
    id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn builtin_id() -> Option<String> {
    option_env!("KORIMAKO_SPOTIFY_ID")
        .filter(|i| valid_client_id(i))
        .map(str::to_string)
}

pub fn playlist_id(link: &str) -> Option<String> {
    let link = link.trim();
    let rest = if let Some(r) = link.strip_prefix("spotify:") {
        r.rsplit_once("playlist:")?.1
    } else {
        let r = link
            .strip_prefix("https://")
            .or_else(|| link.strip_prefix("http://"))
            .unwrap_or(link);
        let path = r.strip_prefix("open.spotify.com/")?;
        let path = path.split(['?', '#']).next()?;
        let mut parts = path.split('/');
        parts.find(|p| *p == "playlist")?;
        parts.next()?
    };
    (rest.len() == 22 && rest.chars().all(|c| c.is_ascii_alphanumeric())).then(|| rest.to_string())
}

fn parse_embed(html: &str) -> Result<Songs> {
    let json = html
        .split_once("id=\"__NEXT_DATA__\"")
        .and_then(|(_, r)| r.split_once('>'))
        .and_then(|(_, r)| r.split_once("</script>"))
        .ok_or_else(|| anyhow!("couldn't read that Spotify page"))?
        .0;
    let v: Value = serde_json::from_str(json)?;
    let e = &v["props"]["pageProps"]["state"]["data"]["entity"];
    let list = e["trackList"].as_array().ok_or_else(|| {
        anyhow!("that playlist is private or doesn't exist. Log in to Spotify to import it")
    })?;
    let tracks: Vec<Wanted> = list
        .iter()
        .filter(|t| t["entityType"].as_str().is_none_or(|k| k == "track"))
        .filter_map(|t| {
            let title = t["title"].as_str().filter(|s| !s.is_empty())?;
            Some(Wanted {
                title: title.to_string(),
                artists: t["subtitle"]
                    .as_str()
                    .unwrap_or_default()
                    .split(",\u{a0}")
                    .filter(|a| !a.is_empty())
                    .map(str::to_string)
                    .collect(),
                album: String::new(),
                duration: (t["duration"].as_u64().unwrap_or(0) / 1000) as u32,
            })
        })
        .collect();
    Ok(Songs {
        name: e["name"].as_str().unwrap_or("Spotify playlist").to_string(),
        partial: list.len() >= EMBED_LIMIT,
        tracks,
    })
}

pub async fn public_playlist(http: &reqwest::Client, id: &str) -> Result<Songs> {
    let r = http
        .get(format!("https://open.spotify.com/embed/playlist/{id}"))
        .header("User-Agent", "Mozilla/5.0")
        .send()
        .await?;
    if !r.status().is_success() {
        bail!("Spotify answered {}", r.status());
    }
    parse_embed(&r.text().await?)
}

fn csv_rows(text: &str, sep: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c != '"' {
                cell.push(c);
            } else if chars.peek() == Some(&'"') {
                cell.push('"');
                chars.next();
            } else {
                quoted = false;
            }
        } else if c == '"' && cell.is_empty() {
            quoted = true;
        } else if c == sep {
            row.push(std::mem::take(&mut cell));
        } else if c == '\n' {
            row.push(std::mem::take(&mut cell));
            rows.push(std::mem::take(&mut row));
        } else if c != '\r' {
            cell.push(c);
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    rows
}

pub fn parse_csv(text: &str) -> Result<Vec<Wanted>> {
    let text = text.trim_start_matches('\u{feff}');
    let head = text.lines().next().unwrap_or_default();
    let sep = if head.contains(';') && !head.contains(',') {
        ';'
    } else {
        ','
    };
    let mut rows = csv_rows(text, sep).into_iter();
    let header: Vec<String> = rows
        .next()
        .ok_or_else(|| anyhow!("that file is empty"))?
        .iter()
        .map(|h| h.trim().to_lowercase())
        .collect();
    let col = |names: &[&str]| {
        names
            .iter()
            .find_map(|n| header.iter().position(|h| h == n))
    };
    let (Some(title), Some(artist)) = (
        col(&["track name", "title", "name", "song"]),
        col(&["artist name(s)", "artist name", "artists", "artist"]),
    ) else {
        bail!("that CSV needs track name and artist name columns");
    };
    let album = col(&["album name", "album"]);
    let ms = col(&["duration (ms)", "track duration (ms)", "duration_ms"]);
    Ok(rows
        .filter_map(|r| {
            let get = |i: usize| r.get(i).map(|s| s.trim()).unwrap_or_default();
            let t = get(title);
            if t.is_empty() {
                return None;
            }
            let a = get(artist);
            let split = if a.contains(';') { ';' } else { ',' };
            Some(Wanted {
                title: t.to_string(),
                artists: a
                    .split(split)
                    .map(str::trim)
                    .filter(|a| !a.is_empty())
                    .map(str::to_string)
                    .collect(),
                album: album.map(get).unwrap_or_default().to_string(),
                duration: ms
                    .and_then(|i| get(i).parse::<u64>().ok())
                    .map(|v| (v / 1000) as u32)
                    .unwrap_or(0),
            })
        })
        .collect())
}

#[derive(Clone, Serialize, Deserialize)]
struct Tokens {
    client_id: String,
    access: String,
    refresh: String,
    expires: u64,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random() -> Result<String> {
    let mut b = [0u8; 48];
    getrandom::fill(&mut b).map_err(|e| anyhow!("no random numbers: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(b))
}

fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub struct Login {
    pub url: String,
    listener: TcpListener,
    client_id: String,
    verifier: String,
    state: String,
}

impl Login {
    pub async fn start(client_id: &str) -> Result<Login> {
        if !valid_client_id(client_id) {
            bail!("a Spotify client ID is 32 letters and numbers");
        }
        let listener = TcpListener::bind(("127.0.0.1", PORT))
            .await
            .map_err(|e| anyhow!("couldn't listen on port {PORT}: {e}"))?;
        let verifier = random()?;
        let state = random()?;
        let url = reqwest::Url::parse_with_params(
            &format!("{ACCOUNTS}/authorize"),
            [
                ("client_id", client_id),
                ("response_type", "code"),
                ("redirect_uri", REDIRECT),
                ("scope", SCOPES),
                ("state", &state),
                ("code_challenge_method", "S256"),
                ("code_challenge", &challenge(&verifier)),
            ],
        )?
        .to_string();
        Ok(Login {
            url,
            listener,
            client_id: client_id.to_string(),
            verifier,
            state,
        })
    }

    async fn code(&self) -> Result<String> {
        loop {
            let (mut s, _) = self.listener.accept().await?;
            let Ok(Ok(path)) = tokio::time::timeout(Duration::from_secs(5), request(&mut s)).await
            else {
                continue;
            };
            let Some(answer) = callback(&path, &self.state) else {
                let _ = respond(&mut s, "404 Not Found", "").await;
                continue;
            };
            let page = if answer.is_ok() {
                "You're logged in. Close this tab and go back to Asteroid."
            } else {
                "Spotify login didn't finish. Go back to Asteroid and try again."
            };
            let _ = respond(&mut s, "200 OK", page).await;
            return answer;
        }
    }
}

async fn request(s: &mut TcpStream) -> Result<String> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16384 {
        let n = s.read(&mut b).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&b[..n]);
    }
    let head = String::from_utf8_lossy(&buf);
    let mut first = head.lines().next().unwrap_or_default().split_whitespace();
    match (first.next(), first.next()) {
        (Some("GET"), Some(p)) => Ok(p.to_string()),
        _ => bail!("not a request"),
    }
}

async fn respond(s: &mut TcpStream, code: &str, msg: &str) -> Result<()> {
    s.write_all(format!("HTTP/1.1 {code}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{msg}", msg.len()).as_bytes()).await?;
    s.shutdown().await?;
    Ok(())
}

fn callback(path: &str, state: &str) -> Option<Result<String>> {
    let url = reqwest::Url::parse(&format!("http://127.0.0.1{path}")).ok()?;
    if url.path() != "/callback" {
        return None;
    }
    let get = |k: &str| {
        url.query_pairs()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.into_owned())
    };
    if get("state").as_deref() != Some(state) {
        return None;
    }
    Some(match get("code") {
        Some(c) => Ok(c),
        None => Err(anyhow!(
            "Spotify said {}",
            get("error").unwrap_or_else(|| "no".into())
        )),
    })
}

pub struct Spotify {
    file: PathBuf,
    tokens: Mutex<Option<Tokens>>,
}

impl Spotify {
    pub fn new(data: &Path) -> Spotify {
        let file = data.join("spotify.json");
        let tokens = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        Spotify {
            file,
            tokens: Mutex::new(tokens),
        }
    }

    pub async fn logged_in(&self) -> bool {
        self.tokens.lock().await.is_some()
    }

    pub async fn logout(&self) {
        let mut t = self.tokens.lock().await;
        *t = None;
        let _ = std::fs::remove_file(&self.file);
    }

    fn save(&self, t: &Tokens) -> Result<()> {
        crate::secret::write(&self.file, &serde_json::to_vec(t)?)
    }

    pub async fn finish(&self, http: &reqwest::Client, login: Login) -> Result<()> {
        let code = tokio::time::timeout(Duration::from_secs(300), login.code())
            .await
            .map_err(|_| anyhow!("Spotify login timed out"))??;
        let form = [
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", REDIRECT),
            ("client_id", &login.client_id),
            ("code_verifier", &login.verifier),
        ];
        let v = token_request(http, &form).await?;
        let t = tokens_from(&v, &login.client_id, None)?;
        let mut slot = self.tokens.lock().await;
        self.save(&t)?;
        *slot = Some(t);
        Ok(())
    }

    async fn access(&self, http: &reqwest::Client, force: bool) -> Result<String> {
        let mut slot = self.tokens.lock().await;
        let t = slot
            .clone()
            .ok_or_else(|| anyhow!("you're not logged in to Spotify"))?;
        if !force && t.expires > now() + 60 {
            return Ok(t.access);
        }
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", t.refresh.as_str()),
            ("client_id", t.client_id.as_str()),
        ];
        let v = match token_request(http, &form).await {
            Ok(v) => v,
            Err(e) => {
                if e.to_string().contains("invalid_grant") {
                    *slot = None;
                    let _ = std::fs::remove_file(&self.file);
                    bail!("your Spotify login expired. Log in again");
                }
                return Err(e);
            }
        };
        let n = tokens_from(&v, &t.client_id, Some(&t.refresh))?;
        self.save(&n)?;
        let access = n.access.clone();
        *slot = Some(n);
        Ok(access)
    }

    async fn get(&self, http: &reqwest::Client, url: &str) -> Result<Value> {
        let mut refreshed = false;
        let mut waits = 0;
        loop {
            let token = self.access(http, false).await?;
            let r = http.get(url).bearer_auth(&token).send().await?;
            let code = r.status().as_u16();
            if code == 401 && !refreshed {
                refreshed = true;
                self.access(http, true).await?;
                continue;
            }
            let retry = r
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok());
            if r.status().is_success() {
                return Ok(r.json().await?);
            }
            let body = r.text().await.unwrap_or_default();
            if code == 429 && !body.contains("QUOTA_EXCEEDED") {
                let secs = retry.unwrap_or(2);
                if waits < 5 && secs <= 60 {
                    waits += 1;
                    tokio::time::sleep(Duration::from_secs(secs.max(1))).await;
                    continue;
                }
            }
            return Err(ApiError { code, body }.into());
        }
    }

    async fn pages(&self, http: &reqwest::Client, first: &str) -> Result<Vec<Value>> {
        let mut url = format!("{API}{first}");
        let mut out = Vec::new();
        loop {
            let mut v = self.get(http, &url).await?;
            if let Value::Array(items) = v["items"].take() {
                out.extend(items);
            }
            match v["next"].as_str() {
                Some(n) if n.starts_with("https://api.spotify.com/") => url = n.to_string(),
                _ => return Ok(out),
            }
        }
    }

    pub async fn playlists(&self, http: &reqwest::Client) -> Result<Vec<Remote>> {
        let items = self.pages(http, "/me/playlists?limit=50").await?;
        Ok(items.iter().filter_map(remote).collect())
    }

    pub async fn liked(&self, http: &reqwest::Client) -> Result<Vec<Wanted>> {
        let items = self.pages(http, "/me/tracks?limit=50").await?;
        Ok(items.iter().filter_map(wanted).collect())
    }

    pub async fn playlist(&self, http: &reqwest::Client, id: &str, name: &str) -> Result<Songs> {
        match self
            .pages(http, &format!("/playlists/{id}/items?limit=50"))
            .await
        {
            Ok(items) => Ok(Songs {
                name: name.to_string(),
                tracks: items.iter().filter_map(wanted).collect(),
                partial: false,
            }),
            Err(e)
                if e.downcast_ref::<ApiError>()
                    .is_some_and(|a| a.code == 403 || a.code == 404) =>
            {
                public_playlist(http, id).await.map_err(|_| {
                    anyhow!(
                        "Spotify only shares playlists you own or collaborate on, and this one has no public page"
                    )
                })
            }
            Err(e) => Err(e),
        }
    }
}

#[derive(Debug)]
struct ApiError {
    code: u16,
    body: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.body.contains("QUOTA_EXCEEDED") {
            write!(f, "your Spotify app used up its quota, try again later")
        } else if self.code == 403 {
            write!(
                f,
                "Spotify refused. Check that your account is added to the app's users and that the app owner has Premium"
            )
        } else {
            write!(f, "Spotify answered {}", self.code)
        }
    }
}

impl std::error::Error for ApiError {}

async fn token_request(http: &reqwest::Client, form: &[(&str, &str)]) -> Result<Value> {
    let r = http
        .post(format!("{ACCOUNTS}/api/token"))
        .form(form)
        .send()
        .await?;
    let code = r.status();
    let v: Value = r.json().await.unwrap_or_default();
    if !code.is_success() {
        bail!(
            "Spotify login failed: {}",
            v["error"].as_str().unwrap_or(code.as_str())
        );
    }
    Ok(v)
}

fn tokens_from(v: &Value, client_id: &str, old_refresh: Option<&str>) -> Result<Tokens> {
    let access = v["access_token"]
        .as_str()
        .ok_or_else(|| anyhow!("Spotify sent no token"))?;
    let refresh = v["refresh_token"]
        .as_str()
        .or(old_refresh)
        .ok_or_else(|| anyhow!("Spotify sent no refresh token"))?;
    Ok(Tokens {
        client_id: client_id.to_string(),
        access: access.to_string(),
        refresh: refresh.to_string(),
        expires: now() + v["expires_in"].as_u64().unwrap_or(3600),
    })
}

fn remote(p: &Value) -> Option<Remote> {
    Some(Remote {
        id: p["id"].as_str()?.to_string(),
        name: p["name"].as_str().unwrap_or("Spotify playlist").to_string(),
        owner: p["owner"]["display_name"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        count: p["items"]["total"]
            .as_u64()
            .or(p["tracks"]["total"].as_u64()),
    })
}

fn wanted(entry: &Value) -> Option<Wanted> {
    let t = [&entry["item"], &entry["track"]]
        .into_iter()
        .find(|t| t.is_object())?;
    if t["type"].as_str().is_some_and(|k| k != "track") {
        return None;
    }
    let title = t["name"].as_str().filter(|s| !s.is_empty())?;
    Some(Wanted {
        title: title.to_string(),
        artists: t["artists"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|a| a["name"].as_str())
                    .filter(|n| !n.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        album: t["album"]["name"].as_str().unwrap_or_default().to_string(),
        duration: (t["duration_ms"].as_u64().unwrap_or(0) / 1000) as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_playlist_links() {
        let id = "37i9dQZF1DXcBWIGoYBM5M";
        for link in [
            format!("https://open.spotify.com/playlist/{id}"),
            format!("https://open.spotify.com/playlist/{id}?si=abc123"),
            format!("https://open.spotify.com/intl-de/playlist/{id}/"),
            format!("open.spotify.com/user/someone/playlist/{id}"),
            format!("spotify:playlist:{id}"),
            format!("spotify:user:someone:playlist:{id}"),
        ] {
            assert_eq!(playlist_id(&link).as_deref(), Some(id), "{link}");
        }
        for link in [
            "https://open.spotify.com/album/37i9dQZF1DXcBWIGoYBM5M",
            "https://evil.example/playlist/37i9dQZF1DXcBWIGoYBM5M",
            "https://open.spotify.com/playlist/../../x",
            "~/Music/list.csv",
        ] {
            assert_eq!(playlist_id(link), None, "{link}");
        }
    }

    #[test]
    fn reads_the_embed_page() {
        let data = json!({"props":{"pageProps":{"state":{"data":{"entity":{
        "name": "Mix",
        "trackList": [
            {"title": "One", "subtitle": "A,\u{a0}Tyler, The Creator", "duration": 178822, "entityType": "track"},
            {"title": "Talk", "subtitle": "Pod", "duration": 1000, "entityType": "episode"},
        ]}}}}}});
        let html =
            format!("<script id=\"__NEXT_DATA__\" type=\"application/json\">{data}</script>");
        let s = parse_embed(&html).unwrap();
        assert_eq!(s.name, "Mix");
        assert!(!s.partial);
        assert_eq!(s.tracks.len(), 1);
        assert_eq!(s.tracks[0].artists, ["A", "Tyler, The Creator"]);
        assert_eq!(s.tracks[0].duration, 178);
        assert!(parse_embed("<html></html>").is_err());
    }

    #[test]
    fn reads_exportify_csv() {
        let csv = "\u{feff}\"Track URI\",\"Track Name\",\"Album Name\",\"Artist Name(s)\",\"Duration (ms)\"\r\n\
            \"u\",\"Say \"\"Hi\"\", Bye\",\"Al\",\"A;B\",\"61000\"\r\n\
            \"u\",\"Two\nLines\",\"\",\"C, D\",\"\"\r\n\r\n";
        let t = parse_csv(csv).unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].title, "Say \"Hi\", Bye");
        assert_eq!(t[0].artists, ["A", "B"]);
        assert_eq!(t[0].duration, 61);
        assert_eq!(t[1].title, "Two\nLines");
        assert_eq!(t[1].artists, ["C", "D"]);
        assert!(parse_csv("a,b\n1,2\n").is_err());
        assert!(parse_csv("").is_err());
    }

    #[test]
    fn reads_api_entries() {
        let track = json!({"type":"track","name":"S","duration_ms":2000,"artists":[{"name":"A"}],"album":{"name":"L"}});
        for e in [
            json!({ "item": track }),
            json!({ "track": track }),
            json!({"item": track, "track": true}),
        ] {
            assert_eq!(wanted(&e).unwrap().album, "L");
        }
        assert!(wanted(&json!({"item": {"type":"episode","name":"E"}})).is_none());
        assert!(wanted(&json!({ "item": null })).is_none());
        let p = remote(&json!({"id":"x","name":"N","items":{"total":3}})).unwrap();
        assert_eq!(p.count, Some(3));
        assert_eq!(remote(&json!({"id":"x"})).unwrap().count, None);
    }

    #[test]
    fn makes_a_pkce_challenge() {
        assert_eq!(
            challenge("korimako-test-verifier-0123456789-abcdefghijklmnop"),
            "Xav628hM2E9G2xjLdKoayOcg16mLifnqR215Tdy8XPY"
        );
        let v = random().unwrap();
        assert!((43..=128).contains(&v.len()));
        assert_ne!(v, random().unwrap());
    }

    #[test]
    fn checks_the_callback() {
        assert_eq!(
            callback("/callback?code=abc&state=s", "s")
                .unwrap()
                .unwrap(),
            "abc"
        );
        assert!(
            callback("/callback?error=access_denied&state=s", "s")
                .unwrap()
                .is_err()
        );
        assert!(callback("/callback?code=abc&state=wrong", "s").is_none());
        assert!(callback("/favicon.ico", "s").is_none());
    }

    #[tokio::test]
    async fn listener_ignores_strangers_and_returns_the_code() {
        let login = Login::start(&"a".repeat(32)).await.unwrap();
        let state = login.state.clone();
        let browser = tokio::spawn(async move {
            for path in [
                "/callback?code=bad&state=x".to_string(),
                format!("/callback?code=good&state={state}"),
            ] {
                let mut s = TcpStream::connect(("127.0.0.1", PORT)).await.unwrap();
                s.write_all(format!("GET {path} HTTP/1.1\r\n\r\n").as_bytes())
                    .await
                    .unwrap();
                let mut out = String::new();
                s.read_to_string(&mut out).await.unwrap();
            }
        });
        assert_eq!(login.code().await.unwrap(), "good");
        browser.await.unwrap();
    }
}
