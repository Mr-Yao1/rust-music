//! The only operations accepted from the network are pairing, aggregate/catalog
//! exchange and requests for immutable pieces by digest and index.
use super::wire::Session;
use super::*;
use std::{
    io::{Read, Seek, SeekFrom},
    net::SocketAddr,
};
const TIMEOUT: &str = "配对超时，请在两台设备上重新打开配对窗口";
const AUTH: &str = "配对被取消或设备身份不匹配";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Message {
    Pair {
        name: String,
        port: u16,
    },
    Check {
        name: String,
    },
    Accept,
    Sync {
        port: u16,
        catalog: bool,
        health: bool,
    },
    Listing {
        list: Vec<Item>,
        report: Option<Report>,
    },
    Feedback {
        report: Option<Report>,
    },
    Open {
        id: String,
    },
    Manifest(Manifest),
    Read {
        index: usize,
    },
    Chunk {
        index: usize,
        length: usize,
    },
    Close,
}
struct Permit(Arc<Node>);
impl Drop for Permit {
    fn drop(&mut self) {
        let mut st = self.0.state.lock().unwrap();
        st.active = st.active.saturating_sub(1);
        drop(st);
        let _ = self.0.flush_counters();
    }
}
pub(super) struct Link {
    session: Session,
    _slot: Permit,
}
impl Node {
    fn reserve(self: &Arc<Self>) -> Result<Permit> {
        let mut s = self.state.lock().unwrap();
        if !s.online() {
            return Err(OFF);
        }
        if s.active >= s.cfg.connections {
            return Err(BUSY);
        }
        s.active += 1;
        Ok(Permit(self.clone()))
    }
    fn connect(self: &Arc<Self>, addr: SocketAddrV4, expected: Option<&str>) -> Result<Link> {
        let slot = self.reserve()?;
        if !permitted(*addr.ip(), self.state.lock().unwrap().cfg.wan) {
            return Err(DENIED);
        }
        let socket = TcpStream::connect_timeout(&SocketAddr::V4(addr), Duration::from_secs(4))
            .map_err(|_| "连接设备失败，请检查地址、端口和网络")?;
        let session = Session::handshake(socket, self.secret.get().ok_or(OFF)?, true)?;
        if let Some(pin) = expected {
            let st = self.state.lock().unwrap();
            if key(pin)? != session.key
                || !st.trusted(pin)
                || !st.online()
                || !permitted(*addr.ip(), st.cfg.wan)
            {
                return Err(AUTH);
            }
        }
        Ok(Link {
            session,
            _slot: slot,
        })
    }
    pub(super) fn serve(self: Arc<Self>, server: TcpListener, epoch: u64) {
        let mut next_sync = Instant::now() + Duration::from_secs(3);
        while self.epoch.load(Ordering::Acquire) == epoch {
            match server.accept() {
                Ok((socket, SocketAddr::V4(addr))) => {
                    {
                        let s = self.state.lock().unwrap();
                        if !permitted(*addr.ip(), s.cfg.wan)
                            || (!s.pairing()
                                && !s
                                    .cfg
                                    .peers
                                    .values()
                                    .any(|c| !c.paused && c.addr.ip() == addr.ip()))
                        {
                            continue;
                        }
                    }
                    let Ok(slot) = self.reserve() else {
                        thread::sleep(Duration::from_millis(25));
                        continue;
                    };
                    let node = self.clone();
                    let _ = thread::Builder::new()
                        .name("peer-in".into())
                        .spawn(move || {
                            let _slot = slot;
                            let _ = node.handle(socket, *addr.ip(), epoch);
                        });
                }
                Ok(_) => (),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= next_sync {
                        let auto = {
                            let st = self.state.lock().unwrap();
                            !st.cfg.peers.is_empty()
                                && (st.cfg.download || self.hub.enabled())
                                && st.progress.is_none()
                                && !st.pairing()
                        };
                        if auto {
                            let _ = self.refresh();
                        }
                        next_sync = Instant::now() + Duration::from_secs(300);
                    }
                    thread::sleep(Duration::from_millis(55));
                }
                Err(_) => {
                    self.notice("互联监听已中止，请重新开启");
                    break;
                }
            }
        }
        if self.epoch.load(Ordering::Acquire) == epoch {
            self.state.lock().unwrap().listening = false
        }
    }
    fn handle(&self, socket: TcpStream, ip: Ipv4Addr, epoch: u64) -> Result<()> {
        let mut session = Session::handshake(socket, self.secret.get().ok_or(OFF)?, false)?;
        let id = hex(&session.key);
        let request: Message = session.recv()?;
        {
            let st = self.state.lock().unwrap();
            if !st.online()
                || epoch != self.epoch.load(Ordering::Acquire)
                || !permitted(ip, st.cfg.wan)
            {
                return Err(OFF);
            }
            if !st.trusted(&id) && !matches!(request, Message::Pair { .. }) {
                return Err(AUTH);
            }
        }
        match request {
            Message::Pair { name, port } if port >= 1024 => {
                let local = {
                    let st = self.state.lock().unwrap();
                    if !st.pairing() {
                        return Err(TIMEOUT);
                    }
                    st.cfg.name.clone()
                };
                session.send(&Message::Check { name: local })?;
                let r = self.confirm(&mut session, SocketAddrV4::new(ip, port), name);
                if let Err(e) = r {
                    self.notice(e)
                }
                r
            }
            Message::Sync {
                port,
                catalog,
                health,
            } if port >= 1024 => {
                let list = {
                    let st = self.state.lock().unwrap();
                    if !st.online() || !st.trusted(&id) {
                        return Err(AUTH);
                    }
                    if catalog && st.cfg.upload {
                        st.cfg.shared.values().cloned().collect()
                    } else {
                        vec![]
                    }
                };
                let report = if health {
                    self.hub.report(Instant::now())
                } else {
                    None
                };
                let sent = report.is_some();
                session.send(&Message::Listing { list, report })?;
                let Message::Feedback { report } = session.recv()? else {
                    return Err(BAD);
                };
                let mut st = self.state.lock().unwrap();
                if !st.online() || !st.trusted(&id) {
                    return Err(DENIED);
                }
                if let Some(r) = report.filter(|_| sent) {
                    self.hub.accept(session.key, r, Instant::now());
                }
                st.presence.entry(id).or_default().seen = Some(Instant::now());
                Ok(())
            }
            Message::Open { id: file } => {
                if !self.state.lock().unwrap().allowed(&id, true) {
                    return Err(DENIED);
                }
                key(&file)?;
                let m = self.manifest(&file)?;
                let mut f = fs::File::open(m.item.file(&self.dir, true)).map_err(|_| MISSING)?;
                session.send(&Message::Manifest(m.clone()))?;
                let mut buf = vec![0; library::PIECE];
                loop {
                    session.wait_request(|| self.allow_send(&id, &file, 0, epoch))?;
                    let index = match session.recv()? {
                        Message::Read { index } => index,
                        Message::Close => return Ok(()),
                        _ => return Err(BAD),
                    };
                    let len = m.item.length(index)?;
                    {
                        let st = self.state.lock().unwrap();
                        if self.epoch.load(Ordering::Acquire) != epoch
                            || !st.allowed(&id, true)
                            || !st.cfg.shared.contains_key(&file)
                        {
                            return Err(DENIED);
                        }
                    }
                    f.seek(SeekFrom::Start((index * library::PIECE) as u64))
                        .map_err(|_| MISSING)?;
                    f.read_exact(&mut buf[..len]).map_err(|_| MISSING)?;
                    if !m.check_piece(index, &buf[..len]) {
                        return Err(MISSING);
                    }
                    session.send(&Message::Chunk { index, length: len })?;
                    for chunk in buf[..len].chunks(wire::BLOCK) {
                        self.allow_send(&id, &file, chunk.len(), epoch)?;
                        session.send_bytes(chunk)?;
                        self.count(&id, true, chunk.len());
                    }
                }
            }
            _ => Err(BAD),
        }
    }
    pub(super) fn dial(self: &Arc<Self>, addr: SocketAddrV4) -> Result<()> {
        let (name, port) = {
            let st = self.state.lock().unwrap();
            if !st.pairing() {
                return Err("请先打开配对窗口");
            }
            if st.pending.is_some() {
                return Err(BUSY);
            }
            if st.port == addr.port()
                && (addr.ip().is_loopback() || local_address(st.port) == addr.to_string())
            {
                return Err("请选择另一台设备");
            }
            (st.cfg.name.clone(), st.port)
        };
        self.notice("正在与设备建立安全连接…");
        let node = self.clone();
        thread::Builder::new()
            .name("peer-pair".into())
            .spawn(move || {
                let run = || -> Result<()> {
                    let mut link = node.connect(addr, None)?;
                    let s = &mut link.session;
                    s.send(&Message::Pair { name, port })?;
                    let Message::Check { name } = s.recv()? else {
                        return Err(AUTH);
                    };
                    node.confirm(s, addr, name)
                };
                if let Err(e) = run() {
                    node.notice(e)
                }
            })
            .map_err(|_| OFF)?;
        Ok(())
    }
    pub(super) fn decide(&self, code: &str, on: bool) -> Result<()> {
        let mut st = self.state.lock().unwrap();
        let p = st.pending.as_mut().ok_or(TIMEOUT)?;
        if p.code != code || p.until <= Instant::now() {
            return Err(TIMEOUT);
        }
        p.decision = Some(on);
        Ok(())
    }
    fn confirm(&self, session: &mut Session, addr: SocketAddrV4, name: String) -> Result<()> {
        let name = label(&name, 48);
        if name.is_empty() {
            return Err(BAD);
        }
        let until = {
            let mut st = self.state.lock().unwrap();
            if !st.pairing() {
                return Err(TIMEOUT);
            }
            if st.pending.is_some() {
                return Err(BUSY);
            }
            if st.cfg.peers.len() >= MAX_PEERS && !st.cfg.peers.contains_key(&hex(&session.key)) {
                return Err("最多配对 24 台设备");
            }
            let until = st
                .window
                .unwrap()
                .min(Instant::now() + Duration::from_secs(90));
            st.pending = Some(Pending {
                code: session.code.clone(),
                name: name.clone(),
                decision: None,
                until,
            });
            st.status = "请逐组核对双方验证码，一致后分别确认".into();
            until
        };
        let mut run = || -> Result<()> {
            let mut sent = false;
            while Instant::now() < until {
                let decision = {
                    let st = self.state.lock().unwrap();
                    if !st.pairing() {
                        return Err(TIMEOUT);
                    }
                    st.pending
                        .as_ref()
                        .filter(|p| p.code == session.code)
                        .ok_or(AUTH)?
                        .decision
                };
                if decision == Some(false) || session.ended() {
                    return Err(AUTH);
                }
                if decision == Some(true) && !sent {
                    session.send(&Message::Accept)?;
                    sent = true
                }
                if sent && session.readable() {
                    session.wait_for_peer(Duration::from_secs(6))?;
                    if !matches!(session.recv()?, Message::Accept) {
                        return Err(AUTH);
                    }
                    let id = hex(&session.key);
                    self.edit_checked(|st, c| {
                        if !st.pairing()
                            || !st.pending.as_ref().is_some_and(|p| {
                                p.code == session.code
                                    && p.decision == Some(true)
                                    && p.until > Instant::now()
                            })
                            || !permitted(*addr.ip(), c.wan)
                        {
                            return Err(OFF);
                        }
                        c.peers.insert(
                            id.clone(),
                            Contact {
                                paused: false,
                                name: name.clone(),
                                addr,
                            },
                        );
                        Ok(())
                    })?;
                    let mut st = self.state.lock().unwrap();
                    st.window = None;
                    st.discovered.clear();
                    st.presence.entry(id).or_default().seen = Some(Instant::now());
                    st.status = format!("已配对 {name}，刷新后可查看对方授权的文件");
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(80));
            }
            Err(TIMEOUT)
        };
        let result = run();
        let mut s = self.state.lock().unwrap();
        if s.pending.as_ref().is_some_and(|p| p.code == session.code) {
            s.pending = None
        }
        result
    }
    pub(super) fn refresh(self: &Arc<Self>) -> Result<()> {
        use std::sync::atomic::AtomicUsize;
        let (peers, epoch, workers) = {
            let mut s = self.state.lock().unwrap();
            if !s.online() {
                return Err(OFF);
            }
            if s.refreshing || s.progress.is_some() || s.active >= s.cfg.connections {
                return Err(BUSY);
            }
            if s.cfg.peers.is_empty() {
                return Err("尚未配对设备");
            }
            let mut peers: Vec<_> = s
                .cfg
                .peers
                .iter()
                .filter(|(id, _)| s.trusted(id))
                .map(|(id, c)| (id.clone(), c.addr))
                .collect();
            if peers.is_empty() {
                return Err("暂无可用节点，请检查暂停状态和网络范围");
            }
            // Give recently active senders priority and leave a slot for
            // playback or incoming requests when the connection cap permits.
            peers.sort_by_key(|(id, _)| std::cmp::Reverse(s.presence.get(id).and_then(|p| p.seen)));
            let free = s.cfg.connections - s.active;
            let workers = free.saturating_sub(1).clamp(1, 4).min(peers.len());
            s.refreshing = true;
            (peers, self.epoch.load(Ordering::Acquire), workers)
        };
        let node = self.clone();
        let job = thread::Builder::new()
            .name("peer-sync".into())
            .spawn(move || {
                let next = AtomicUsize::new(0);
                let connected = AtomicUsize::new(0);
                let worker = || {
                    while let Some((id, addr)) = peers.get(next.fetch_add(1, Ordering::Relaxed)) {
                        {
                            let s = node.state.lock().unwrap();
                            if !s.online()
                                || node.epoch.load(Ordering::Acquire) != epoch
                                || s.progress.is_some()
                            {
                                break;
                            }
                            if !s.trusted(id) || s.cfg.peers[id].addr != *addr {
                                continue;
                            }
                        }
                        match node.sync(id, *addr) {
                            Ok(()) => {
                                connected.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(BUSY | OFF) => break,
                            Err(_) => {
                                let mut s = node.state.lock().unwrap();
                                // Never erase an active catalog after a local
                                // capacity failure, pause, or address change.
                                if node.epoch.load(Ordering::Acquire) == epoch
                                    && s.trusted(id)
                                    && s.cfg.peers[id].addr == *addr
                                    && s.progress.is_none()
                                {
                                    if let Some(p) = s.presence.get_mut(id) {
                                        p.seen = None;
                                        p.list.clear()
                                    }
                                }
                            }
                        }
                    }
                };
                thread::scope(|scope| {
                    for _ in 1..workers {
                        let _ = thread::Builder::new()
                            .name("peer-sync-worker".into())
                            .spawn_scoped(scope, worker);
                    }
                    worker()
                });
                let mut st = node.state.lock().unwrap();
                if node.epoch.load(Ordering::Acquire) == epoch {
                    st.refreshing = false;
                    if st.progress.is_none() && !st.pairing() {
                        st.status = format!(
                            "已连接 {} / {} 台设备",
                            connected.load(Ordering::Relaxed),
                            peers.len()
                        )
                    }
                }
            });
        if job.is_err() {
            self.state.lock().unwrap().refreshing = false;
            return Err(OFF);
        }
        Ok(())
    }
    pub(super) fn sync(self: &Arc<Self>, id: &str, addr: SocketAddrV4) -> Result<()> {
        let epoch = self.epoch.load(Ordering::Acquire);
        if !self.state.lock().unwrap().trusted(id) {
            return Err(DENIED);
        }
        let mut link = self.connect(addr, Some(id))?;
        let (port, catalog) = {
            let st = self.state.lock().unwrap();
            (st.port, st.cfg.download)
        };
        link.session.send(&Message::Sync {
            port,
            catalog,
            health: self.hub.enabled(),
        })?;
        let Message::Listing { list, report } = link.session.recv()? else {
            return Err(BAD);
        };
        if list.len() > MAX_ITEMS || list.iter().any(|t| !t.valid()) {
            return Err(BAD);
        }
        {
            let st = self.state.lock().unwrap();
            if self.epoch.load(Ordering::Acquire) != epoch || !st.online() || !st.trusted(id) {
                return Err(OFF);
            }
        }
        let answer = if report.is_some() {
            self.hub.report(Instant::now())
        } else {
            None
        };
        link.session.send(&Message::Feedback { report: answer })?;
        let mut s = self.state.lock().unwrap();
        if self.epoch.load(Ordering::Acquire) != epoch || !s.online() || !s.trusted(id) {
            return Err(DENIED);
        }
        if let Some(report) = report {
            self.hub.accept(link.session.key, report, Instant::now());
        }
        let enabled = s.cfg.download;
        let p = s.presence.entry(id.into()).or_default();
        p.list = if enabled { list } else { vec![] };
        p.seen = Some(Instant::now());
        Ok(())
    }
    pub(super) fn open_file(self: &Arc<Self>, peer: &str, item: &Item) -> Result<(Link, Manifest)> {
        let endpoint = {
            let s = self.state.lock().unwrap();
            if !s.allowed(peer, false) {
                return Err(DENIED);
            }
            s.cfg.peers.get(peer).ok_or(DENIED)?.addr
        };
        let mut link = self.connect(endpoint, Some(peer))?;
        link.session.send(&Message::Open {
            id: item.id.clone(),
        })?;
        let Message::Manifest(m) = link.session.recv()? else {
            return Err(BAD);
        };
        if !m.valid(item) {
            return Err("分块清单校验失败");
        }
        link.session.wait_for_peer(Duration::from_secs(16))?;
        Ok((link, m))
    }
}
impl Link {
    pub fn read_piece(
        &mut self,
        node: &Node,
        m: &Manifest,
        index: usize,
        task: u64,
    ) -> Result<Vec<u8>> {
        let id = hex(&self.session.key);
        let size = m.item.length(index)?;
        self.session.send(&Message::Read { index })?;
        let Message::Chunk { index: i, length } = self.session.recv()? else {
            return Err(BAD);
        };
        if i != index || length != size {
            return Err(BAD);
        }
        let mut data = vec![0; size];
        for out in data.chunks_mut(wire::BLOCK) {
            node.allow_receive(&id, out.len(), task)?;
            if self.session.recv_bytes(out)? != out.len() {
                return Err(BAD);
            }
            node.count(&id, false, out.len())
        }
        if !m.check_piece(index, &data) {
            return Err("分块校验失败");
        }
        Ok(data)
    }
    pub fn close(&mut self) {
        let _ = self.session.send(&Message::Close);
    }
}

