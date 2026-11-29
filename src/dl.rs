use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use futures_util::StreamExt;
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;

use crate::library::Library;
use crate::lyrics::Lyrics;
use crate::model::Track;
use crate::net::Hub;

pub enum Ev {
    Progress(String, f32),
    Done(Track),
    Failed(Track, String),
    Idle,
}

pub struct Downloads {
    pub dir: PathBuf,
    lib: Arc<Library>,
    hub: Arc<Hub>,
    proxy: SocketAddr,
    queue: Mutex<VecDeque<Track>>,
    active: Mutex<HashMap<String, f32>>,
    cancelled: Mutex<std::collections::HashSet<String>>,
    notify: Notify,
    on: Box<dyn Fn(Ev) + Send + Sync>,
}

pub struct Status {
    pub pending: usize,
    pub progress: f32,
}

impl Downloads {
    pub fn new(
        dir: &Path,
        lib: Arc<Library>,
        hub: Arc<Hub>,
        proxy: SocketAddr,
        on: impl Fn(Ev) + Send + Sync + 'static,
    ) -> Arc<Downloads> {
        let dir = dir.join("downloads");
        let _ = std::fs::create_dir_all(&dir);
        Arc::new(Downloads {
            dir,
            lib,
            hub,
            proxy,
            queue: Mutex::new(VecDeque::new()),
            active: Mutex::new(HashMap::new()),
            cancelled: Mutex::new(Default::default()),
            notify: Notify::new(),
            on: Box::new(on),
        })
    }

    pub fn start(self: &Arc<Self>, rt: &tokio::runtime::Handle, workers: usize) {
        for _ in 0..workers {
            let me = self.clone();
            rt.spawn(async move {
                loop {
                    let next = me.queue.lock().unwrap().pop_front();
                    let Some(t) = next else {
                        me.notify.notified().await;
                        continue;
                    };
                    me.active.lock().unwrap().insert(t.id.clone(), 0.0);
                    let r = me.fetch(&t).await;
                    me.active.lock().unwrap().remove(&t.id);
                    let cancelled = me.cancelled.lock().unwrap().remove(&t.id);
                    match r {
                        Ok(_) if cancelled => me.remove(&t.id),
                        Ok(_) => (me.on)(Ev::Done(t)),
                        Err(_) if cancelled => {}
                        Err(e) => (me.on)(Ev::Failed(t, e.to_string())),
                    }
                    if me.status().pending == 0 {
                        (me.on)(Ev::Idle);
                    }
                }
            });
        }
    }

    pub fn enqueue(&self, tracks: Vec<Track>) -> usize {
        let mut n = 0;
        {
            let mut q = self.queue.lock().unwrap();
            let active = self.active.lock().unwrap();
            for t in tracks {
                if t.is_local()
                    || active.contains_key(&t.id)
                    || q.iter().any(|x| x.id == t.id)
                    || self.lib.download_path(&t.id).is_some()
                {
                    continue;
                }
                self.cancelled.lock().unwrap().remove(&t.id);
                q.push_back(t);
                n += 1;
            }
        }
        for _ in 0..n.min(4) {
            self.notify.notify_one();
        }
        n
    }

