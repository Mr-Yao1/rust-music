//! Discovery is only a hint. Sessions become usable after a separate encrypted
//! handshake. A single connection can carry requests in either direction.
use super::*;
use std::net::SocketAddr;
pub(super) struct Candidate {
    seen: Instant,
    retry: Instant,
    delay: u64,
}
fn local(ip: Ipv4Addr) -> bool {
    ip.is_private() && !matches!(ip.octets()[3], 0 | 255)
}
impl Mesh {
    pub(super) fn found(&self, addr: SocketAddrV4, lan: bool) {
        if !self.active()
            || addr.port() != PORT
            || !(if lan {
                local(*addr.ip())
            } else {
                discovery::allowed(addr)
            })
        {
            return;
        }
        let mut q = self.candidates.lock().unwrap();
        let now = Instant::now();
        q.retain(|_, v| now.saturating_duration_since(v.seen) < Duration::from_secs(720));
        if let Some(c) = q.get_mut(&addr) {
            c.seen = now
        } else if q.len() < 96 && (!lan || q.keys().filter(|a| local(*a.ip())).count() < 24) {
            q.insert(
                addr,
                Candidate {
                    seen: now,
                    retry: now,
                    delay: 10,
                },
            );
        }
    }
    fn dial_next(self: &Arc<Self>) {
        let now = Instant::now();
        let links = self.links.lock().unwrap();
        let full = links.len() >= MAX_PEERS;
        let live_ips: Vec<_> = links
            .values()
            .filter_map(|l| l.socket.peer_addr().ok().map(|a| a.ip()))
            .collect();
        drop(links);
        let mut q = self.candidates.lock().unwrap();
        // NSD and Bonjour may only notify us once. An established connection
        // keeps its discovery record fresh even while all slots are occupied.
        q.retain(|addr, c| {
            if live_ips.contains(&std::net::IpAddr::V4(*addr.ip())) {
                c.seen = now;
                c.retry = now;
                c.delay = 10;
            }
            now.saturating_duration_since(c.seen) < Duration::from_secs(720)
        });
        if full {
            return;
        }
        let Some((addr, _)) = q
            .iter()
            .filter(|(addr, c)| {
                c.retry <= now && !live_ips.contains(&std::net::IpAddr::V4(*addr.ip()))
            })
            .min_by_key(|(_, c)| c.retry)
        else {
            return;
        };
        let remote = *addr;
        drop(q);
        self.connect(remote, None)
    }
    fn connect(self: &Arc<Self>, addr: SocketAddrV4, socket: Option<TcpStream>) {
        let ip = *addr.ip();
        let outbound = socket.is_none();
        if !self.active() || (!local(ip) && !discovery::allowed(SocketAddrV4::new(ip, PORT))) {
            return;
        }
        {
            let mut q = self.connecting.lock().unwrap();
            if q.len() >= 4 || q.contains(&(ip, outbound)) {
                return;
            }
            let links = self.links.lock().unwrap();
            if links.len() >= MAX_PEERS
                || (!outbound && links.values().filter(|l| !l.outbound).count() >= MAX_PEERS - 2)
                || links
                    .values()
                    .any(|l| l.socket.peer_addr().is_ok_and(|a| a.ip() == ip))
            {
                return;
            }
            q.push((ip, outbound));
        }
        let m = self.clone();
        if thread::Builder::new()
            .name("public-link".into())
            .spawn(move || {
                let start = || {
                    if !m.active() {
                        return Err(());
                    }
                    let s = match socket {
                        Some(s) => s,
                        None => {
                            TcpStream::connect_timeout(&addr.into(), Duration::from_millis(1800))
                                .map_err(|_| ())?
                        }
                    };
                    m.handshake(s, outbound)
                };
                let session = start();
                m.connecting
                    .lock()
                    .unwrap()
                    .retain(|i| *i != (ip, outbound));
                if let Ok(link) = session {
                    link.serve(&m)
                }
            })
            .is_err()
        {
            self.connecting
                .lock()
                .unwrap()
                .retain(|i| *i != (ip, outbound))
        } else if outbound {
            // Only charge a retry for a dial we actually started.
            if let Some(c) = self.candidates.lock().unwrap().get_mut(&addr) {
                c.retry = Instant::now() + Duration::from_secs(c.delay);
                c.delay = (2 * c.delay).min(240);
            }
        }
    }
    pub(super) fn start(self: &Arc<Self>) {
        let mesh = self.clone();
        if thread::Builder::new()
            .name("public-mesh".into())
            .spawn(move || mesh.run())
            .is_err()
        {
            self.stop()
        }
    }
    fn run(self: Arc<Self>) {
        let m = self.clone();
        let _ = thread::Builder::new()
            .name("public-discovery".into())
            .spawn(move || {
                discovery::run(
                    || m.active(),
                    |a| m.found(a, false),
                    || m.listening.load(Ordering::Acquire),
                )
            });
        let mut listener = None;
        let mut retry = Instant::now();
        let mut dial = Instant::now();
        let mut housekeeping = Instant::now();
        while self.active() {
            let now = Instant::now();
            if listener.is_none() && now >= retry {
                retry = now + Duration::from_secs(10);
                if let Ok(s) = TcpListener::bind((Ipv4Addr::UNSPECIFIED, PORT)) {
                    if s.set_nonblocking(true).is_ok() && self.active() {
                        listener = Some(s);
                        self.listening.store(true, Ordering::Release);
                        #[cfg(all(windows, feature = "desktop-discovery"))]
                        {
                            let m = self.clone();
                            let _ =
                                thread::Builder::new()
                                    .name("public-lan".into())
                                    .spawn(move || {
                                        let _ = browse(&m);
                                    });
                        }
                    }
                }
            }
            if let Some(s) = &listener {
                // Cap inbound work even on a busy public address.
                for _ in 0..2 {
                    let Ok((incoming, SocketAddr::V4(a))) = s.accept() else {
                        break;
                    };
                    self.connect(a, Some(incoming))
                }
            }
            if now >= dial {
                dial = now + Duration::from_millis(800);
                self.dial_next()
            }
            if now >= housekeeping {
                housekeeping = now + Duration::from_secs(30);
                self.seeds.lock().unwrap().expire(now)
            }
            thread::sleep(Duration::from_millis(160));
        }
        self.listening.store(false, Ordering::Release);
    }
}
#[cfg(all(windows, feature = "desktop-discovery"))]
fn browse(m: &Mesh) -> Result<()> {
    use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
    const KIND: &str = "_rmpub1._tcp.local.";
    if !m.active() {
        return Ok(());
    }
    let service = ServiceDaemon::new().map_err(|_| ())?;
    let _ = service.disable_interface(IfKind::IPv6);
    let result = (|| {
        let name = format!(
            "RMP-{:016x}",
            u64::from_be_bytes(m.session[..8].try_into().unwrap())
        );
        let info = ServiceInfo::new(KIND, &name, &format!("{name}.local."), "", PORT, None)
            .map_err(|_| ())?
            .enable_addr_auto();
        let full = info.get_fullname().to_owned();
        if !m.active() {
            return Ok(());
        }
        service.register(info).map_err(|_| ())?;
        let rx = service.browse(KIND).map_err(|_| ())?;
        while m.active() {
            if let Ok(ServiceEvent::ServiceResolved(peer)) =
                rx.recv_timeout(Duration::from_millis(300))
            {
                if peer.fullname != full
                    && peer.fullname.starts_with("RMP-")
                    && peer.get_port() == PORT
                {
                    for ip in peer.get_addresses_v4() {
                        m.found(SocketAddrV4::new(ip, PORT), true)
                    }
                }
            }
        }
        let _ = service.stop_browse(KIND);
        let _ = service.unregister(&full);
        Ok(())
    })();
    let _ = service.shutdown();
    result
}
