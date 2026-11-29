use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use boringtun::noise::{Tunn, TunnResult};
use boringtun::x25519::{PublicKey, StaticSecret};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium};
use smoltcp::socket::tcp;
use smoltcp::time::Instant as SInstant;
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr, Ipv4Address, Ipv6Address};
use tokio::net::UdpSocket;
use tokio::sync::{Notify, mpsc, oneshot};

const MTU: usize = 1280;
const RX_BUF: usize = 1 << 20;
const TX_BUF: usize = 256 << 10;

pub struct Params {
    pub secret: StaticSecret,
    pub peer: PublicKey,
    pub endpoints: Vec<SocketAddr>,
    pub v4: Ipv4Addr,
    pub v6: Option<Ipv6Addr>,
    pub reserved: [u8; 3],
}

pub struct Conn {
    pub tx: mpsc::Sender<Vec<u8>>,
    pub rx: mpsc::Receiver<Vec<u8>>,
    pub wake: Arc<Notify>,
}

struct Dial {
    addr: SocketAddr,
    reply: oneshot::Sender<io::Result<Conn>>,
}

#[derive(Clone)]
pub struct Stack {
    dial: mpsc::Sender<Dial>,
    pub wake: Arc<Notify>,
}

impl Stack {
    pub async fn spawn(p: Params) -> Result<Stack> {
        let udp = UdpSocket::bind("0.0.0.0:0").await?;
        udp.connect(p.endpoints[0]).await?;
        let (dial_tx, dial_rx) = mpsc::channel(64);
        let wake = Arc::new(Notify::new());
        let w = wake.clone();
        let (ready_tx, ready_rx) = oneshot::channel();
        tokio::spawn(async move {
            if let Err(e) = run(p, udp, dial_rx, w, ready_tx).await {
                eprintln!("korimako: warp stack stopped: {e}");
            }
        });
        tokio::time::timeout(Duration::from_secs(20), ready_rx)
            .await
            .map_err(|_| anyhow::anyhow!("warp handshake timed out"))?
            .map_err(|_| anyhow::anyhow!("warp stack failed"))?;
        Ok(Stack {
            dial: dial_tx,
            wake,
        })
    }

    pub async fn connect(&self, addr: SocketAddr) -> io::Result<Conn> {
        let (reply, rx) = oneshot::channel();
        self.dial
            .send(Dial { addr, reply })
            .await
            .map_err(|_| io::Error::other("warp stack closed"))?;
        self.wake.notify_one();
        match tokio::time::timeout(Duration::from_secs(15), rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(io::Error::other("warp stack closed")),
            Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "connect timed out")),
        }
    }
}

#[derive(Default)]
struct VirtDev {
    rx: VecDeque<Vec<u8>>,
    tx: VecDeque<Vec<u8>>,
}

struct RxTok(Vec<u8>);
struct TxTok<'a>(&'a mut VecDeque<Vec<u8>>);

impl smoltcp::phy::RxToken for RxTok {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl smoltcp::phy::TxToken for TxTok<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut buf = vec![0u8; len];
        let r = f(&mut buf);
        self.0.push_back(buf);
        r
    }
}

impl Device for VirtDev {
    type RxToken<'a> = RxTok;
    type TxToken<'a> = TxTok<'a>;

    fn receive(&mut self, _: SInstant) -> Option<(RxTok, TxTok<'_>)> {
        let p = self.rx.pop_front()?;
        Some((RxTok(p), TxTok(&mut self.tx)))
    }

    fn transmit(&mut self, _: SInstant) -> Option<TxTok<'_>> {
        Some(TxTok(&mut self.tx))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ip;
        c.max_transmission_unit = MTU;
        c
    }
}

struct Slot {
    handle: SocketHandle,
    to_client: Option<mpsc::Sender<Vec<u8>>>,
    from_client: mpsc::Receiver<Vec<u8>>,
    pending: Vec<u8>,
    off: usize,
    reply: Option<(oneshot::Sender<io::Result<Conn>>, Conn)>,
    client_done: bool,
    opened: bool,
}

struct Wg {
    tunn: Tunn,
    udp: UdpSocket,
    reserved: [u8; 3],
    buf: Vec<u8>,
}

impl Wg {
    async fn send(&self, pkt: &mut [u8]) {
        if pkt.len() >= 4 {
            pkt[1..4].copy_from_slice(&self.reserved);
        }
        let _ = self.udp.send(pkt).await;
    }

    async fn encap(&mut self, ip: &[u8]) {
        let mut out = std::mem::take(&mut self.buf);
        if out.len() < ip.len() + 148 {
            out.resize(ip.len() + 148, 0);
        }
        if let TunnResult::WriteToNetwork(p) = self.tunn.encapsulate(ip, &mut out) {
            let n = p.len();
            let mut pk = out[..n].to_vec();
            self.send(&mut pk).await;
        }
        self.buf = out;
    }