    pub fn is_pending(&self, id: &str) -> Option<f32> {
        if let Some(p) = self.active.lock().unwrap().get(id) {
            return Some(*p);
        }
        self.queue
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.id == id)
            .then_some(0.0)
    }

    pub fn status(&self) -> Status {
        let q = self.queue.lock().unwrap().len();
        let a = self.active.lock().unwrap();
        let pending = q + a.len();
        let done: f32 = a.values().sum();
        Status {
            pending,
            progress: if pending == 0 {
                1.0
            } else {
                done / pending as f32
            },
        }
    }

    pub fn cancel_all(&self) {
        let ids: Vec<String> = self.active.lock().unwrap().keys().cloned().collect();
        self.cancelled.lock().unwrap().extend(ids);
        self.queue.lock().unwrap().clear();
    }

    pub fn remove(&self, id: &str) {
        self.queue.lock().unwrap().retain(|t| t.id != id);
        if self.active.lock().unwrap().contains_key(id) {
            self.cancelled.lock().unwrap().insert(id.to_string());
        }
        if let Some(p) = self.lib.remove_download(id) {
            let _ = std::fs::remove_file(p);
        }
        let _ = std::fs::remove_file(self.lyrics_path(id));
    }

    pub fn lyrics_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.lyrics.json"))
    }

    pub fn cached_lyrics(&self, id: &str) -> Option<(Lyrics, String)> {
        let raw = std::fs::read_to_string(self.lyrics_path(id)).ok()?;
        let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
        let l: Lyrics = serde_json::from_value(v["lyrics"].clone()).ok()?;
        Some((l, v["source"].as_str().unwrap_or_default().to_string()))
    }

    async fn fetch(&self, t: &Track) -> Result<()> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(90))
            .build()?;
        let r = http
            .get(format!("http://{}/yt/{}", self.proxy, t.id))
            .send()
            .await?;
        if !r.status().is_success() {
            let code = r.status();
            let msg = r.text().await.unwrap_or_default();
            return Err(anyhow!(if msg.is_empty() {
                code.to_string()
            } else {
                msg
            }));
        }
        let ext = match r
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
        {
            Some(ct) if ct.contains("mp4") => "m4a",
            _ => "webm",
        };
        let total = r.content_length().unwrap_or(0);
        let path = self.dir.join(format!("{}.{ext}", t.id));
        let part = path.with_extension(format!("{ext}.part"));
        let mut f = tokio::fs::File::create(&part).await?;
        let mut body = r.bytes_stream();
        let mut got: u64 = 0;
        let mut last = Instant::now();
        while let Some(c) = body.next().await {
            if self.cancelled.lock().unwrap().contains(&t.id) {
                drop(f);
                let _ = tokio::fs::remove_file(&part).await;
                return Err(anyhow!("cancelled"));
            }
            let c = match c {
                Ok(c) => c,
                Err(e) => {
                    drop(f);
                    let _ = tokio::fs::remove_file(&part).await;
                    return Err(e.into());
                }
            };
            f.write_all(&c).await?;
            got += c.len() as u64;
            if total > 0 && last.elapsed() > Duration::from_millis(300) {
                last = Instant::now();
                let p = got as f32 / total as f32;
                self.active.lock().unwrap().insert(t.id.clone(), p);
                (self.on)(Ev::Progress(t.id.clone(), p));
            }
        }
        f.flush().await?;
        drop(f);
        if total > 0 && got < total {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(anyhow!("download was cut short"));
        }
        tokio::fs::rename(&part, &path).await?;
        let net = self.hub.net();
        for u in [t.cover.clone(), crate::art::hires(&t.cover, 800)] {
            if !u.is_empty() {
                let _ = crate::art::fetch(&net.http, &u).await;
            }
        }
        if !self.lyrics_path(&t.id).exists() {
            let album = t.album.as_ref().map(|a| a.1.clone()).unwrap_or_default();
            let mut found = crate::lyrics::fetch(
                &net.http,
                &t.title,
                &t.artist_line(),
                &album,
                t.duration as f64,
            )
            .await
            .ok()
            .flatten()
            .map(|l| (l, "Synced lyrics from LRCLIB"));
            if found.is_none()
                && let Ok(Some(txt)) = net.yt.lyrics(&t.id).await
            {
                found = Some((Lyrics::plain(&txt), ""));
            }
            if let Some((l, src)) = found {
                let v = serde_json::json!({ "source": src, "lyrics": l });
                let _ = tokio::fs::write(self.lyrics_path(&t.id), serde_json::to_vec(&v)?).await;
            }
        }
        self.lib.add_download(t, &path.to_string_lossy(), got);
        Ok(())
    }
}
