use std::collections::HashMap;

use tokio::sync::mpsc;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};
use zbus::{Connection, interface};

#[derive(Debug, Clone, Copy)]
pub enum Ctl {
    Raise,
    Play,
    Pause,
    Toggle,
    Next,
    Prev,
    Stop,
    Seek(i64),
    SetPos(i64),
    Volume(f64),
}

#[derive(Clone, Default)]
pub struct Meta {
    pub id: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub art: String,
    pub length_us: i64,
}

struct Root {
    tx: mpsc::UnboundedSender<Ctl>,
}

#[interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {
        let _ = self.tx.send(Ctl::Raise);
    }
    fn quit(&self) {}
    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_raise(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn identity(&self) -> &str {
        "Korimako"
    }
    #[zbus(property)]
    fn desktop_entry(&self) -> &str {
        "korimako"
    }
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        vec![]
    }
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        vec![]
    }
}

struct PlayerIface {
    tx: mpsc::UnboundedSender<Ctl>,
    status: String,
    meta: Meta,
    pos_us: i64,
    volume: f64,
    has_next: bool,
    has_prev: bool,
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl PlayerIface {
    fn next(&self) {
        let _ = self.tx.send(Ctl::Next);
    }
    fn previous(&self) {
        let _ = self.tx.send(Ctl::Prev);
    }
    fn pause(&self) {
        let _ = self.tx.send(Ctl::Pause);
    }
    fn play_pause(&self) {
        let _ = self.tx.send(Ctl::Toggle);
    }
    fn stop(&self) {
        let _ = self.tx.send(Ctl::Stop);
    }
    fn play(&self) {
        let _ = self.tx.send(Ctl::Play);
    }
    fn seek(&self, offset: i64) {
        let _ = self.tx.send(Ctl::Seek(offset));
    }
    fn set_position(&self, _track: ObjectPath<'_>, pos: i64) {
        let _ = self.tx.send(Ctl::SetPos(pos));
    }
    fn open_uri(&self, _uri: &str) {}

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> String {
        self.status.clone()
    }
    #[zbus(property)]
    fn loop_status(&self) -> &str {
        "None"
    }
    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn shuffle(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        let mut m = HashMap::new();
        let m_ = &self.meta;
        let tid = format!(
            "/rest/korimako/track/{}",
            m_.id
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect::<String>()
        );
        let tid = if m_.id.is_empty() {
            "/org/mpris/MediaPlayer2/TrackList/NoTrack".to_string()
        } else {
            tid
        };
        if let Ok(p) = ObjectPath::try_from(tid)
            && let Ok(v) = OwnedValue::try_from(Value::from(p))
        {
            m.insert("mpris:trackid".into(), v);
        }
        let mut put = |k: &str, v: Value<'_>| {
            if let Ok(v) = OwnedValue::try_from(v) {
                m.insert(k.into(), v);
            }
        };
        if !m_.id.is_empty() {
            put("xesam:title", Value::from(m_.title.clone()));
            put("xesam:artist", Value::from(m_.artists.clone()));
            put("xesam:album", Value::from(m_.album.clone()));
            put("mpris:length", Value::from(m_.length_us));
            if !m_.art.is_empty() {
                put("mpris:artUrl", Value::from(m_.art.clone()));
            }
        }
        m
    }
    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.volume
    }
    #[zbus(property)]
    fn set_volume(&mut self, v: f64) {
        let _ = self.tx.send(Ctl::Volume(v.clamp(0.0, 1.0)));
    }
    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.pos_us
    }
    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.has_next
    }
    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.has_prev
    }
    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_seek(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
}

#[derive(Clone)]
pub struct Mpris {
    conn: Connection,
}

const PATH: &str = "/org/mpris/MediaPlayer2";

impl Mpris {
    pub async fn start() -> zbus::Result<(Mpris, mpsc::UnboundedReceiver<Ctl>)> {
        let (tx, rx) = mpsc::unbounded_channel();
        let conn = zbus::connection::Builder::session()?
            .name(format!(
                "org.mpris.MediaPlayer2.korimako.instance{}",
                std::process::id()
            ))?
            .serve_at(PATH, Root { tx: tx.clone() })?
            .serve_at(
                PATH,
                PlayerIface {
                    tx,
                    status: "Stopped".into(),
                    meta: Meta::default(),
                    pos_us: 0,
                    volume: 1.0,
                    has_next: false,
                    has_prev: false,
                },
            )?
            .build()
            .await?;
        Ok((Mpris { conn }, rx))
    }

    pub async fn update(&self, status: &str, meta: Option<Meta>, has_next: bool, has_prev: bool) {
        let Ok(r) = self
            .conn
            .object_server()
            .interface::<_, PlayerIface>(PATH)
            .await
        else {
            return;
        };
        let mut g = r.get_mut().await;
        let em = r.signal_emitter();
        if g.status != status {
            g.status = status.to_string();
            let _ = g.playback_status_changed(em).await;
        }
        if let Some(m) = meta {
            g.meta = m;
            let _ = g.metadata_changed(em).await;
        }
        if g.has_next != has_next || g.has_prev != has_prev {
            g.has_next = has_next;
            g.has_prev = has_prev;
            let _ = g.can_go_next_changed(em).await;
            let _ = g.can_go_previous_changed(em).await;
        }
    }

    pub async fn position(&self, us: i64, seeked: bool) {
        let Ok(r) = self
            .conn
            .object_server()
            .interface::<_, PlayerIface>(PATH)
            .await
        else {
            return;
        };
        let mut g = r.get_mut().await;
        g.pos_us = us;
        if seeked {
            let _ = PlayerIface::seeked(r.signal_emitter(), us).await;
        }
    }

    pub async fn volume(&self, v: f64) {
        let Ok(r) = self
            .conn
            .object_server()
            .interface::<_, PlayerIface>(PATH)
            .await
        else {
            return;
        };
        let mut g = r.get_mut().await;
        if (g.volume - v).abs() > 0.001 {
            g.volume = v;
            let _ = g.volume_changed(r.signal_emitter()).await;
        }
    }
}
