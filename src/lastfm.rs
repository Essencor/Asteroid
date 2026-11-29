use std::collections::BTreeMap;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const API: &str = "https://ws.audioscrobbler.com/2.0/";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keys {
    pub key: String,
    pub secret: String,
}

impl Keys {
    pub fn parse(raw: &str) -> Option<Keys> {
        let (k, s) = raw.trim().split_once(':')?;
        let ok = |x: &str| x.len() == 32 && x.chars().all(|c| c.is_ascii_hexdigit());
        (ok(k) && ok(s)).then(|| Keys {
            key: k.to_string(),
            secret: s.to_string(),
        })
    }

    pub fn builtin() -> Option<Keys> {
        Keys::parse(&format!(
            "{}:{}",
            option_env!("KORIMAKO_LASTFM_KEY")?,
            option_env!("KORIMAKO_LASTFM_SECRET")?
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub name: String,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scrobble {
    pub artist: String,
    pub track: String,
    pub album: String,
    pub duration: u32,
    pub ts: i64,
}

#[derive(Debug)]
pub enum Fail {
    Auth,
    Retry(String),
    Drop(String),
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Auth => write!(f, "Last.fm signed you out"),
            Fail::Retry(m) | Fail::Drop(m) => write!(f, "{m}"),
        }
    }
}

pub fn sign(params: &BTreeMap<String, String>, secret: &str) -> String {
    let mut s = String::new();
    for (k, v) in params {
        if k != "format" && k != "callback" {
            s.push_str(k);
            s.push_str(v);
        }
    }
    s.push_str(secret);
    format!("{:x}", md5::compute(s.as_bytes()))
}

async fn call(
    http: &reqwest::Client,
    keys: &Keys,
    method: &str,
    extra: Vec<(String, String)>,
    post: bool,
) -> std::result::Result<Value, Fail> {
    let mut p: BTreeMap<String, String> = extra.into_iter().collect();
    p.insert("method".into(), method.into());
    p.insert("api_key".into(), keys.key.clone());
    let sig = sign(&p, &keys.secret);
    p.insert("api_sig".into(), sig);
    p.insert("format".into(), "json".into());
    let req = if post {
        http.post(API).form(&p)
    } else {
        http.get(API).query(&p)
    };
    let r = req
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| Fail::Retry(e.to_string()))?;
    let code = r.status();
    let v: Value = r
        .json()
        .await
        .map_err(|_| Fail::Retry(format!("Last.fm answered {code}")))?;
    if let Some(e) = v["error"].as_i64() {
        let msg = v["message"].as_str().unwrap_or("Last.fm error").to_string();
        return Err(match e {
            4 | 9 | 14 | 15 => Fail::Auth,
            8 | 11 | 16 | 29 => Fail::Retry(msg),
            _ => Fail::Drop(msg),
        });
    }
    if !code.is_success() {
        return Err(Fail::Retry(format!("Last.fm answered {code}")));
    }
    Ok(v)
}

pub async fn token(http: &reqwest::Client, keys: &Keys) -> Result<String> {
    let v = call(http, keys, "auth.getToken", vec![], false)
        .await
        .map_err(|e| anyhow!("{e}"))?;
    v["token"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| anyhow!("Last.fm sent no token"))
}

pub fn auth_url(keys: &Keys, token: &str) -> String {
    format!(
        "https://www.last.fm/api/auth/?api_key={}&token={}",
        keys.key, token
    )
}

pub async fn session(http: &reqwest::Client, keys: &Keys, token: &str) -> Result<Option<Session>> {
    match call(
        http,
        keys,
        "auth.getSession",
        vec![("token".into(), token.into())],
        false,
    )
    .await
    {
        Ok(v) => {
            let s = &v["session"];
            match (s["name"].as_str(), s["key"].as_str()) {
                (Some(n), Some(k)) => Ok(Some(Session {
                    name: n.into(),
                    key: k.into(),
                })),
                _ => bail!("Last.fm sent no session"),
            }
        }
        Err(Fail::Auth) => Ok(None),
        Err(e) => bail!("{e}"),
    }
}

fn track_params(s: &Scrobble, i: Option<usize>) -> Vec<(String, String)> {
    let k = |n: &str| match i {
        Some(i) => format!("{n}[{i}]"),
        None => n.to_string(),
    };
    let mut v = vec![
        (k("artist"), s.artist.clone()),
        (k("track"), s.track.clone()),
    ];
    if !s.album.is_empty() {
        v.push((k("album"), s.album.clone()));
    }
    if s.duration > 0 {
        v.push((k("duration"), s.duration.to_string()));
    }
    if i.is_some() {
        v.push((k("timestamp"), s.ts.to_string()));
    }
    v
}

pub async fn now_playing(
    http: &reqwest::Client,
    keys: &Keys,
    sk: &str,
    s: &Scrobble,
) -> std::result::Result<(), Fail> {
    let mut p = track_params(s, None);
    p.push(("sk".into(), sk.into()));
    call(http, keys, "track.updateNowPlaying", p, true)
        .await
        .map(|_| ())
}

pub async fn scrobble(
    http: &reqwest::Client,
    keys: &Keys,
    sk: &str,
    batch: &[Scrobble],
) -> std::result::Result<(), Fail> {
    let mut p: Vec<(String, String)> = batch
        .iter()
        .take(50)
        .enumerate()
        .flat_map(|(i, s)| track_params(s, Some(i)))
        .collect();
    p.push(("sk".into(), sk.into()));
    call(http, keys, "track.scrobble", p, true)
        .await
        .map(|_| ())
}

pub fn should_scrobble(duration: f64, listened: f64) -> bool {
    duration > 30.0 && listened >= (duration / 2.0).min(240.0)
}

pub fn clean_title(t: &str) -> String {
    const JUNK: [&str; 14] = [
        "official music video",
        "official video",
        "official audio",
        "official lyric video",
        "lyric video",
        "lyrics video",
        "official visualizer",
        "visualizer",
        "visualiser",
        "lyrics",
        "audio",
        "hd",
        "4k",
        "music video",
    ];
    let mut out = t.to_string();
    loop {
        let lower = out.to_lowercase();
        let mut cut = None;
        for (o, c) in [('(', ')'), ('[', ']')] {
            let mut from = 0;
            while let Some(a) = lower[from..].find(o).map(|x| x + from) {
                let Some(b) = lower[a..].find(c).map(|x| x + a) else {
                    break;
                };
                let inner = lower[a + 1..b].trim();
                if JUNK.contains(&inner) {
                    cut = Some((a, b));
                    break;
                }
                from = b + 1;
            }
            if cut.is_some() {
                break;
            }
        }
        match cut {
            Some((a, b)) => out.replace_range(a..=b, ""),
            None => break,
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_matches_lastfm_spec() {
        let mut p = BTreeMap::new();
        p.insert("method".to_string(), "auth.getSession".to_string());
        p.insert("api_key".to_string(), "abc".to_string());
        p.insert("token".to_string(), "tok".to_string());
        p.insert("format".to_string(), "json".to_string());
        assert_eq!(
            sign(&p, "sec"),
            format!(
                "{:x}",
                md5::compute("api_keyabcmethodauth.getSessiontokentoksec")
            )
        );
    }

    #[test]
    fn scrobble_threshold() {
        assert!(!should_scrobble(25.0, 25.0));
        assert!(!should_scrobble(200.0, 99.0));
        assert!(should_scrobble(200.0, 100.0));
        assert!(should_scrobble(900.0, 240.0));
        assert!(!should_scrobble(900.0, 239.0));
    }

    #[test]
    fn titles_lose_video_junk() {
        assert_eq!(
            clean_title("Blinding Lights (Official Video)"),
            "Blinding Lights"
        );
        assert_eq!(clean_title("Song [Official Music Video] (Lyrics)"), "Song");
        assert_eq!(clean_title("Song (feat. Someone)"), "Song (feat. Someone)");
        assert_eq!(clean_title("Halo (Live)"), "Halo (Live)");
    }

    #[test]
    fn keys_need_32_hex() {
        assert!(
            Keys::parse("0123456789abcdef0123456789abcdef:0123456789abcdef0123456789abcdef")
                .is_some()
        );
        assert!(Keys::parse("short:short").is_none());
    }
}
