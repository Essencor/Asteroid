use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use tokio::sync::mpsc;
use windows::Foundation::{TimeSpan, TypedEventHandler, Uri};
use windows::Media::Playback::MediaPlayer;
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs,
    SystemMediaTransportControls, SystemMediaTransportControlsButton,
    SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::Streams::RandomAccessStreamReference;
use windows::core::HSTRING;

pub use crate::media::{Ctl, Meta};

enum Msg {
    Update {
        status: String,
        meta: Option<Meta>,
        has_next: bool,
        has_prev: bool,
    },
    Position(i64, bool),
}

#[derive(Clone)]
pub struct Mpris {
    tx: std_mpsc::Sender<Msg>,
}

impl Mpris {
    pub async fn start() -> Result<(Mpris, mpsc::UnboundedReceiver<Ctl>)> {
        let (ctl_tx, ctl_rx) = mpsc::unbounded_channel();
        let (tx, rx) = std_mpsc::channel();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("smtc".into())
            .spawn(move || {
                let _ = unsafe {
                    windows::Win32::System::WinRT::RoInitialize(
                        windows::Win32::System::WinRT::RO_INIT_MULTITHREADED,
                    )
                };
                match Session::new(ctl_tx) {
                    Ok(s) => {
                        let _ = ready_tx.send(Ok(()));
                        s.run(rx);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(anyhow!("media controls: {e}")));
                    }
                }
            })?;
        ready_rx.await??;
        Ok((Mpris { tx }, ctl_rx))
    }

    pub async fn update(&self, status: &str, meta: Option<Meta>, has_next: bool, has_prev: bool) {
        let _ = self.tx.send(Msg::Update {
            status: status.to_string(),
            meta,
            has_next,
            has_prev,
        });
    }

    pub async fn position(&self, us: i64, seeked: bool) {
        let _ = self.tx.send(Msg::Position(us, seeked));
    }

    pub async fn volume(&self, _v: f64) {}
}

struct Session {
    _player: MediaPlayer,
    smtc: SystemMediaTransportControls,
    length_us: i64,
    last_pos: Option<Instant>,
}

impl Session {
    fn new(tx: mpsc::UnboundedSender<Ctl>) -> windows::core::Result<Self> {
        let player = MediaPlayer::new()?;
        player.CommandManager()?.SetIsEnabled(false)?;
        let smtc = player.SystemMediaTransportControls()?;
        smtc.SetIsEnabled(true)?;
        smtc.SetIsPlayEnabled(true)?;
        smtc.SetIsPauseEnabled(true)?;
        smtc.SetIsStopEnabled(true)?;
        smtc.SetIsNextEnabled(false)?;
        smtc.SetIsPreviousEnabled(false)?;
        smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed)?;
        let t = tx.clone();
        smtc.ButtonPressed(&TypedEventHandler::<
            SystemMediaTransportControls,
            SystemMediaTransportControlsButtonPressedEventArgs,
        >::new(move |_, args| {
            if let Some(a) = args.as_ref() {
                let c = match a.Button()? {
                    SystemMediaTransportControlsButton::Play => Some(Ctl::Play),
                    SystemMediaTransportControlsButton::Pause => Some(Ctl::Pause),
                    SystemMediaTransportControlsButton::Stop => Some(Ctl::Stop),
                    SystemMediaTransportControlsButton::Next => Some(Ctl::Next),
                    SystemMediaTransportControlsButton::Previous => Some(Ctl::Prev),
                    _ => None,
                };
                if let Some(c) = c {
                    let _ = t.send(c);
                }
            }
            Ok(())
        }))?;
        smtc.PlaybackPositionChangeRequested(&TypedEventHandler::<
            SystemMediaTransportControls,
            PlaybackPositionChangeRequestedEventArgs,
        >::new(move |_, args| {
            if let Some(a) = args.as_ref() {
                let _ = tx.send(Ctl::SetPos(a.RequestedPlaybackPosition()?.Duration / 10));
            }
            Ok(())
        }))?;
        Ok(Session {
            _player: player,
            smtc,
            length_us: 0,
            last_pos: None,
        })
    }

    fn run(mut self, rx: std_mpsc::Receiver<Msg>) {
        while let Ok(m) = rx.recv() {
            let _ = match m {
                Msg::Update {
                    status,
                    meta,
                    has_next,
                    has_prev,
                } => self.update(&status, meta, has_next, has_prev),
                Msg::Position(us, seeked) => self.position(us, seeked),
            };
        }
    }

    fn update(
        &mut self,
        status: &str,
        meta: Option<Meta>,
        has_next: bool,
        has_prev: bool,
    ) -> windows::core::Result<()> {
        let s = &self.smtc;
        s.SetPlaybackStatus(match status {
            "Playing" => MediaPlaybackStatus::Playing,
            "Paused" => MediaPlaybackStatus::Paused,
            _ => MediaPlaybackStatus::Stopped,
        })?;
        s.SetIsNextEnabled(has_next)?;
        s.SetIsPreviousEnabled(has_prev || meta.is_some())?;
        if let Some(m) = meta {
            self.length_us = m.length_us.max(0);
            let u = s.DisplayUpdater()?;
            u.ClearAll()?;
            u.SetType(MediaPlaybackType::Music)?;
            let p = u.MusicProperties()?;
            p.SetTitle(&HSTRING::from(m.title.as_str()))?;
            p.SetArtist(&HSTRING::from(m.artists.join(", ").as_str()))?;
            p.SetAlbumTitle(&HSTRING::from(m.album.as_str()))?;
            if m.art.starts_with("http") {
                if let Ok(uri) = Uri::CreateUri(&HSTRING::from(m.art.as_str())) {
                    if let Ok(r) = RandomAccessStreamReference::CreateFromUri(&uri) {
                        let _ = u.SetThumbnail(&r);
                    }
                }
            }
            u.Update()?;
            self.last_pos = None;
            self.timeline(0)?;
        }
        Ok(())
    }

    fn position(&mut self, us: i64, seeked: bool) -> windows::core::Result<()> {
        if !seeked
            && self
                .last_pos
                .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return Ok(());
        }
        self.last_pos = Some(Instant::now());
        self.timeline(us)
    }

    fn timeline(&self, us: i64) -> windows::core::Result<()> {
        let t = SystemMediaTransportControlsTimelineProperties::new()?;
        let span = |us: i64| TimeSpan {
            Duration: us.max(0) * 10,
        };
        t.SetStartTime(span(0))?;
        t.SetMinSeekTime(span(0))?;
        t.SetEndTime(span(self.length_us))?;
        t.SetMaxSeekTime(span(self.length_us))?;
        t.SetPosition(span(us.min(self.length_us)))?;
        self.smtc.UpdateTimelineProperties(&t)
    }
}