    async fn initiate(&mut self) {
        let mut out = vec![0u8; 2048];
        if let TunnResult::WriteToNetwork(pk) =
            self.tunn.format_handshake_initiation(&mut out, true)
        {
            let mut pk = pk.to_vec();
            self.send(&mut pk).await;
        }
    }

    async fn timers(&mut self) {
        let mut out = vec![0u8; 2048];
        if let TunnResult::WriteToNetwork(p) = self.tunn.update_timers(&mut out) {
            let mut pk = p.to_vec();
            self.send(&mut pk).await;
        }
    }

    async fn incoming(&mut self, data: &mut [u8], dev: &mut VirtDev) -> bool {
        if data.len() >= 4 {
            data[1..4].fill(0);
        }
        let mut got = false;
        let mut out = vec![0u8; 65536];
        let mut first = true;
        loop {
            let src: &[u8] = if first { data } else { &[] };
            first = false;
            match self.tunn.decapsulate(None, src, &mut out) {
                TunnResult::WriteToNetwork(p) => {
                    let mut pk = p.to_vec();
                    self.send(&mut pk).await;
                    got = true;
                    continue;
                }
                TunnResult::WriteToTunnelV4(p, _) | TunnResult::WriteToTunnelV6(p, _) => {
                    if !p.is_empty() {
                        dev.rx.push_back(p.to_vec());
                    }
                    got = true;
                }
                TunnResult::Done | TunnResult::Err(_) => {}
            }
            break;
        }
        got
    }
}

async fn run(
    p: Params,
    udp: UdpSocket,
    mut dial_rx: mpsc::Receiver<Dial>,
    wake: Arc<Notify>,
    ready: oneshot::Sender<()>,
) -> Result<()> {
    let mut wg = Wg {
        tunn: Tunn::new(p.secret, p.peer, None, Some(25), rand_index(), None),
        udp,
        reserved: p.reserved,
        buf: vec![0u8; 4096],
    };
    let mut dev = VirtDev::default();
    let mut cfg = Config::new(HardwareAddress::Ip);
    cfg.random_seed = rand_u64();
    let mut iface = Interface::new(cfg, &mut dev, SInstant::now());
    let o = p.v4.octets();
    iface.update_ip_addrs(|a| {
        let _ = a.push(IpCidr::new(
            IpAddress::Ipv4(Ipv4Address::new(o[0], o[1], o[2], o[3])),
            32,
        ));
        if let Some(v6) = p.v6 {
            let _ = a.push(IpCidr::new(IpAddress::Ipv6(v6), 128));
        }
    });
    let _ = iface
        .routes_mut()
        .add_default_ipv4_route(Ipv4Address::new(o[0], o[1], o[2], 1));
    if p.v6.is_some() {
        let _ = iface
            .routes_mut()
            .add_default_ipv6_route(Ipv6Address::new(0xfe80, 0, 0, 0, 0, 0, 0, 1));
    }
    let mut sockets = SocketSet::new(vec![]);
    let mut slots: Vec<Slot> = Vec::new();
    let mut port: u16 = 40000 + (rand_u64() % 20000) as u16;
    let mut ready = Some(ready);

    let mut attempt = 0usize;
    let mut last_init = std::time::Instant::now();
    wg.initiate().await;

    let mut recv = vec![0u8; 65536];
    let mut timer = tokio::time::interval(Duration::from_millis(250));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let now = SInstant::now();
        let delay = iface
            .poll_delay(now, &sockets)
            .map(|d| Duration::from_micros(d.total_micros()))
            .unwrap_or(Duration::from_millis(250))
            .min(if slots.is_empty() {
                Duration::from_millis(250)
            } else {
                Duration::from_millis(5)
            });
        tokio::select! {
            r = wg.udp.recv(&mut recv) => {
                if let Ok(n) = r {
                    let mut d = recv[..n].to_vec();
                    if wg.incoming(&mut d, &mut dev).await
                        && let Some(r) = ready.take() {
                            let _ = r.send(());
                        }
                    while let Ok(n) = wg.udp.try_recv(&mut recv) {
                        let mut d = recv[..n].to_vec();
                        wg.incoming(&mut d, &mut dev).await;
                    }
                }
            }
            Some(d) = dial_rx.recv() => {
                port = if port >= 60999 { 40000 } else { port + 1 };
                let mut s = tcp::Socket::new(
                    tcp::SocketBuffer::new(vec![0; RX_BUF]),
                    tcp::SocketBuffer::new(vec![0; TX_BUF]),
                );
                s.set_nagle_enabled(false);
                s.set_keep_alive(Some(smoltcp::time::Duration::from_secs(30)));
                s.set_timeout(Some(smoltcp::time::Duration::from_secs(60)));
                let remote = match d.addr.ip() {
                    IpAddr::V4(a) => { let o = a.octets(); IpAddress::Ipv4(Ipv4Address::new(o[0], o[1], o[2], o[3])) }
                    IpAddr::V6(a) => IpAddress::Ipv6(a),
                };
                match s.connect(iface.context(), (remote, d.addr.port()), port) {
                    Ok(()) => {
                        let handle = sockets.add(s);
                        let (to_client, client_rx) = mpsc::channel(64);
                        let (client_tx, from_client) = mpsc::channel(64);
                        slots.push(Slot {
                            handle,
                            to_client: Some(to_client),
                            from_client,
                            pending: Vec::new(),
                            off: 0,
                            reply: Some((d.reply, Conn { tx: client_tx, rx: client_rx, wake: wake.clone() })),
                            client_done: false,
                            opened: false,
                        });
                    }
                    Err(e) => { let _ = d.reply.send(Err(io::Error::other(format!("{e:?}")))); }
                }
            }
            _ = timer.tick() => {
                wg.timers().await;
                if ready.is_some() && last_init.elapsed() >= Duration::from_millis(1200) {
                    attempt += 1;
                    if attempt.is_multiple_of(2) {
                        let ep = p.endpoints[(attempt / 2) % p.endpoints.len()];
                        let _ = wg.udp.connect(ep).await;
                    }
                    last_init = std::time::Instant::now();
                    wg.initiate().await;
                }
            }
            _ = wake.notified() => {}
            _ = tokio::time::sleep(delay) => {}
        }

        for _ in 0..2 {
            iface.poll(SInstant::now(), &mut dev, &mut sockets);
            pump(&mut slots, &mut sockets);
            while let Some(pkt) = dev.tx.pop_front() {
                wg.encap(&pkt).await;
            }
        }
    }
}

