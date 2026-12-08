use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use futures_util::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::net::Hub;
use crate::yt::{Source, Stream};

const CHUNK: u64 = 960 << 10;

pub async fn serve(hub: Arc<Hub>) -> Result<SocketAddr> {
    let l = TcpListener::bind("127.0.0.1:0").await?;
    let addr = l.local_addr()?;
    tokio::spawn(async move {
        loop {
            let Ok((s, _)) = l.accept().await else {
                continue;
            };
            let hub = hub.clone();
            tokio::spawn(async move {
                if let Err(e) = handle(s, hub).await {
                    #[cfg(target_os = "android")]
                    crate::android_log(&format!("proxy err: {e:#}"));
                    let _ = e;
                }
            });
        }
    });
    Ok(addr)
}

async fn read_head(s: &mut TcpStream) -> std::io::Result<String> {
    let mut buf = Vec::with_capacity(1024);
    let mut b = [0u8; 1024];
    loop {
        let n = s.read(&mut b).await?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&b[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 16384 {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn parse_range(v: &str) -> Option<(u64, Option<u64>)> {
    let r = v.trim().strip_prefix("bytes=")?;
    let (a, b) = r.split_once('-')?;
    let a: u64 = a.trim().parse().ok()?;
    let b = b.trim();
    Some((a, if b.is_empty() { None } else { b.parse().ok() }))
}

async fn fetch(hub: &Hub, st: &Stream, from: u64, to: u64) -> Result<reqwest::Response> {
    if from >= CHUNK && st.ready > 0 {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let at = st.ready * 1000 + 500;
        if at > now {
            tokio::time::sleep(std::time::Duration::from_millis(at - now)).await;
        }
    }
    let mut rq = hub
        .net()
        .http
        .get(&st.url)
        .header("Range", format!("bytes={from}-{to}"));
    for (k, v) in &st.headers {
        if !k.eq_ignore_ascii_case("range") && !k.eq_ignore_ascii_case("accept-encoding") {
            rq = rq.header(k.as_str(), v.as_str());
        }
    }
    let r = rq.send().await?;
    if r.status().as_u16() == 206 || r.status().as_u16() == 200 {
        Ok(r)
    } else {
        Err(anyhow!("upstream {}", r.status()))
    }
}

async fn total_size(hub: &Hub, st: &Stream) -> Result<u64> {
    if st.size > 0 {
        return Ok(st.size);
    }
    let r = fetch(hub, st, 0, 0).await?;
    let total = r
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit('/').next())
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| anyhow!("no size"))?;
    Ok(total)
}

async fn chunk(
    hub: &Hub,
    id: &str,
    st: &mut Stream,
    from: u64,
    to: u64,
    total: u64,
) -> Result<reqwest::Response> {
    let mut last = anyhow!("stream failed");
    for attempt in 0..4 {
        match fetch(hub, st, from, to).await {
            Ok(r) => return Ok(r),
            Err(e) => {
                last = e;
                if st.source == Source::Ytdlp && attempt < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                    continue;
                }
                hub.forget(id);
                let full = match st.source {
                    Source::Ios => from >= CHUNK || attempt > 0,
                    Source::Ytdlp => {
                        hub.forget_full(id);
                        true
                    }
                };
                let n = match hub.resolve(id, full, Some(st.itag)).await {
                    Ok(n) => n,
                    Err(_) if full => hub.resolve(id, false, None).await?,
                    Err(e) => return Err(e),
                };
                if total > 0 && n.size > 0 && n.size != total {
                    return Err(anyhow!("YouTube switched to a different stream"));
                }
                *st = n;
            }
        }
    }
    Err(last)
}

async fn reply(s: &mut TcpStream, code: &str, msg: &str) -> Result<()> {
    s.write_all(format!("HTTP/1.1 {code}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{msg}", msg.len()).as_bytes()).await?;
    Ok(())
}

async fn handle(mut s: TcpStream, hub: Arc<Hub>) -> Result<()> {
    let head = read_head(&mut s).await?;
    let mut lines = head.lines();
    let first = lines.next().unwrap_or_default();
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut range = None;
    for l in lines {
        if let Some((k, v)) = l.split_once(':')
            && k.trim().eq_ignore_ascii_case("range")
        {
            range = parse_range(v);
        }
    }
    let Some(id) = path
        .strip_prefix("/yt/")
        .map(|x| x.split('?').next().unwrap_or_default().to_string())
    else {
        return reply(&mut s, "404 Not Found", "").await;
    };
    let mut st = match hub.stream(&id).await {
        Ok(st) => st,
        Err(e) => return reply(&mut s, "502 Bad Gateway", &e.to_string()).await,
    };
    let total = match total_size(&hub, &st).await {
        Ok(t) => t,
        Err(_) => {
            hub.forget(&id);
            st = match hub
                .resolve(&id, st.source == Source::Ios, Some(st.itag))
                .await
            {
                Ok(x) => x,
                Err(_) if st.source == Source::Ios => match hub.resolve(&id, false, None).await {
                    Ok(x) => x,
                    Err(e) => return reply(&mut s, "502 Bad Gateway", &e.to_string()).await,
                },
                Err(e) => return reply(&mut s, "502 Bad Gateway", &e.to_string()).await,
            };
            match total_size(&hub, &st).await {
                Ok(t) => t,
                Err(e) => return reply(&mut s, "502 Bad Gateway", &e.to_string()).await,
            }
        }
    };
    if total == 0 {
        return reply(&mut s, "502 Bad Gateway", "empty stream").await;
    }
    let (start, end) = match range {
        Some((a, b)) => (a, b.unwrap_or(total - 1).min(total - 1)),
        None => (0, total - 1),
    };
    if start > end {
        s.write_all(format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await?;
        return Ok(());
    }
    let mime = st
        .mime
        .split(';')
        .next()
        .unwrap_or("audio/webm")
        .to_string();
    let mut out = if range.is_some() {
        format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{total}\r\n")
    } else {
        "HTTP/1.1 200 OK\r\n".to_string()
    };
    out.push_str(&format!("Content-Type: {mime}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", end - start + 1));
    s.write_all(out.as_bytes()).await?;
    if method == "HEAD" {
        return Ok(());
    }
    if range.is_none() && st.source == Source::Ios {
        let mut rq = hub.net().http.get(&st.url);
        for (k, v) in &st.headers {
            if !k.eq_ignore_ascii_case("range") && !k.eq_ignore_ascii_case("accept-encoding") {
                rq = rq.header(k.as_str(), v.as_str());
            }
        }
        let r = rq.send().await?;
        if r.status().is_success() {
            let mut body = r.bytes_stream();
            while let Some(c) = body.next().await {
                let c = c?;
                s.write_all(&c).await?;
            }
            return Ok(());
        }
        return Err(anyhow!("upstream {}", r.status()));
    }
    let mut pos = start;
    while pos <= end {
        let to = ((pos / CHUNK + 1) * CHUNK - 1).min(end);
        let r = chunk(&hub, &id, &mut st, pos, to, total).await?;
        let mut body = r.bytes_stream();
        while let Some(c) = body.next().await {
            let c = c?;
            let take = c.len().min((to - pos + 1) as usize);
            s.write_all(&c[..take]).await?;
            pos += take as u64;
            if pos > to {
                break;
            }
        }
        if pos <= to {
            continue;
        }
    }
    Ok(())
}
