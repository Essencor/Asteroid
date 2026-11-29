use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::watch;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Activity {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub link: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Want {
    pub enabled: bool,
    pub client_id: String,
    pub activity: Option<Activity>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Off,
    NoDiscord,
    Connected,
    BadId,
}

pub fn builtin_id() -> Option<String> {
    Some(option_env!("KORIMAKO_DISCORD_ID").unwrap_or("1576363398218785061"))
        .filter(|s| valid_id(s))
        .map(str::to_string)
}

pub fn valid_id(s: &str) -> bool {
    (15..=21).contains(&s.len()) && s.chars().all(|c| c.is_ascii_digit())
}

#[cfg(unix)]
type Sock = tokio::net::UnixStream;
#[cfg(windows)]
type Sock = tokio::net::windows::named_pipe::NamedPipeClient;

#[cfg(windows)]
fn sockets() -> Vec<PathBuf> {
    (0..10)
        .map(|i| PathBuf::from(format!(r"\\.\pipe\discord-ipc-{i}")))
        .collect()
}

#[cfg(unix)]
async fn open(p: &std::path::Path) -> std::io::Result<Sock> {
    Sock::connect(p).await
}

#[cfg(windows)]
async fn open(p: &std::path::Path) -> std::io::Result<Sock> {
    tokio::net::windows::named_pipe::ClientOptions::new().open(p)
}

#[cfg(unix)]
fn sockets() -> Vec<PathBuf> {
    let mut bases: Vec<PathBuf> = Vec::new();
    if let Some(r) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
        bases.push(r.clone());
        for sub in [
            "app/com.discordapp.Discord",
            "app/com.discordapp.DiscordCanary",
            "app/dev.vencord.Vesktop",
            ".flatpak/dev.vencord.Vesktop/xdg-run",
            ".flatpak/com.discordapp.Discord/xdg-run",
            "snap.discord",
            "snap.discord-canary",
        ] {
            bases.push(r.join(sub));
        }
    }
    for v in ["TMPDIR", "TMP", "TEMP"] {
        if let Some(t) = std::env::var_os(v) {
            bases.push(PathBuf::from(t));
        }
    }
    bases.push(PathBuf::from("/tmp"));
    let mut out = Vec::new();
    for b in bases {
        for i in 0..10 {
            let p = b.join(format!("discord-ipc-{i}"));
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

async fn write_frame<S: AsyncWrite + Unpin>(s: &mut S, op: u32, v: &Value) -> Result<()> {
    let body = serde_json::to_vec(v)?;
    let mut buf = Vec::with_capacity(8 + body.len());
    buf.extend_from_slice(&op.to_le_bytes());
    buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
    buf.extend_from_slice(&body);
    s.write_all(&buf).await?;
    Ok(())
}

async fn read_frame<S: AsyncRead + Unpin>(s: &mut S) -> Result<(u32, Value)> {
    let mut h = [0u8; 8];
    s.read_exact(&mut h).await?;
    let op = u32::from_le_bytes([h[0], h[1], h[2], h[3]]);
    let len = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as usize;
    if len > 1 << 20 {
        bail!("frame too large");
    }
    let mut body = vec![0u8; len];
    s.read_exact(&mut body).await?;
    Ok((op, serde_json::from_slice(&body).unwrap_or(Value::Null)))
}

async fn connect(client_id: &str) -> Result<Sock> {
    for p in sockets() {
        let Ok(Ok(mut s)) = tokio::time::timeout(Duration::from_secs(2), open(&p)).await else {
            continue;
        };
        write_frame(&mut s, 0, &json!({ "v": 1, "client_id": client_id })).await?;
        let (op, v) = tokio::time::timeout(Duration::from_secs(5), read_frame(&mut s)).await??;
        if op == 2 || v["evt"] == "ERROR" {
            let code = v["code"]
                .as_i64()
                .or(v["data"]["code"].as_i64())
                .unwrap_or(0);
            if code == 4000 || code == 4001 {
                return Err(anyhow!("badid"));
            }
            bail!(
                "{}",
                v["message"]
                    .as_str()
                    .or(v["data"]["message"].as_str())
                    .unwrap_or("Discord said no")
            );
        }
        if v["evt"] == "READY" {
            return Ok(s);
        }
    }
    bail!("nodiscord")
}

fn clip(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.pop();
        out.push('…');
    }
    while out.chars().count() < 2 {
        out.push(' ');
    }
    out
}

pub fn activity_json(a: &Activity) -> Value {
    let mut act = json!({
        "type": 2,
        "status_display_type": 1,
        "details": clip(&a.title, 128),
        "state": clip(&a.artist, 128),
        "timestamps": { "start": a.start_ms, "end": a.end_ms },
    });
    if a.end_ms <= a.start_ms {
        act["timestamps"] = json!({ "start": a.start_ms });
    }
    let mut assets = serde_json::Map::new();
    if a.cover.starts_with("https://") && a.cover.len() <= 256 {
        assets.insert("large_image".into(), json!(a.cover));
    }
    let text = if a.album.is_empty() {
        &a.title
    } else {
        &a.album
    };
    assets.insert("large_text".into(), json!(clip(text, 128)));
    act["assets"] = Value::Object(assets);
    if a.link {
        act["buttons"] = json!([{ "label": "Listen on YouTube Music", "url": format!("https://music.youtube.com/watch?v={}", a.id) }]);
    }
    act
}

pub fn spawn(
    rt: &tokio::runtime::Handle,
    on_state: impl Fn(State) + Send + Sync + 'static,
) -> watch::Sender<Want> {
    let (tx, mut rx) = watch::channel(Want::default());
    rt.spawn(async move {
        let mut nonce: u64 = 0;
        let mut last = State::Off;
        let mut report = |s: State| {
            if s != last {
                last = s;
                on_state(s);
            }
        };
        loop {
            let want = rx.borrow_and_update().clone();
            if !want.enabled || !valid_id(&want.client_id) {
                report(if want.enabled { State::BadId } else { State::Off });
                if rx.changed().await.is_err() {
                    return;
                }
                continue;
            }
            let mut s = match connect(&want.client_id).await {
                Ok(s) => s,
                Err(e) => {
                    report(if e.to_string() == "badid" { State::BadId } else { State::NoDiscord });
                    tokio::select! {
                        r = rx.changed() => if r.is_err() { return },
                        _ = tokio::time::sleep(Duration::from_secs(15)) => {}
                    }
                    continue;
                }
            };
            report(State::Connected);
            let mut sent: Option<Option<Activity>> = None;
            loop {
                let want = rx.borrow_and_update().clone();
                if !want.enabled || !valid_id(&want.client_id) {
                    let _ = write_frame(&mut s, 2, &json!({})).await;
                    break;
                }
                if sent.as_ref() != Some(&want.activity) {
                    nonce += 1;
                    let act = want.activity.as_ref().map(activity_json).unwrap_or(Value::Null);
                    let frame = json!({ "cmd": "SET_ACTIVITY", "args": { "pid": std::process::id(), "activity": act }, "nonce": nonce.to_string() });
                    if write_frame(&mut s, 1, &frame).await.is_err() {
                        break;
                    }
                    sent = Some(want.activity.clone());
                }
                tokio::select! {
                    r = rx.changed() => if r.is_err() { return },
                    f = read_frame(&mut s) => match f {
                        Ok((3, v)) => { let _ = write_frame(&mut s, 4, &v).await; }
                        Ok((2, _)) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
            }
            report(State::NoDiscord);
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_shape() {
        let a = Activity {
            id: "abc".into(),
            title: "X".into(),
            artist: "Y".into(),
            album: "".into(),
            cover: "https://lh3.googleusercontent.com/a".into(),
            start_ms: 10,
            end_ms: 20,
            link: true,
        };
        let v = activity_json(&a);
        assert_eq!(v["type"], 2);
        assert_eq!(v["details"], "X ");
        assert_eq!(
            v["assets"]["large_image"],
            "https://lh3.googleusercontent.com/a"
        );
        assert_eq!(v["assets"]["large_text"], "X ");
        assert_eq!(
            v["buttons"][0]["url"],
            "https://music.youtube.com/watch?v=abc"
        );
        let local = Activity {
            cover: "/home/x.jpg".into(),
            link: false,
            end_ms: 0,
            ..a
        };
        let v = activity_json(&local);
        assert!(v["assets"].get("large_image").is_none());
        assert!(v.get("buttons").is_none());
        assert!(v["timestamps"].get("end").is_none());
    }

    #[test]
    fn ids() {
        assert!(valid_id("1234567890123456789"));
        assert!(!valid_id("abc"));
    }
}