fn pump(slots: &mut Vec<Slot>, sockets: &mut SocketSet<'_>) {
    slots.retain_mut(|sl| {
        let s = sockets.get_mut::<tcp::Socket>(sl.handle);
        let state = s.state();
        if sl.reply.is_some() {
            match state {
                tcp::State::Established => {
                    let (r, c) = sl.reply.take().unwrap();
                    sl.opened = true;
                    if r.send(Ok(c)).is_err() {
                        s.abort();
                    }
                }
                tcp::State::Closed | tcp::State::TimeWait => {
                    let (r, _) = sl.reply.take().unwrap();
                    let _ = r.send(Err(io::Error::new(
                        io::ErrorKind::ConnectionRefused,
                        "connection refused",
                    )));
                    sockets.remove(sl.handle);
                    return false;
                }
                _ => return true,
            }
        }

        if let Some(tx) = &sl.to_client {
            while s.can_recv() {
                let Ok(permit) = tx.try_reserve() else { break };
                let chunk = s.recv(|b| {
                    let n = b.len().min(64 << 10);
                    (n, b[..n].to_vec())
                });
                match chunk {
                    Ok(v) if !v.is_empty() => permit.send(v),
                    _ => break,
                }
            }
            if tx.is_closed() {
                sl.to_client = None;
                s.abort();
            } else if !s.may_recv() && !s.can_recv() && sl.opened {
                sl.to_client = None;
            }
        }

        if !sl.client_done {
            loop {
                if sl.off >= sl.pending.len() {
                    match sl.from_client.try_recv() {
                        Ok(v) => {
                            sl.pending = v;
                            sl.off = 0;
                        }
                        Err(mpsc::error::TryRecvError::Empty) => break,
                        Err(mpsc::error::TryRecvError::Disconnected) => {
                            sl.client_done = true;
                            s.close();
                            break;
                        }
                    }
                }
                if !s.can_send() {
                    break;
                }
                match s.send_slice(&sl.pending[sl.off..]) {
                    Ok(n) if n > 0 => sl.off += n,
                    _ => break,
                }
                if sl.off < sl.pending.len() {
                    break;
                }
            }
        }

        let gone = matches!(s.state(), tcp::State::Closed | tcp::State::TimeWait)
            && (sl.to_client.is_none() || !s.can_recv());
        if gone {
            sockets.remove(sl.handle);
            return false;
        }
        true
    });
}

fn rand_u64() -> u64 {
    let mut b = [0u8; 8];
    let _ = std::fs::File::open("/dev/urandom").and_then(|mut f| {
        use std::io::Read;
        f.read_exact(&mut b)
    });
    u64::from_le_bytes(b)
}

fn rand_index() -> u32 {
    let mut b = [0u8; 4];
    let _ = std::fs::File::open("/dev/urandom").and_then(|mut f| {
        use std::io::Read;
        f.read_exact(&mut b)
    });
    u32::from_le_bytes(b) >> 8
}
