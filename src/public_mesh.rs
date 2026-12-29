//! Pairing-free public acceleration. No filesystem reads for serving: the only
//! upload source is a bounded, expiring RAM cache of catalog-verified recordings.
//! Private peer identities, catalogs, credentials and the playback cache are not
//! reachable from this protocol. Turning it off drops the entire network session.
use super::{
    atomic,
    community::Hub,
    sources::{self, Outcome, Work},
    storage,
};
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, SyncSender},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};
#[path = "public_mesh/discovery.rs"]
mod discovery;
#[path = "public_mesh/network.rs"]
mod network;
#[cfg(test)]
#[path = "public_mesh/tests.rs"]
mod tests;
#[path = "public_mesh/transfer.rs"]
mod transfer;
#[path = "public_mesh/wire.rs"]
mod wire;

const PORT: u16 = 49157;
const MAX_PEERS: usize = 8;
const LIMIT: u64 = 24 << 20;
const CACHE: usize = 32 << 20;
const TTL: Duration = Duration::from_secs(15 * 60);
const PART: usize = 32 * 1024;
const PROBE: u32 = u32::MAX;
type Id = [u8; 32];
type Session = [u8; 16];
type Result<T> = std::result::Result<T, ()>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Origin {
    size: u64,
    digest: Vec<u8>,
    id: Id,
}
impl Origin {
    pub(super) fn new(size: u64, digest: Vec<u8>) -> Option<Self> {
        if !(1..=LIMIT).contains(&size)
            || !matches!(digest.len(), 20 | 32)
            || digest.iter().all(|b| *b == 0)
        {
            return None;
        }
        let mut ctx = digest::Context::new(&digest::SHA256);
        ctx.update(b"Rust Music public recording 1\0");
        ctx.update(&size.to_be_bytes());
        ctx.update(&digest);
        let id = ctx.finish().as_ref().try_into().ok()?;
        Some(Self { size, digest, id })
    }
    pub(super) fn size(&self) -> u64 {
        self.size
    }
    // Use only the size and file digest obtained independently over HTTPS.
    // Some archives publish SHA-1. Never accept a digest supplied by a peer.
    fn matches(&self, bytes: &[u8]) -> bool {
        let alg = if self.digest.len() == 32 {
            &digest::SHA256
        } else {
            &digest::SHA1_FOR_LEGACY_USE_ONLY
        };
        self.size() == bytes.len() as u64 && digest::digest(alg, bytes).as_ref() == self.digest
    }
}
struct Entry {
    at: Instant,
    id: Id,
    data: Arc<[u8]>,
}
#[derive(Default)]
struct Seeds(VecDeque<Entry>);
impl Seeds {
    fn expire(&mut self, now: Instant) {
        self.0.retain(|e| now.saturating_duration_since(e.at) < TTL)
    }
    fn get(&mut self, id: &Id) -> Option<Arc<[u8]>> {
        self.expire(Instant::now());
        self.0.iter().find(|e| &e.id == id).map(|e| e.data.clone())
    }
    fn add(&mut self, id: Id, data: &[u8]) {
        if self.get(&id).is_some() {
            return;
        }
        let mut n: usize = self.0.iter().map(|e| e.data.len()).sum();
        while n + data.len() > CACHE || self.0.len() >= 12 {
            if let Some(e) = self.0.pop_front() {
                n -= e.data.len()
            } else {
                return;
            }
        }
        self.0.push_back(Entry {
            at: Instant::now(),
            id,
            data: Arc::from(data),
        });
    }
}
#[derive(Default)]
struct Totals {
    up: AtomicU64,
    down: AtomicU64,
}
struct Link {
    remote: Session,
    socket: TcpStream,
    tx: SyncSender<wire::Out>,
    outbound: bool,
}
struct Mesh {
    session: Session,
    running: AtomicBool,
    listening: AtomicBool,
    links: Mutex<BTreeMap<u64, Link>>,
    next: AtomicU64,
    candidates: Mutex<BTreeMap<SocketAddrV4, network::Candidate>>,
    seeds: Mutex<Seeds>,
    sources: Hub,
    gateways: Hub,
    traffic: Arc<Totals>,
    scheduled: Mutex<Instant>,
    flight: Mutex<Option<transfer::Flight>>,
    // Count in-progress handshakes separately from established links.
    handshakes: Mutex<BTreeMap<u64, TcpStream>>,
    connecting: Mutex<Vec<(Ipv4Addr, bool)>>,
}
impl Mesh {
    fn new(traffic: Arc<Totals>) -> Option<Arc<Self>> {
        let mut session = [0; 16];
        SystemRandom::new().fill(&mut session).ok()?;
        let m = Arc::new(Mesh {
            session,
            running: AtomicBool::new(true),
            listening: AtomicBool::new(false),
            links: Mutex::default(),
            next: AtomicU64::new(1),
            candidates: Mutex::default(),
            seeds: Mutex::default(),
            sources: Hub::default(),
            gateways: Hub::default(),
            traffic,
            scheduled: Mutex::new(Instant::now()),
            flight: Mutex::default(),
            handshakes: Mutex::default(),
            connecting: Mutex::default(),
        });
        m.sources.enable(true);
        m.gateways.enable(true);
        Some(m)
    }
    fn active(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }
    fn stop(&self) {
        self.running.store(false, Ordering::Release);
        self.listening.store(false, Ordering::Release);
        for socket in self.handshakes.lock().unwrap().values() {
            let _ = socket.shutdown(Shutdown::Both);
        }
        self.links.lock().unwrap().retain(|_, link| {
            let _ = link.socket.shutdown(Shutdown::Both);
            false
        });
        self.seeds.lock().unwrap().0.clear();
        self.sources.enable(false);
        self.gateways.enable(false);
    }
    fn seed(&self, origin: &Origin, bytes: &[u8]) {
        if !self.active() || !origin.matches(bytes) {
            return;
        }
        let mut cache = self.seeds.lock().unwrap();
        if self.active() {
            cache.add(origin.id, bytes)
        }
    }
}
struct Control {
    path: PathBuf,
    persist_failed: bool,
    enabled: bool,
    mobile: bool,
    foreground: bool,
    wifi: bool,
    low: bool,
    mesh: Option<Arc<Mesh>>,
    traffic: Arc<Totals>,
}
impl Control {
    fn load(path: &Path, mobile: bool) -> Self {
        // A missing file is a new installation or a pre-0.7.2 profile.
        // Corruption or a permissions error must never re-enable an opt-out.
        let enabled = match fs::read(path) {
            Ok(b) => b == b"true",
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        };
        Self {
            path: path.to_owned(),
            persist_failed: false,
            enabled,
            mobile,
            foreground: !mobile,
            wifi: !mobile,
            low: false,
            mesh: None,
            traffic: Arc::default(),
        }
    }
    fn blocked(&self) -> Option<&'static str> {
        if !self.enabled {
            Some(if self.persist_failed {
                "本次已关闭 · 无法保存设置"
            } else {
                "公共加速已关闭"
            })
        } else if self.mobile && !self.foreground {
            Some("已暂停 · 等待回到前台")
        } else if self.mobile && !self.wifi {
            Some("已暂停 · 等待 Wi-Fi 或有线网络")
        } else if self.mobile && self.low {
            Some("已暂停 · 系统正在省电")
        } else {
            None
        }
    }
    fn set(&mut self, on: bool) -> std::result::Result<(), &'static str> {
        if self.enabled == on && !self.persist_failed {
            return Ok(());
        }
        if !on {
            self.enabled = false;
            self.reconcile()
        }
        let save = || {
            if let Some(dir) = self.path.parent() {
                fs::create_dir_all(dir)?
            }
            atomic(&self.path, if on { b"true" } else { b"false" })
        };
        if save().is_err() {
            self.persist_failed = true;
            return if on {
                Err("无法保存公共加速设置")
            } else {
                Ok(())
            };
        }
        self.persist_failed = false;
        self.enabled = on;
        Ok(())
    }
    fn reconcile(&mut self) {
        if self.blocked().is_some() {
            if let Some(m) = self.mesh.take() {
                m.stop()
            }
        } else if self.mesh.as_ref().is_none_or(|m| !m.active()) {
            self.mesh = Mesh::new(self.traffic.clone());
            if let Some(m) = &self.mesh {
                // All unit tests use isolated loopback sessions.
                if !cfg!(test) {
                    m.start()
                }
            }
        }
    }
    fn status(&self, out: &mut Value) {
        let n = self
            .mesh
            .as_ref()
            .map_or(0, |m| m.links.lock().unwrap().len());
        let listening = self
            .mesh
            .as_ref()
            .is_some_and(|m| m.listening.load(Ordering::Acquire));
        let status = self.blocked().unwrap_or_else(|| {
            if self.mesh.as_ref().is_none_or(|m| !m.active()) {
                "启动失败 · 使用原站"
            } else if n > 0 {
                "已连接 · 自动加速"
            } else if !listening {
                "仅出站发现 · 原站可用"
            } else {
                "正在发现节点 · 无节点时直连原站"
            }
        });
        out["mesh_enabled"] = self.enabled.into();
        out["mesh_status"] = status.into();
        out["mesh_peers"] = n.into();
        out["mesh_up"] = self.traffic.up.load(Ordering::Relaxed).into();
        out["mesh_down"] = self.traffic.down.load(Ordering::Relaxed).into();
        out["mesh_lan"] = listening.into();
    }
}
static CONTROL: OnceLock<Mutex<Control>> = OnceLock::new();
pub(super) fn control(args: &Value, out: &mut Value) -> std::result::Result<(), String> {
    let c = CONTROL.get_or_init(|| {
        Mutex::new(Control::load(
            &storage::cache_dir().with_file_name("public-mesh.json"),
            cfg!(any(target_os = "android", target_os = "ios")),
        ))
    });
    let mut c = c.lock().unwrap();
    match args["action"].as_str() {
        Some("mesh_enabled") => c.set(args["on"].as_bool().ok_or("缺少公共加速开关")?)?,
        Some("env") => {
            c.foreground = args["foreground"] == true;
            c.wifi = args["wifi"] == true;
            c.low = args["low"] == true;
        }
        Some("mesh_found") => {
            if let Some(m) = &c.mesh {
                if let Some(addr) = args["id"].as_str().and_then(|a| a.parse().ok()) {
                    m.found(addr, true)
                }
            }
            return Ok(());
        }
        _ => (),
    }
    c.reconcile();
    c.status(out);
    Ok(())
}
fn current() -> Option<Arc<Mesh>> {
    CONTROL
        .get()?
        .lock()
        .ok()?
        .mesh
        .as_ref()
        .filter(|m| m.active())
        .cloned()
}
pub(super) fn active() -> bool {
    current().is_some()
}
pub(super) fn seed(origin: &Origin, bytes: &[u8]) {
    if let Some(m) = current() {
        m.seed(origin, bytes)
    }
}
pub(super) fn fetch(
    origin: &Origin,
    w: &Work,
    seconds: u64,
    direct: impl FnOnce() -> Option<Vec<u8>>,
    race: impl FnOnce(Arc<AtomicBool>, &mut dyn FnMut(&[u8])) -> Option<Vec<u8>> + Send + 'static,
) -> Option<Vec<u8>> {
    let Some(m) = current() else { return direct() };
    m.fetch(origin, w, seconds, direct, race)
}
pub(super) fn record(i: usize, out: Outcome, start: Instant, end: Instant) {
    if let Some(m) = current() {
        m.sources.record(i, out, start, end)
    }
}
pub(super) fn penalty(i: usize, now: Instant) -> u64 {
    current().map_or(0, |m| m.sources.comparative_penalty(i, now))
}
pub(crate) fn gateway(i: usize, success: bool, start: Instant) {
    if let Some(m) = current() {
        m.gateways.record(
            i,
            if success {
                Outcome::Success
            } else {
                Outcome::Failed
            },
            start,
            Instant::now(),
        )
    }
}
pub(crate) fn prefer_second() -> bool {
    let Some(m) = current() else { return false };
    if !sources::options().2 {
        return false;
    }
    let now = Instant::now();
    m.gateways.prefer(1, 0, now)
}

// Slots 0 and 1 are resolver hosts. The two remaining slots carry only
// aggregated primary-catalog latency. They do not identify tracks or users.
fn catalog_slot(platform: super::Platform) -> Option<usize> {
    match platform {
        super::Platform::Kuwo => Some(2),
        super::Platform::Netease => Some(3),
        _ => None,
    }
}
pub(super) fn catalog_sample(platform: super::Platform, outcome: Outcome, start: Instant) {
    if let (Some(m), Some(slot)) = (current(), catalog_slot(platform)) {
        m.gateways.record(slot, outcome, start, Instant::now());
    }
}
pub(super) fn prefer_alt_catalog() -> bool {
    current().is_some_and(|m| sources::options().2 && m.gateways.prefer(3, 2, Instant::now()))
}
