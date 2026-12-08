use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use tokio::sync::OnceCell;

use crate::yt::{Source, Stream, Yt, client_builder, ytdlp_bin, ytdlp_stream};

pub struct Net {
    pub yt: Yt,
    pub http: reqwest::Client,
    pub socks: Option<SocketAddr>,
}

type FullCell = Arc<OnceCell<Result<Stream, String>>>;

pub struct Hub {
    cur: RwLock<Arc<Net>>,
    streams: Mutex<HashMap<String, (Stream, Instant)>>,
    needs_ytdlp: Mutex<HashSet<String>>,
    full: Mutex<HashMap<String, FullCell>>,
    pub dir: PathBuf,
}

impl Net {
    pub fn new(dir: &std::path::Path, socks: Option<SocketAddr>) -> Result<Net> {
        Ok(Net {
            yt: Yt::new(dir, socks)?,
            http: client_builder(socks)
                .connect_timeout(Duration::from_secs(15))
                .read_timeout(Duration::from_secs(30))
                .build()?,
            socks,
        })
    }
}

impl Hub {
    pub fn new(dir: PathBuf, net: Net) -> Arc<Hub> {
        Arc::new(Hub {
            cur: RwLock::new(Arc::new(net)),
            streams: Mutex::new(HashMap::new()),
            needs_ytdlp: Mutex::new(HashSet::new()),
            full: Mutex::new(HashMap::new()),
            dir,
        })
    }

    pub fn net(&self) -> Arc<Net> {
        self.cur.read().unwrap().clone()
    }

    pub fn set(&self, net: Net) {
        *self.cur.write().unwrap() = Arc::new(net);
        self.streams.lock().unwrap().clear();
    }

    pub fn cached(&self, id: &str) -> Option<Stream> {
        let g = self.streams.lock().unwrap();
        let (s, t) = g.get(id)?;
        (t.elapsed() < Duration::from_secs(3 * 3600)).then(|| s.clone())
    }

    pub async fn stream(self: &Arc<Self>, id: &str) -> Result<Stream> {
        if let Some(s) = self.cached(id) {
            return Ok(s);
        }
        let s = self.resolve(id, false, None).await?;
        if s.source == Source::Ios && ytdlp_bin().is_some() {
            let (hub, id, itag) = (self.clone(), id.to_string(), s.itag);
            tokio::spawn(async move {
                let _ = hub.ytdlp(&id, Some(itag)).await;
            });
        }
        Ok(s)
    }

    async fn ytdlp(&self, id: &str, itag: Option<u32>) -> Result<Stream> {
        if ytdlp_bin().is_none() {
            return Err(anyhow!(
                "YouTube only allows the first minute without yt-dlp; install yt-dlp to play full songs"
            ));
        }
        let cell = self
            .full
            .lock()
            .unwrap()
            .entry(id.to_string())
            .or_default()
            .clone();
        let socks = self.net().socks;
        let cookies = crate::google::Account::new(&self.dir).cookie_file();
        let cookies = cookies.is_file().then_some(cookies);
        let r = cell
            .get_or_init(|| async move {
                ytdlp_stream(id, socks, itag, cookies.as_deref())
                    .await
                    .map_err(|e| e.to_string())
            })
            .await
            .clone();
        if r.is_err() {
            self.full.lock().unwrap().remove(id);
        }
        #[cfg(target_os = "android")]
        match &r {
            Ok(s) => crate::android_log(&format!("hub ytdlp ok {id} mime={} size={}", s.mime, s.size)),
            Err(e) => crate::android_log(&format!("hub ytdlp err {id}: {e}")),
        }
        r.map_err(|e| anyhow!(e))
    }

    pub async fn resolve(&self, id: &str, full: bool, itag: Option<u32>) -> Result<Stream> {
        let net = self.net();
        let s = if (full || self.needs_ytdlp.lock().unwrap().contains(id)) && ytdlp_bin().is_some() {
            self.ytdlp(id, itag).await?
        } else {
            match net.yt.stream(id).await {
                Ok(s) => s,
                Err(e) => {
                    if ytdlp_bin().is_none() {
                        return Err(e);
                    }
                    self.needs_ytdlp.lock().unwrap().insert(id.to_string());
                    self.ytdlp(id, None).await?
                }
            }
        };
        self.streams
            .lock()
            .unwrap()
            .insert(id.to_string(), (s.clone(), Instant::now()));
        Ok(s)
    }

    pub fn forget(&self, id: &str) {
        self.streams.lock().unwrap().remove(id);
    }

    pub fn forget_full(&self, id: &str) {
        self.full.lock().unwrap().remove(id);
    }
}
