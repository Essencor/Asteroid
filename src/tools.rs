use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Result, anyhow};
use sha2::{Digest, Sha256};

const RUNTIMES: [(&str, &str); 4] = [
    ("deno", "deno"),
    ("node", "node"),
    ("bun", "bun"),
    ("qjs", "quickjs"),
];
const YTDLP: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/";
const DENO: &str = "https://github.com/denoland/deno/releases/latest/download/";

pub fn dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("korimako")
        .join("bin")
}

pub fn find(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(std::iter::once(dir()))
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

pub fn ytdlp() -> Option<PathBuf> {
    find("yt-dlp")
}

pub fn js_runtime() -> Option<String> {
    RUNTIMES
        .iter()
        .find_map(|(bin, name)| find(bin).map(|p| format!("{name}:{}", p.display())))
}

pub async fn ensure() -> Result<()> {
    let (ytdlp_asset, deno_asset) = match std::env::consts::ARCH {
        "x86_64" => ("yt-dlp_linux", "deno-x86_64-unknown-linux-gnu.zip"),
        "aarch64" => ("yt-dlp_linux_aarch64", "deno-aarch64-unknown-linux-gnu.zip"),
        a => return Err(anyhow!("no yt-dlp build for {a}")),
    };
    let d = dir();
    tokio::fs::create_dir_all(&d).await?;
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .build()?;
    let own = d.join("yt-dlp");
    match ytdlp() {
        None => {
            let sums = text(&http, &format!("{YTDLP}SHA2-256SUMS")).await?;
            let want = sum_for(&sums, ytdlp_asset)?;
            let bytes = bytes(&http, &format!("{YTDLP}{ytdlp_asset}")).await?;
            verify(&bytes, &want)?;
            install(&own, &bytes).await?;
        }
        Some(p) if p == own && stale(&d.join("yt-dlp.checked")) => {
            let _ = tokio::process::Command::new(&own)
                .args(["-U", "--no-warnings"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .await;
            let _ = tokio::fs::write(d.join("yt-dlp.checked"), b"").await;
        }
        _ => {}
    }
    if js_runtime().is_none() {
        let want = sum_for(
            &text(&http, &format!("{DENO}{deno_asset}.sha256sum")).await?,
            deno_asset,
        )?;
        let zipped = bytes(&http, &format!("{DENO}{deno_asset}")).await?;
        verify(&zipped, &want)?;
        let bin = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
            let mut z = zip::ZipArchive::new(std::io::Cursor::new(zipped))?;
            let mut f = z.by_name("deno")?;
            let mut out = Vec::with_capacity(f.size() as usize);
            f.read_to_end(&mut out)?;
            Ok(out)
        })
        .await??;
        install(&d.join("deno"), &bin).await?;
    }
    Ok(())
}

fn stale(stamp: &Path) -> bool {
    std::fs::metadata(stamp)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_none_or(|age| age > Duration::from_secs(86400))
}

fn sum_for(sums: &str, asset: &str) -> Result<String> {
    sums.lines()
        .find_map(|l| {
            let mut it = l.split_whitespace();
            let h = it.next()?;
            let f = it.next()?.trim_start_matches('*');
            (f == asset && h.len() == 64).then(|| h.to_ascii_lowercase())
        })
        .ok_or_else(|| anyhow!("no checksum published for {asset}"))
}

fn verify(bytes: &[u8], want: &str) -> Result<()> {
    let got: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if got == want {
        Ok(())
    } else {
        Err(anyhow!("download did not match its checksum"))
    }
}

async fn text(http: &reqwest::Client, url: &str) -> Result<String> {
    Ok(http
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?)
}

async fn bytes(http: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    Ok(http
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?
        .to_vec())
}

async fn install(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("part");
    tokio::fs::write(&tmp, bytes).await?;
    tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).await?;
    tokio::fs::rename(&tmp, path).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_right_sum() {
        let sums = "aa  other\n249ddb058234276bc449b9cd9492aad9f133bda5923c61a9e39983ae114ef17d  yt-dlp_linux\ncc4a3aa98fb438a1dac04a6fb006fe57acbeed00fc12db9ec84e3036dbbe6ccb  yt-dlp_linux.zip\n";
        assert_eq!(
            sum_for(sums, "yt-dlp_linux").unwrap(),
            "249ddb058234276bc449b9cd9492aad9f133bda5923c61a9e39983ae114ef17d"
        );
        assert!(sum_for(sums, "yt-dlp_macos").is_err());
    }

    #[test]
    fn checks_the_hash() {
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert!(verify(b"", empty).is_ok());
        assert!(verify(b"x", empty).is_err());
    }
}
