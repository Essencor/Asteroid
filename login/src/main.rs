use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};
#[cfg(target_os = "linux")]
use tao::platform::unix::WindowExtUnix;
use tao::window::WindowBuilder;
#[cfg(target_os = "linux")]
use wry::WebViewBuilderExtUnix;
use wry::cookie::Cookie;
use wry::{WebContext, WebView, WebViewBuilder};

const START: &str = "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F";
const ORIGINS: [&str; 2] = ["https://www.youtube.com/", "https://music.youtube.com/"];
const POLL: Duration = Duration::from_secs(1);
const EXIT_CLOSED: i32 = 1;
const EXIT_FAILED: i32 = 3;
const EXIT_SAVE: i32 = 4;

fn main() {
    let dir = match std::env::args_os().nth(1) {
        Some(d) => PathBuf::from(d),
        None => fail("usage: korimako-login <folder>"),
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        fail::<()>(format!("couldn't create {}: {e}", dir.display()));
    }
    run(dir)
}

fn fail<T>(msg: impl std::fmt::Display) -> T {
    eprintln!("{msg}");
    std::process::exit(EXIT_FAILED)
}

fn run(dir: PathBuf) -> ! {
    let event_loop = EventLoop::new();
    let mut context = WebContext::new(Some(dir.join("webview")));
    let window = WindowBuilder::new()
        .with_title("Sign in to YouTube Music")
        .with_inner_size(LogicalSize::new(980.0, 720.0))
        .build(&event_loop)
        .unwrap_or_else(fail);
    let builder = WebViewBuilder::new_with_web_context(&mut context).with_url(START);
    #[cfg(target_os = "linux")]
    let webview = match window.default_vbox() {
        Some(vbox) => builder.build_gtk(vbox).unwrap_or_else(fail),
        None => fail("the window has no GTK container"),
    };
    #[cfg(not(target_os = "linux"))]
    let webview = builder.build(&window).unwrap_or_else(fail);

    let id = window.id();
    let mut next = Instant::now() + POLL;
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::WaitUntil(next);
        match event {
            Event::NewEvents(StartCause::Init | StartCause::ResumeTimeReached { .. }) => {
                if let Some(cookies) = signed_in(&webview) {
                    if let Err(e) = save(&dir, &cookies) {
                        eprintln!("couldn't save the cookies: {e}");
                        std::process::exit(EXIT_SAVE);
                    }
                    std::process::exit(0);
                }
                next = Instant::now() + POLL;
                *flow = ControlFlow::WaitUntil(next);
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } if window_id == id => std::process::exit(EXIT_CLOSED),
            _ => {}
        }
    })
}

fn signed_in(webview: &WebView) -> Option<Vec<Cookie<'static>>> {
    let mut all: Vec<Cookie<'static>> = Vec::new();
    for origin in ORIGINS {
        for c in webview.cookies_for_url(origin).ok()? {
            let known = all
                .iter()
                .any(|x| x.name() == c.name() && x.domain() == c.domain() && x.path() == c.path());
            if !known {
                all.push(c);
            }
        }
    }
    all.iter()
        .any(|c| c.name() == "SAPISID" || c.name() == "__Secure-3PAPISID")
        .then_some(all)
}

fn netscape(cookies: &[Cookie<'static>]) -> String {
    let mut out = String::from("# Netscape HTTP Cookie File\n");
    for c in cookies {
        let host = c.domain().unwrap_or("youtube.com").trim_start_matches('.');
        let domain = if host.ends_with("youtube.com") {
            ".youtube.com".to_string()
        } else {
            format!(".{host}")
        };
        let secure = if c.secure().unwrap_or(false) {
            "TRUE"
        } else {
            "FALSE"
        };
        let expires = c
            .expires_datetime()
            .map(|t| t.unix_timestamp())
            .unwrap_or(0);
        out.push_str(&format!(
            "{domain}\tTRUE\t{}\t{secure}\t{expires}\t{}\t{}\n",
            c.path().unwrap_or("/"),
            c.name(),
            c.value()
        ));
    }
    out
}

fn save(dir: &Path, cookies: &[Cookie<'static>]) -> std::io::Result<()> {
    let part = dir.join("cookies.part");
    let _ = std::fs::remove_file(&part);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(&part)?.write_all(netscape(cookies).as_bytes())?;
    std::fs::rename(part, dir.join("cookies.txt"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_youtube_cookies_for_yt_dlp_and_korimako() {
        let c = |domain: &str, name: &str, secure: bool| {
            Cookie::build((name.to_string(), "v".to_string()))
                .domain(domain.to_string())
                .path("/")
                .secure(secure)
                .build()
        };
        let text = netscape(&[
            c("www.youtube.com", "SAPISID", true),
            c(".youtube.com", "SID", false),
        ]);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "# Netscape HTTP Cookie File");
        assert!(lines[1].starts_with(".youtube.com\tTRUE\t/\tTRUE\t"));
        assert!(lines[1].ends_with("\tSAPISID\tv"));
        assert!(lines[2].starts_with(".youtube.com\tTRUE\t/\tFALSE\t"));
        assert!(lines[2].ends_with("\tSID\tv"));
    }
}
