use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use anyhow::Result;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::stack::Stack;

pub async fn serve(net: Stack) -> Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                continue;
            };
            let net = net.clone();
            tokio::spawn(async move {
                let _ = handle(sock, net).await;
            });
        }
    });
    Ok(addr)
}

async fn handle(mut sock: TcpStream, net: Stack) -> std::io::Result<()> {
    sock.set_nodelay(true)?;
    let mut hdr = [0u8; 2];
    sock.read_exact(&mut hdr).await?;
    if hdr[0] != 5 {
        return Ok(());
    }
    let mut methods = vec![0u8; hdr[1] as usize];
    sock.read_exact(&mut methods).await?;
    sock.write_all(&[5, 0]).await?;
    let mut req = [0u8; 4];
    sock.read_exact(&mut req).await?;
    if req[1] != 1 {
        sock.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Ok(());
    }
    let target: Vec<SocketAddr> = match req[3] {
        1 => {
            let mut b = [0u8; 6];
            sock.read_exact(&mut b).await?;
            vec![SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(b[0], b[1], b[2], b[3])),
                u16::from_be_bytes([b[4], b[5]]),
            )]
        }
        4 => {
            let mut b = [0u8; 18];
            sock.read_exact(&mut b).await?;
            let mut ip = [0u8; 16];
            ip.copy_from_slice(&b[..16]);
            vec![SocketAddr::new(
                IpAddr::V6(Ipv6Addr::from(ip)),
                u16::from_be_bytes([b[16], b[17]]),
            )]
        }
        3 => {
            let mut l = [0u8; 1];
            sock.read_exact(&mut l).await?;
            let mut name = vec![0u8; l[0] as usize];
            sock.read_exact(&mut name).await?;
            let mut p = [0u8; 2];
            sock.read_exact(&mut p).await?;
            let host = String::from_utf8_lossy(&name).to_string();
            let port = u16::from_be_bytes(p);
            let mut v: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
                .await
                .map(|i| i.collect())
                .unwrap_or_default();
            v.sort_by_key(|a| !a.is_ipv4());
            v
        }
        _ => Vec::new(),
    };
    let mut conn = None;
    for a in target.iter().take(3) {
        if let Ok(c) = net.connect(*a).await {
            conn = Some(c);
            break;
        }
    }
    let Some(conn) = conn else {
        sock.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Ok(());
    };
    sock.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;

    let (mut rd, mut wr) = sock.into_split();
    let tx = conn.tx;
    let mut rx = conn.rx;
    let wake = conn.wake;
    let w2 = wake.clone();
    let up = tokio::spawn(async move {
        let mut buf = vec![0u8; 32 << 10];
        loop {
            match rd.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).await.is_err() {
                        break;
                    }
                    w2.notify_one();
                }
            }
        }
        drop(tx);
        w2.notify_one();
    });
    while let Some(chunk) = rx.recv().await {
        wake.notify_one();
        if wr.write_all(&chunk).await.is_err() {
            break;
        }
    }
    let _ = wr.shutdown().await;
    up.abort();
    wake.notify_one();
    Ok(())
}
