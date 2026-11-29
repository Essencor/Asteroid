use std::sync::mpsc;
use std::time::Duration;

use libmpv2::events::{Event, PropertyData};
use libmpv2::{Format, Mpv};

pub enum Cmd {
    Load(String, f64),
    Pause(bool),
    Toggle,
    Seek(f64),
    Volume(f64),
    Stop,
}

#[derive(Debug, Clone)]
pub enum Evt {
    Pos(f64),
    Duration(f64),
    Paused(bool),
    Buffering(bool),
    Loaded,
    Ended,
    Failed(String),
}

#[derive(Clone)]
pub struct Player {
    tx: mpsc::Sender<Cmd>,
}

impl Player {
    pub fn spawn<F: Fn(Evt) + Send + 'static>(volume: f64, on: F) -> anyhow::Result<Player> {
        let (tx, rx) = mpsc::channel::<Cmd>();
        let (ok_tx, ok_rx) = mpsc::channel::<anyhow::Result<()>>();
        std::thread::Builder::new()
            .name("mpv".into())
            .spawn(move || {
                let mpv = match Mpv::with_initializer(|i| {
                    i.set_option("vo", "null")?;
                    i.set_option("video", "no")?;
                    i.set_option("ytdl", "no")?;
                    i.set_option("audio-display", "no")?;
                    i.set_option("terminal", "no")?;
                    i.set_option("cache", "yes")?;
                    i.set_option("demuxer-max-bytes", "64MiB")?;
                    i.set_option("audio-client-name", "korimako")?;
                    i.set_option("idle", "yes")?;
                    i.set_option("gapless-audio", "weak")?;
                    i.set_option("volume", volume)?;
                    if std::env::var_os("APPIMAGE").is_some() {
                        i.set_option("ao", "pulse,alsa,pipewire")?;
                    }
                    Ok(())
                }) {
                    Ok(m) => m,
                    Err(e) => {
                        let _ = ok_tx.send(Err(anyhow::anyhow!("mpv: {e}")));
                        return;
                    }
                };
                let _ = mpv.observe_property("time-pos", Format::Double, 1);
                let _ = mpv.observe_property("duration", Format::Double, 2);
                let _ = mpv.observe_property("pause", Format::Flag, 3);
                let _ = mpv.observe_property("paused-for-cache", Format::Flag, 4);
                let _ = ok_tx.send(Ok(()));
                let mut last_pos = -1.0f64;
                let mut active = false;
                loop {
                    loop {
                        match rx.try_recv() {
                            Ok(c) => match c {
                                Cmd::Load(url, start) => {
                                    active = true;
                                    let _ = mpv.set_property("start", format!("{start}"));
                                    let _ = mpv.command("loadfile", &[&url, "replace"]);
                                    let _ = mpv.set_property("pause", false);
                                }
                                Cmd::Pause(p) => {
                                    let _ = mpv.set_property("pause", p);
                                }
                                Cmd::Toggle => {
                                    let p: bool = mpv.get_property("pause").unwrap_or(false);
                                    let _ = mpv.set_property("pause", !p);
                                }
                                Cmd::Seek(s) => {
                                    let _ = mpv.command("seek", &[&format!("{s}"), "absolute"]);
                                }
                                Cmd::Volume(v) => {
                                    let _ = mpv.set_property("volume", v);
                                }
                                Cmd::Stop => {
                                    active = false;
                                    let _ = mpv.command("stop", &[]);
                                }
                            },
                            Err(mpsc::TryRecvError::Empty) => break,
                            Err(mpsc::TryRecvError::Disconnected) => return,
                        }
                    }
                    let Some(ev) = mpv.wait_event(0.03) else {
                        continue;
                    };
                    match ev {
                        Ok(Event::PropertyChange { name, change, .. }) => match (name, change) {
                            ("time-pos", PropertyData::Double(p)) => {
                                if (p - last_pos).abs() >= 0.2 {
                                    last_pos = p;
                                    on(Evt::Pos(p));
                                }
                            }
                            ("duration", PropertyData::Double(d)) => on(Evt::Duration(d)),
                            ("pause", PropertyData::Flag(p)) => on(Evt::Paused(p)),
                            ("paused-for-cache", PropertyData::Flag(b)) => on(Evt::Buffering(b)),
                            _ => {}
                        },
                        Ok(Event::FileLoaded) => {
                            last_pos = -1.0;
                            on(Evt::Loaded);
                        }
                        Ok(Event::EndFile(reason)) => {
                            if active && reason == 0 {
                                active = false;
                                on(Evt::Ended);
                            } else if reason == 4 {
                                active = false;
                                on(Evt::Failed("playback error".into()));
                            }
                        }
                        Err(e) => {
                            if active {
                                active = false;
                                on(Evt::Failed(e.to_string()));
                            }
                        }
                        Ok(Event::Shutdown) => return,
                        _ => {}
                    }
                }
            })?;
        ok_rx.recv_timeout(Duration::from_secs(10))??;
        Ok(Player { tx })
    }

    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }
}
