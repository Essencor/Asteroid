use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, anyhow};
use sha2::{Digest, Sha256};

const REPO: &str = "https://github.com/Fiordland-Linux/korimako/releases";

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Windows(PathBuf),
    AppImage(PathBuf),
}

impl Kind {
    fn asset(&self) -> &'static str {
        match self {
            Kind::Windows(_) => "korimako-windows-x86_64.zip",
            Kind::AppImage(_) => "korimako-x86_64.AppImage",
        }
    }
}

pub fn kind() -> Option<Kind> {
    if cfg!(windows) {
        let exe = std::env::current_exe().ok()?;
        return Some(Kind::Windows(exe.parent()?.to_path_buf()));
    }
    let p = PathBuf::from(std::env::var_os("APPIMAGE")?);
    p.is_file().then_some(Kind::AppImage(p))
}

pub fn newer(latest: &str, current: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.trim_start_matches('v')
            .split(['.', '-'])
            .map_while(|x| x.parse().ok())
            .collect()
    };
    parse(latest) > parse(current)
}

fn client(redirects: bool) -> Result<reqwest::Client> {
    let policy = if redirects {
        reqwest::redirect::Policy::limited(10)
    } else {
        reqwest::redirect::Policy::none()
    };
    Ok(reqwest::Client::builder()
        .redirect(policy)
        .user_agent(concat!("korimako/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .build()?)
}

pub async fn latest() -> Result<String> {
    let r = client(false)?.get(format!("{REPO}/latest")).send().await?;
    let loc = r
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| anyhow!("no release found"))?;
    let tag = loc
        .rsplit('/')
        .next()
        .filter(|t| t.starts_with('v'))
        .ok_or_else(|| anyhow!("no release found"))?;
    Ok(tag.trim_start_matches('v').to_string())
}

async fn fetch(http: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let r = http.get(url).send().await?;
    if !r.status().is_success() {
        return Err(anyhow!("download failed ({})", r.status()));
    }
    Ok(r.bytes().await?.to_vec())
}

pub async fn install(k: &Kind, version: &str) -> Result<()> {
    let http = client(true)?;
    let base = format!("{REPO}/download/v{version}/{}", k.asset());
    let sums = String::from_utf8(fetch(&http, &format!("{base}.sha256")).await?)?;
    let want = sums
        .split_whitespace()
        .next()
        .filter(|h| h.len() == 64)
        .ok_or_else(|| anyhow!("no checksum for the update"))?
        .to_ascii_lowercase();
    let bytes = fetch(&http, &base).await?;
    let got: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if got != want {
        return Err(anyhow!("the update did not match its checksum"));
    }
    let k = k.clone();
    tokio::task::spawn_blocking(move || match &k {
        Kind::Windows(dir) => unzip_over(dir, bytes),
        Kind::AppImage(path) => replace_appimage(path, &bytes),
    })
    .await?
}

fn replace_appimage(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(())
}

fn unzip_over(dir: &Path, bytes: Vec<u8>) -> Result<()> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    let mut files = Vec::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i)?;
        if f.is_dir() {
            continue;
        }
        let Some(rel) = f.enclosed_name() else {
            continue;
        };
        let Some(name) = rel.file_name().map(|n| n.to_owned()) else {
            continue;
        };
        let mut buf = Vec::with_capacity(f.size() as usize);
        std::io::copy(&mut f, &mut buf)?;
        files.push((name, buf));
    }
    if !files.iter().any(|(n, _)| n == "korimako.exe") {
        return Err(anyhow!("the update was missing korimako.exe"));
    }
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut written: Vec<PathBuf> = Vec::new();
    let r = (|| -> Result<()> {
        for (name, buf) in &files {
            let dest = dir.join(name);
            let tmp = dir.join(format!("{}.new", name.to_string_lossy()));
            std::fs::write(&tmp, buf)?;
            if dest.exists() {
                let old = dir.join(format!("{}.old", name.to_string_lossy()));
                let _ = std::fs::remove_file(&old);
                std::fs::rename(&dest, &old)?;
                moved.push((old, dest.clone()));
            }
            std::fs::rename(&tmp, &dest)?;
            written.push(dest);
        }
        Ok(())
    })();
    if r.is_err() {
        for p in &written {
            let _ = std::fs::remove_file(p);
        }
        for (old, dest) in moved.iter().rev() {
            let _ = std::fs::rename(old, dest);
        }
        for (name, _) in &files {
            let _ = std::fs::remove_file(dir.join(format!("{}.new", name.to_string_lossy())));
        }
    }
    r
}

pub fn cleanup() {
    if let Some(Kind::Windows(dir)) = kind()
        && let Ok(rd) = std::fs::read_dir(&dir)
    {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "old" || x == "new") {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}

pub fn restart() -> Result<()> {
    let exe = match kind() {
        Some(Kind::AppImage(p)) => p,
        _ => std::env::current_exe()?,
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(std::env::args_os().skip(1));
    cmd.env_remove("APPIMAGE")
        .env_remove("APPDIR")
        .env_remove("ARGV0")
        .env_remove("OWD");
    cmd.spawn()?;
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(newer("0.2.2", "0.2.1"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0.0", "0.2.1"));
        assert!(!newer("0.2.1", "0.2.1"));
        assert!(!newer("0.2.0", "0.2.1"));
        assert!(!newer("garbage", "0.2.1"));
    }

    #[test]
    fn swaps_files_in_place() {
        let dir = std::env::temp_dir().join(format!("korimako-up-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("korimako.exe"), b"old").unwrap();
        let mut zipped = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut zipped);
            let o = zip::write::SimpleFileOptions::default();
            w.start_file("korimako/korimako.exe", o).unwrap();
            std::io::Write::write_all(&mut w, b"new").unwrap();
            w.start_file("korimako/libmpv-2.dll", o).unwrap();
            std::io::Write::write_all(&mut w, b"dll").unwrap();
            w.finish().unwrap();
        }
        unzip_over(&dir, zipped.into_inner()).unwrap();
        assert_eq!(std::fs::read(dir.join("korimako.exe")).unwrap(), b"new");
        assert_eq!(std::fs::read(dir.join("korimako.exe.old")).unwrap(), b"old");
        assert_eq!(std::fs::read(dir.join("libmpv-2.dll")).unwrap(), b"dll");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