impl Node {
    pub(super) fn pause_peer(&self, id: &str, on: bool) -> Result<()> {
        let pin = key(id)?;
        self.edit(|c| {
            c.peers.get_mut(id).ok_or(DENIED)?.paused = on;
            Ok(())
        })?;
        if on {
            self.hub.forget(&pin);
            let mut s = self.state.lock().unwrap();
            if let Some(p) = s.presence.get_mut(id) {
                p.seen = None;
                p.list.clear()
            }
            s.status = "已暂停此节点的传输与统计交换".into();
        } else {
            self.notice("已恢复此节点，可刷新曲库")
        }
        Ok(())
    }
    // A changed address is committed only after the same pinned peer replies.
    pub(super) fn reconnect(self: &Arc<Self>, id: &str, address: &str) -> Result<()> {
        key(id)?;
        let (old, addr) = {
            let s = self.state.lock().unwrap();
            if !s.online() {
                return Err(OFF);
            }
            let contact = s.cfg.peers.get(id).ok_or(DENIED)?;
            if contact.paused {
                return Err("请先恢复此节点");
            }
            let address = if address.trim().is_empty() {
                contact.addr
            } else {
                endpoint(address, s.cfg.wan)?
            };
            if !permitted(*address.ip(), s.cfg.wan) {
                return Err(DENIED);
            }
            (contact.addr, address)
        };
        let node = self.clone();
        let id = id.to_owned();
        self.notice("正在核对设备身份…");
        thread::Builder::new()
            .name("peer-reconnect".into())
            .spawn(move || {
                let result = node.sync(&id, addr).and_then(|_| {
                    node.edit_checked(|s, c| {
                        if !s.online() || !permitted(*addr.ip(), c.wan) {
                            return Err(OFF);
                        }
                        let contact = c.peers.get_mut(&id).ok_or(DENIED)?;
                        if contact.paused || contact.addr != old {
                            return Err(DENIED);
                        }
                        contact.addr = addr;
                        Ok(())
                    })
                });
                node.notice(match result {
                    Ok(()) => "已连接并核对设备身份",
                    Err(e) => e,
                });
            })
            .map_err(|_| OFF)?;
        Ok(())
    }
}
