use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use rustypipe::client::RustyPipe;

use crate::model::Track;
use crate::yt::{best_thumb, client_builder, guarded, track};

const LIMIT: usize = 10_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Browser {
    pub name: String,
    pub spec: String,
}

#[derive(Clone, Debug)]
pub struct Remote {
    pub id: String,
    pub name: String,
    pub count: Option<u64>,
    pub cover: String,
}

pub struct Account {
    dir: PathBuf,
}

impl Account {
    pub fn new(data: &Path) -> Account {
        Account {
            dir: data.join("google"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    pub fn cookie_file(&self) -> PathBuf {
        self.dir.join("cookies.txt")
    }

    pub fn login_tool() -> Option<PathBuf> {
        let me = std::env::current_exe().ok()?;
        let tool = me.with_file_name(format!("korimako-login{}", std::env::consts::EXE_SUFFIX));
        tool.is_file().then_some(tool)
    }

    pub fn signed_in(&self) -> bool {
        std::fs::read(self.dir.join("rustypipe_cache.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .is_some_and(|v| v["auth_cookie"]["cookie"].is_string())
    }

    fn client(&self, proxy: Option<SocketAddr>) -> Result<RustyPipe> {
        Ok(RustyPipe::builder()
            .storage_dir(&self.dir)
            .no_reporter()
            .timeout(Duration::from_secs(20))
            .build_with_client(client_builder(proxy))?)
    }

    pub async fn sign_in(&self, header: &str, proxy: Option<SocketAddr>) -> Result<()> {
        crate::secret::private_dir(&self.dir)?;
        let rp = self.client(proxy)?;
        guarded(async move {
            rp.user_auth_set_cookie(header).await.map_err(explain)?;
            Ok(())
        })
        .await?;
        if !self.signed_in() {
            bail!("couldn't save the sign-in");
        }
        Ok(())
    }

    pub fn sign_out(&self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    pub async fn playlists(&self, proxy: Option<SocketAddr>) -> Result<Vec<Remote>> {
        let rp = self.client(proxy)?;
        guarded(async move {
            let q = rp.query().authenticated();
            let mut p = q.music_saved_playlists().await.map_err(explain)?;
            p.extend_limit(&q, 500).await.map_err(explain)?;
            Ok(p.items
                .iter()
                .filter(|p| p.id != "LM" && p.id != "SE")
                .map(|p| Remote {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    count: p.track_count,
                    cover: best_thumb(&p.thumbnail, 544),
                })
                .collect())
        })
        .await
    }

    pub async fn liked(&self, proxy: Option<SocketAddr>) -> Result<Vec<Track>> {
        let rp = self.client(proxy)?;
        guarded(async move {
            let q = rp.query().authenticated();
            let mut p = q.music_liked_tracks().await.map_err(explain)?;
            p.tracks.extend_limit(&q, LIMIT).await.map_err(explain)?;
            Ok(p.tracks.items.iter().map(track).collect())
        })
        .await
    }

    pub async fn playlist(&self, id: &str, proxy: Option<SocketAddr>) -> Result<Vec<Track>> {
        let rp = self.client(proxy)?;
        guarded(async move {
            let q = rp.query().authenticated();
            let mut p = q.music_playlist(id).await.map_err(explain)?;
            p.tracks.extend_limit(&q, LIMIT).await.map_err(explain)?;
            Ok(p.tracks.items.iter().map(track).collect())
        })
        .await
    }
}

fn explain(e: rustypipe::error::Error) -> anyhow::Error {
    match e {
        rustypipe::error::Error::Auth(_) => {
            anyhow!(
                "YouTube didn't accept the sign-in, it may have expired. Sign out and sign in again"
            )
        }
        e => anyhow!(e),
    }
}

fn from_netscape(text: &str, now: u64) -> String {
    let mut jar: Vec<(&str, &str)> = Vec::new();
    for line in text.lines() {
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let [domain, _, path, _, expiry, name, value] = f[..] else {
            continue;
        };
        let expiry: u64 = expiry.trim().parse().unwrap_or(0);
        if domain != ".youtube.com" || path != "/" || (expiry != 0 && expiry < now) {
            continue;
        }
        jar.retain(|(n, _)| *n != name);
        jar.push((name, value.trim_end()));
    }
    jar.iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn cookie_header(text: &str) -> Result<String> {
    let text = text.trim_start_matches('\u{feff}');
    let mut header = if text.contains('\t') {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        from_netscape(text, now)
    } else {
        let t = text.trim();
        match t.split_once(':') {
            Some((k, v)) if k.eq_ignore_ascii_case("cookie") => v.trim().to_string(),
            _ => t.to_string(),
        }
    };
    if header.chars().any(|c| c.is_control()) {
        bail!("that isn't a cookie header or a cookies.txt file");
    }
    let value = |name: &str| {
        header.split(';').find_map(|c| {
            let (k, v) = c.trim().split_once('=')?;
            (k == name && !v.is_empty()).then(|| v.to_string())
        })
    };
    if value("SAPISID").is_none() {
        let Some(v) = value("__Secure-3PAPISID") else {
            bail!("no YouTube sign-in found in those cookies");
        };
        header = format!("{header}; SAPISID={v}");
    }
    Ok(header)
}

pub fn read_input(input: &str, expanded: &Path) -> Result<String> {
    if expanded.is_file() {
        let size = std::fs::metadata(expanded)?.len();
        if size > 8 << 20 {
            bail!("that file is too big to be a cookies.txt");
        }
        return cookie_header(&std::fs::read_to_string(expanded)?);
    }
    if !input.contains('=') {
        bail!("no file found at that path");
    }
    cookie_header(input)
}

pub fn browsers() -> Vec<Browser> {
    let home = dirs::home_dir().unwrap_or_default();
    let config = dirs::config_dir().unwrap_or_else(|| home.join(".config"));
    let mut found: Vec<Browser> = Vec::new();
    let mut add = |name: &str, kind: &str, dir: PathBuf, explicit: bool| {
        if !dir.is_dir() || found.iter().any(|b| b.name == name) {
            return;
        }
        let spec = if explicit {
            format!("{kind}:{}", dir.display())
        } else {
            kind.to_string()
        };
        found.push(Browser {
            name: name.to_string(),
            spec,
        });
    };
    #[cfg(unix)]
    {
        add("Firefox", "firefox", home.join(".mozilla/firefox"), true);
        add("Firefox", "firefox", config.join("mozilla/firefox"), true);
        add(
            "Firefox (Flatpak)",
            "firefox",
            home.join(".var/app/org.mozilla.firefox"),
            true,
        );
        add(
            "Firefox (Snap)",
            "firefox",
            home.join("snap/firefox/common/.mozilla/firefox"),
            true,
        );
        add("LibreWolf", "firefox", home.join(".librewolf"), true);
        add(
            "LibreWolf",
            "firefox",
            config.join("librewolf/librewolf"),
            true,
        );
        add("Zen", "firefox", home.join(".zen"), true);
        add("Zen", "firefox", config.join("zen"), true);
        add("Chrome", "chrome", config.join("google-chrome"), false);
        add("Chromium", "chromium", config.join("chromium"), false);
        add(
            "Brave",
            "brave",
            config.join("BraveSoftware/Brave-Browser"),
            false,
        );
        add("Edge", "edge", config.join("microsoft-edge"), false);
        add("Vivaldi", "vivaldi", config.join("vivaldi"), false);
        add("Opera", "opera", config.join("opera"), false);
        add("Helium", "chromium", config.join("net.imput.helium"), true);
    }
    #[cfg(windows)]
    {
        let local = dirs::data_local_dir().unwrap_or_else(|| config.clone());
        add(
            "Firefox",
            "firefox",
            config.join("Mozilla/Firefox/Profiles"),
            false,
        );
        add(
            "LibreWolf",
            "firefox",
            config.join("librewolf/Profiles"),
            true,
        );
        add("Zen", "firefox", config.join("zen/Profiles"), true);
        add(
            "Chrome",
            "chrome",
            local.join("Google/Chrome/User Data"),
            false,
        );
        add(
            "Brave",
            "brave",
            local.join("BraveSoftware/Brave-Browser/User Data"),
            false,
        );
        add(
            "Edge",
            "edge",
            local.join("Microsoft/Edge/User Data"),
            false,
        );
        add("Vivaldi", "vivaldi", local.join("Vivaldi/User Data"), false);
        add("Opera", "opera", config.join("Opera Software"), false);
    }
    found
}

const SCRATCH: &str = "cookie-import";

pub fn clean_up(data: &Path) {
    let _ = std::fs::remove_dir_all(data.join(SCRATCH));
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn browser_error(name: &str, log: &str) -> anyhow::Error {
    let l = log.to_lowercase();
    if l.contains("dpapi") || l.contains("app-bound") {
        anyhow!(
            "Windows keeps {name}'s cookies locked. Use Firefox, or import a cookies.txt file instead"
        )
    } else if l.contains("could not copy") {
        anyhow!("Close {name} completely and try again")
    } else if l.contains("could not find") && l.contains("cookies database") {
        anyhow!("{name} has no saved cookies yet")
    } else if l.contains("decrypt") || l.contains("keyring") || l.contains("secretstorage") {
        anyhow!(
            "Couldn't unlock {name}'s cookies. Unlock your keyring, or import a cookies.txt file"
        )
    } else {
        anyhow!("Sign in to YouTube Music in {name} first, then import again")
    }
}

pub async fn from_browser(data: &Path, b: &Browser) -> Result<String> {
    let bin = crate::tools::ytdlp()
        .ok_or_else(|| anyhow!("yt-dlp is still being set up, try again in a moment"))?;
    clean_up(data);
    let dir = data.join(SCRATCH);
    crate::secret::private_dir(&dir)?;
    let scratch = Scratch(dir);
    let jar = scratch.0.join("cookies.txt");
    crate::secret::write(&jar, b"# Netscape HTTP Cookie File\n")?;
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(["--ignore-config", "--simulate", "--cookies-from-browser"])
        .arg(&b.spec)
        .arg("--cookies")
        .arg(&jar)
        .args(["--proxy", "http://127.0.0.1:9", "http://127.0.0.1:9/"])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = tokio::time::timeout(Duration::from_secs(120), cmd.output())
        .await
        .map_err(|_| anyhow!("Reading cookies from {} timed out", b.name))??;
    let text = std::fs::read_to_string(&jar).unwrap_or_default();
    cookie_header(&text).map_err(|_| browser_error(&b.name, &String::from_utf8_lossy(&out.stderr)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const JAR: &str = "# Netscape HTTP Cookie File\n\
        .youtube.com\tTRUE\t/\tTRUE\t4102444800\tSAPISID\tabc\n\
        #HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tSID\tdef\n\
        .youtube.com\tTRUE\t/\tTRUE\t4102444800\tEMPTY\t\n\
        .youtube.com\tTRUE\t/\tTRUE\t1000\tOLD\tgone\n\
        .google.com\tTRUE\t/\tTRUE\t4102444800\tNID\tother\n\
        .example.com\tTRUE\t/\tTRUE\t4102444800\tx\tsecret\n";

    #[test]
    fn keeps_only_live_youtube_cookies() {
        assert_eq!(cookie_header(JAR).unwrap(), "SAPISID=abc; SID=def; EMPTY=");
    }

    #[test]
    fn handles_windows_line_endings() {
        let crlf = JAR.replace('\n', "\r\n");
        assert_eq!(
            cookie_header(&crlf).unwrap(),
            "SAPISID=abc; SID=def; EMPTY="
        );
    }

    #[test]
    fn accepts_a_pasted_header() {
        assert_eq!(
            cookie_header("Cookie: SID=1; SAPISID=2").unwrap(),
            "SID=1; SAPISID=2"
        );
        assert_eq!(
            cookie_header("__Secure-3PAPISID=z; SID=1").unwrap(),
            "__Secure-3PAPISID=z; SID=1; SAPISID=z"
        );
    }

    #[test]
    fn rejects_signed_out_cookies() {
        assert!(cookie_header("PREF=1; YSC=2").is_err());
        assert!(cookie_header(".youtube.com\tTRUE\t/\tTRUE\t0\tYSC\t1\n").is_err());
        assert!(cookie_header("SAPISID=a\r\nX-Evil: 1").is_err());
    }

    #[test]
    fn missing_account_is_signed_out() {
        assert!(!Account::new(Path::new("/nonexistent")).signed_in());
    }
}
