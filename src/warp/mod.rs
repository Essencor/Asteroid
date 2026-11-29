mod socks;
mod stack;

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use boringtun::x25519::{PublicKey, StaticSecret};
use serde::{Deserialize, Serialize};

const REG_URL: &str = "https://api.cloudflareclient.com/v0a2158/reg";
const FALLBACK_ENDPOINT: &str = "162.159.192.1:2408";

#[derive(Serialize, Deserialize, Clone)]
pub struct Account {
    pub private_key: String,
    pub peer_public_key: String,
    pub endpoint: String,
    pub v4: Ipv4Addr,
    pub v6: Option<Ipv6Addr>,
    pub reserved: [u8; 3],
    pub id: String,
    pub token: String,
}

pub struct Warp {
    pub socks: SocketAddr,
}

fn account_path(dir: &Path) -> PathBuf {
    dir.join("warp.json")
}

pub async fn load_or_register(dir: &Path) -> Result<Account> {
    let path = account_path(dir);
    if let Ok(raw) = std::fs::read_to_string(&path)
        && let Ok(acc) = serde_json::from_str::<Account>(&raw)
    {
        return Ok(acc);
    }
    let acc = register().await?;
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&acc)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, &path)?;
    Ok(acc)
}

pub fn forget(dir: &Path) {
    let _ = std::fs::remove_file(account_path(dir));
}

async fn register() -> Result<Account> {
    let mut seed = [0u8; 32];
    getrandom(&mut seed)?;
    let secret = StaticSecret::from(seed);
    let public = PublicKey::from(&secret);
    let tos = time_now_rfc3339();
    let body = serde_json::json!({
        "key": B64.encode(public.as_bytes()),
        "install_id": "",
        "fcm_token": "",
        "tos": tos,
        "model": "PC",
        "serial_number": "",
        "locale": "en_US",
    });
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()?;
    let resp = client
        .post(REG_URL)
        .header("User-Agent", "okhttp/3.12.1")
        .header("CF-Client-Version", "a-6.30-3596")
        .json(&body)
        .send()
        .await
        .context("warp registration request")?;
    let status = resp.status();
    let v: serde_json::Value = resp.json().await.context("warp registration reply")?;
    if !status.is_success() {
        return Err(anyhow!("warp registration failed: {status}"));
    }
    let v = if v.get("result").is_some() {
        v["result"].clone()
    } else {
        v
    };
    let cfg = &v["config"];
    let peer = &cfg["peers"][0];
    let peer_public_key = peer["public_key"]
        .as_str()
        .ok_or_else(|| anyhow!("no peer key"))?
        .to_string();
    let endpoint = peer["endpoint"]["host"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| FALLBACK_ENDPOINT.to_string());
    let v4: Ipv4Addr = cfg["interface"]["addresses"]["v4"]
        .as_str()
        .ok_or_else(|| anyhow!("no v4 address"))?
        .parse()?;
    let v6 = cfg["interface"]["addresses"]["v6"]
        .as_str()
        .and_then(|s| s.parse().ok());
    let mut reserved = [0u8; 3];
    if let Some(cid) = cfg["client_id"].as_str()
        && let Ok(b) = B64.decode(cid)
        && b.len() >= 3
    {
        reserved.copy_from_slice(&b[..3]);
    }
    Ok(Account {
        private_key: B64.encode(seed),
        peer_public_key,
        endpoint,
        v4,
        v6,
        reserved,
        id: v["id"].as_str().unwrap_or_default().to_string(),
        token: v["token"].as_str().unwrap_or_default().to_string(),
    })
}

fn getrandom(buf: &mut [u8]) -> Result<()> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")?.read_exact(buf)?;
    Ok(())
}

fn time_now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.000Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

async fn resolve_endpoints(ep: &str) -> Vec<SocketAddr> {
    let mut v: Vec<SocketAddr> = Vec::new();
    if let Ok(it) = tokio::net::lookup_host(ep).await {
        v.extend(it.filter(|a| a.is_ipv4()));
    }
    for e in [
        FALLBACK_ENDPOINT,
        "162.159.193.1:2408",
        "162.159.192.5:500",
        "162.159.195.1:4500",
        "162.159.192.1:1701",
    ] {
        let a: SocketAddr = e.parse().unwrap();
        if !v.contains(&a) {
            v.push(a);
        }
    }
    v
}

pub async fn start(dir: &Path) -> Result<Warp> {
    let acc = load_or_register(dir).await?;
    let endpoints = resolve_endpoints(&acc.endpoint).await;
    let seed: [u8; 32] = B64
        .decode(&acc.private_key)?
        .try_into()
        .map_err(|_| anyhow!("bad private key"))?;
    let peer: [u8; 32] = B64
        .decode(&acc.peer_public_key)?
        .try_into()
        .map_err(|_| anyhow!("bad peer key"))?;
    let net = stack::Stack::spawn(stack::Params {
        secret: StaticSecret::from(seed),
        peer: PublicKey::from(peer),
        endpoints,
        v4: acc.v4,
        v6: acc.v6,
        reserved: acc.reserved,
    })
    .await?;
    let socks = socks::serve(net.clone()).await?;
    Ok(Warp { socks })
}

pub async fn trace(socks: SocketAddr) -> Result<(String, bool)> {
    let client = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(format!("socks5h://{socks}"))?)
        .timeout(std::time::Duration::from_secs(15))
        .build()?;
    let body = client
        .get("https://www.cloudflare.com/cdn-cgi/trace")
        .send()
        .await?
        .text()
        .await?;
    let mut ip = String::new();
    let mut on = false;
    for line in body.lines() {
        if let Some(v) = line.strip_prefix("ip=") {
            ip = v.to_string();
        }
        if let Some(v) = line.strip_prefix("warp=") {
            on = v == "on" || v == "plus";
        }
    }
    Ok((ip, on))
}
