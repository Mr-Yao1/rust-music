//! Private, opt-in device links. All requests are authenticated before any
//! catalog, source aggregate or byte of a selected file can leave this process.
use super::{
    atomic,
    community::{Hub, Report},
    storage,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;
#[path = "peer/library.rs"]
mod library;
#[path = "peer/wire.rs"]
mod wire;
use library::{Item, Manifest};
#[cfg(all(windows, feature = "desktop-discovery"))]
#[path = "peer/discovery.rs"]
mod discovery;
#[path = "peer/swarm.rs"]
mod swarm;
#[cfg(test)]
#[path = "peer/tests.rs"]
mod tests;
#[path = "peer/traffic.rs"]
mod traffic;
#[path = "peer/transfer.rs"]
mod transfer;
#[path = "peer/transport.rs"]
mod transport;

type Key = [u8; 32];
type Result<T> = std::result::Result<T, &'static str>;
const PORT: u16 = 49156;
const OFF: &str = "设备互联已暂停或未开启";
const IO: &str = "保存失败，请检查空间及读写权限";
const BAD: &str = "设备信息无效";
const DENIED: &str = "未获授权，请检查配对和共享开关";
const BUSY: &str = "已有任务正在处理，请稍后再试";
const MISSING: &str = "此文件已不可用，请刷新共享曲库";
const PAIRING: Duration = Duration::from_secs(120);
const MAX_PEERS: usize = 24;
const MAX_ITEMS: usize = 80;
const MAX_FILE: u64 = 160 << 20;
fn hex(b: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(b.len() * 2);
    for v in b {
        let _ = write!(&mut out, "{v:02x}");
    }
    out
}
fn key(s: &str) -> Result<Key> {
    if s.len() != 64
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(BAD);
    }
    let mut k = [0; 32];
    for (i, b) in k.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|_| BAD)?
    }
    Ok(k)
}
fn label(s: &str, cap: usize) -> String {
    let mut out = String::new();
    for c in s.trim().chars().filter(|c| {
        !c.is_control()
            && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'/'|'\\'|'<'|'>'|'"')
    }) {
        if out.len() + c.len_utf8() > cap {
            break;
        }
        out.push(c)
    }
    out.trim().to_owned()
}
fn random_label() -> String {
    use ring::rand::SecureRandom;
    let mut nonce = [0; 3];
    let _ = ring::rand::SystemRandom::new().fill(&mut nonce);
    format!("Rust Music {}", hex(&nonce).to_uppercase())
}
fn permitted(ip: Ipv4Addr, wan: bool) -> bool {
    if ip.is_private() || ip.is_loopback() || ip.is_link_local() {
        return true;
    }
    let [a, b, _, _] = ip.octets();
    wan && a != 0 && a < 224 && !(a == 100 && (64..128).contains(&b)) && !ip.is_documentation()
}
fn endpoint(value: &str, wan: bool) -> Result<SocketAddrV4> {
    let raw = value.trim();
    let addr = raw
        .parse::<SocketAddrV4>()
        .or_else(|_| {
            raw.parse::<Ipv4Addr>()
                .map(|ip| SocketAddrV4::new(ip, PORT))
        })
        .map_err(|_| "请输入 IPv4 地址，可附加端口")?;
    if addr.port() < 1024 || !permitted(*addr.ip(), wan) {
        return Err("仅允许局域网地址及 1024 以上端口，请检查网络范围");
    }
    Ok(addr)
}

#[derive(Clone, Serialize, Deserialize)]
struct Contact {
    #[serde(default)]
    paused: bool,
    name: String,
    addr: SocketAddrV4,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Config {
    name: String,
    enabled: bool,
    upload: bool,
    download: bool,
    wan: bool,
    wifi_only: bool,
    save_power: bool,
    peers: BTreeMap<String, Contact>,
    shared: BTreeMap<String, Item>,
    saved: BTreeMap<String, Item>,
    partials: BTreeMap<String, Item>,
    up_limit: u32,
    down_limit: u32,
    connections: usize,
    quota: u32,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            name: random_label(),
            enabled: false,
            upload: false,
            download: false,
            wan: false,
            wifi_only: true,
            save_power: true,
            peers: BTreeMap::new(),
            shared: BTreeMap::new(),
            saved: BTreeMap::new(),
            partials: BTreeMap::new(),
            up_limit: 512,
            down_limit: 0,
            connections: 4,
            quota: 2,
        }
    }
}
impl Config {
    fn valid(&self) -> bool {
        !self.name.is_empty()
            && self.name == label(&self.name, 48)
            && self.peers.len() <= MAX_PEERS
            && self.peers.iter().all(|(id, c)| {
                key(id).is_ok() && c.addr.port() >= 1024 && c.name == label(&c.name, 48)
            })
            && self.shared.len() <= MAX_ITEMS
            && self.saved.len() + self.partials.len() <= 512
            && self.partials.keys().all(|k| !self.saved.contains_key(k))
            && self
                .shared
                .iter()
                .chain(&self.saved)
                .chain(&self.partials)
                .all(|(id, i)| id == &i.id && i.valid())
            && (1..=12).contains(&self.connections)
            && [0, 1, 2, 4, 8, 16].contains(&self.quota)
            && [self.up_limit, self.down_limit]
                .iter()
                .all(|v| *v == 0 || (64..=65536).contains(v))
    }
}
struct Pending {
    code: String,
    name: String,
    decision: Option<bool>,
    until: Instant,
}
#[derive(Default)]
struct Presence {
    window: traffic::Window,
    list: Vec<Item>,
    seen: Option<Instant>,
    up: u64,
    down: u64,
}
struct State {
    traffic: traffic::Traffic,
    cfg: Config,
    port: u16,
    listening: bool,
    foreground: bool,
    wifi: bool,
    low_power: bool,
    pending: Option<Pending>,
    window: Option<Instant>,
    status: String,
    refreshing: bool,
    presence: BTreeMap<String, Presence>,
    discovered: BTreeMap<SocketAddrV4, (String, Instant)>,
    progress: Option<Progress>,
    active: usize,
}
struct Progress {
    generation: Option<u64>,
    listener: Option<u64>,
    workers: usize,
    resumed: u64,
    pieces: usize,
    id: String,
    done: u64,
    total: u64,
    task: u64,
}
impl State {
    fn blocked(&self) -> &'static str {
        if !self.cfg.enabled {
            "设备互联已关闭"
        } else if !self.foreground {
            "已暂停 · 返回前台后恢复"
        } else if self.cfg.wifi_only && !self.wifi {
            "已暂停 · 等待 Wi-Fi 或有线网络"
        } else if self.cfg.save_power && self.low_power {
            "已暂停 · 系统正在省电"
        } else {
            ""
        }
    }
    fn online(&self) -> bool {
        self.listening && self.blocked().is_empty()
    }
    fn pairing(&self) -> bool {
        self.online() && self.window.is_some_and(|t| t > Instant::now())
    }
    fn trusted(&self, peer: &str) -> bool {
        self.cfg
            .peers
            .get(peer)
            .is_some_and(|c| !c.paused && permitted(*c.addr.ip(), self.cfg.wan))
    }
    fn allowed(&self, peer: &str, upload: bool) -> bool {
        self.online()
            && self.trusted(peer)
            && if upload {
                self.cfg.upload
            } else {
                self.cfg.download
            }
    }
}
pub(crate) struct Node {
    dir: PathBuf,
    secret: OnceLock<Zeroizing<Key>>,
    hub: Arc<Hub>,
    state: Mutex<State>,
    epoch: AtomicU64,
    next: AtomicU64,
    bind: SocketAddrV4,
    lifecycle: Mutex<()>,
    files: Mutex<()>,
    counters_io: Mutex<()>,
}
impl Node {
    fn load(dir: PathBuf, hub: Arc<Hub>, bind: SocketAddrV4, mobile: bool) -> Arc<Self> {
        let config = library::bytes_limited(&dir.join("node.json"), 1024 * 1024)
            .ok()
            .and_then(|d| serde_json::from_slice::<Config>(&d).ok())
            .filter(Config::valid)
            .unwrap_or_default();
        let traffic = traffic::Traffic::load(&dir);
        Arc::new(Self {
            dir,
            counters_io: Mutex::new(()),
            secret: OnceLock::new(),
            hub,
            epoch: AtomicU64::new(0),
            next: AtomicU64::new(1),
            bind,
            lifecycle: Mutex::new(()),
            files: Mutex::new(()),
            state: Mutex::new(State {
                traffic,
                cfg: config,
                port: bind.port(),
                foreground: !mobile,
                wifi: !mobile,
                low_power: false,
                listening: false,
                pending: None,
                window: None,
                status: String::new(),
                refreshing: false,
                active: 0,
                presence: BTreeMap::new(),
                discovered: BTreeMap::new(),
                progress: None,
            }),
        })
    }
    fn edit(&self, f: impl FnOnce(&mut Config) -> Result<()>) -> Result<()> {
        self.edit_checked(|_, c| f(c))
    }
    fn edit_checked(&self, f: impl FnOnce(&State, &mut Config) -> Result<()>) -> Result<()> {
        let mut s = self.state.lock().unwrap();
        let mut copy = s.cfg.clone();
        f(&s, &mut copy)?;
        if !copy.valid() {
            return Err(BAD);
        }
        // Recheck the effective quota at commit as it can change while an
        // import is being verified or copied. Allow an older over-quota
        // profile to recover by deleting files in several steps.
        if copy.quota != s.cfg.quota || library::usage(&copy) > library::usage(&s.cfg) {
            library::check_space(&copy, 0)?;
        }
        fs::create_dir_all(&self.dir).map_err(|_| IO)?;
        atomic(
            &self.dir.join("node.json"),
            &serde_json::to_vec(&copy).map_err(|_| IO)?,
        )
        .map_err(|_| IO)?;
        s.cfg = copy;
        Ok(())
    }
    fn notice(&self, msg: impl Into<String>) {
        self.state.lock().unwrap().status = msg.into()
    }
    fn identify(self: &Arc<Self>, k: Key) -> Result<()> {
        if k == [0; 32] {
            return Err(BAD);
        }
        if self.secret.get().is_some_and(|v| **v != k) {
            return Err("本机密钥已更改，请重新启动后配对");
        }
        let _ = self.secret.set(Zeroizing::new(k));
        self.reconcile()
    }
    fn mode(self: &Arc<Self>, flag: &str, on: bool) -> Result<()> {
        if flag == "enabled" && on && self.secret.get().is_none() {
            return Err("请先解锁设备密钥");
        }
        self.edit(|c| {
            match flag {
                "enabled" => c.enabled = on,
                "upload" => c.upload = on,
                "download" => c.download = on,
                "wan" => c.wan = on,
                "wifi" => c.wifi_only = on,
                "save_power" => c.save_power = on,
                _ => return Err(BAD),
            }
            Ok(())
        })?;
        if !on && matches!(flag, "enabled" | "download" | "wan") {
            let mut st = self.state.lock().unwrap();
            if flag == "wan" && st.listening {
                self.epoch.fetch_add(1, Ordering::SeqCst);
                st.listening = false;
                st.refreshing = false;
                st.pending = None;
                st.window = None;
                st.discovered.clear();
            }
            st.progress = None;
            for p in st.presence.values_mut() {
                p.list.clear()
            }
        }
        self.reconcile()
    }
    fn environment(self: &Arc<Self>, foreground: bool, wifi: bool, low: bool) -> Result<()> {
        {
            let mut s = self.state.lock().unwrap();
            s.foreground = foreground;
            s.wifi = wifi;
            s.low_power = low;
        }
        self.reconcile()
    }
    fn reconcile(self: &Arc<Self>) -> Result<()> {
        let _life = self.lifecycle.lock().unwrap();
        let mut st = self.state.lock().unwrap();
        if !st.blocked().is_empty() || self.secret.get().is_none() {
            if st.listening {
                self.epoch.fetch_add(1, Ordering::SeqCst);
                st.listening = false;
                st.refreshing = false;
                st.window = None;
                st.pending = None;
                st.progress = None;
                st.discovered.clear();
            }
            return Ok(());
        }
        if st.listening {
            return Ok(());
        }
        let mut listener = TcpListener::bind(self.bind);
        if listener
            .as_ref()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::AddrInUse)
        {
            drop(st);
            thread::sleep(Duration::from_millis(120));
            st = self.state.lock().unwrap();
            if !st.blocked().is_empty() {
                return Ok(());
            }
            listener = TcpListener::bind(self.bind)
        }
        let Ok(server) = listener else {
            st.status = "互联端口不可用，请检查是否已被其他程序占用".into();
            return Err("互联端口不可用");
        };
        st.port = server.local_addr().map_err(|_| OFF)?.port();
        server.set_nonblocking(true).map_err(|_| OFF)?;
        let epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        st.listening = true;
        let node = self.clone();
        if thread::Builder::new()
            .name("device-link".into())
            .spawn(move || node.serve(server, epoch))
            .is_err()
        {
            st.listening = false;
            return Err(OFF);
        }
        Ok(())
    }
    fn pairing_window(self: &Arc<Self>, on: bool) -> Result<()> {
        let mut st = self.state.lock().unwrap();
        if !st.online() {
            return Err(OFF);
        }
        if on {
            if st.pairing() {
                return Ok(());
            }
            st.window = Some(Instant::now() + PAIRING);
            st.status = "请在另一台设备上打开配对，两端核对相同的验证码".into();
            #[cfg(all(windows, feature = "desktop-discovery"))]
            if !cfg!(test) {
                discovery::start(self.clone());
            }
        } else {
            st.window = None;
            st.pending = None;
            st.discovered.clear();
            st.status.clear()
        }
        Ok(())
    }
    fn found(&self, addr: SocketAddrV4, name: &str) {
        let mut st = self.state.lock().unwrap();
        let name = label(name, 48);
        if !st.pairing()
            || !permitted(*addr.ip(), false)
            || addr.port() < 1024
            || st.cfg.name == name
            || name.is_empty()
        {
            return;
        }
        if st.discovered.len() < 32 || st.discovered.contains_key(&addr) {
            st.discovered.insert(addr, (name, Instant::now()));
        }
    }
    fn forget(&self, id: &str) -> Result<()> {
        let k = key(id)?;
        self.edit(|c| {
            c.peers.remove(id);
            Ok(())
        })?;
        self.hub.forget(&k);
        self.state.lock().unwrap().presence.remove(id);
        self.notice("已移除配对，停止与此设备交换数据");
        Ok(())
    }
    fn check_task(&self, task: u64) -> bool {
        let s = self.state.lock().unwrap();
        s.online()
            && s.cfg.download
            && s.progress
                .as_ref()
                .is_some_and(|p| p.task == task && p.generation.is_none_or(super::sources::current))
    }
    fn available(&self) -> Vec<Item> {
        let s = self.state.lock().unwrap();
        let mut seen = s.cfg.saved.clone();
        if s.online() && s.cfg.download {
            for p in s.presence.values().filter(|p| {
                p.seen
                    .is_some_and(|v| v.elapsed() < Duration::from_secs(600))
            }) {
                for item in &p.list {
                    seen.entry(item.id.clone()).or_insert_with(|| item.clone());
                }
            }
        }
        seen.into_values().collect()
    }
}
fn local_address(port: u16) -> String {
    // UDP connect chooses the active local interface without sending a datagram.
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("192.0.2.1:9")?;
            s.local_addr()
        })
        .ok()
        .map(|a| format!("{}:{port}", a.ip()))
        .unwrap_or_else(|| format!("端口 {port}"))
}
impl Node {
    fn snapshot(&self) -> Value {
        let available = self.available();
        let s = self.state.lock().unwrap();
        let c = &s.cfg;
        let addr = if s.online() {
            local_address(s.port)
        } else {
            String::new()
        };
        let ttl = s
            .window
            .map_or(0, |w| w.saturating_duration_since(Instant::now()).as_secs());
        let pending=s.pending.as_ref().map(|p|json!({"name":p.name,"code":p.code,"approved":p.decision==Some(true),"left":p.until.saturating_duration_since(Instant::now()).as_secs()}));
        let now = Instant::now();
        let mut peers = vec![];
        for (id, contact) in &c.peers {
            let p = s.presence.get(id);
            let speed = p.map(|v| v.window.rate(now)).unwrap_or_default();
            peers.push(json!({"paused":contact.paused,"up_rate":speed.sent,"down_rate":speed.received,"name":contact.name,"id":id,"addr":contact.addr.to_string(),
                "online":s.online() && s.trusted(id) && p.and_then(|p|p.seen).is_some_and(|t|t.elapsed()<Duration::from_secs(600)),
                "up":p.map_or(0,|p|p.up),"down":p.map_or(0,|p|p.down)}))
        }
        let nearby: Vec<_> = s
            .discovered
            .iter()
            .filter(|(_, (_, t))| s.pairing() && t.elapsed() < PAIRING)
            .map(|(a, (n, _))| json!({"name":n,"addr":a.to_string()}))
            .collect();
        let tracks:Vec<_>=available.iter().map(|it|{
            let count=s.presence.values().filter(|p|p.seen.is_some_and(|t|t.elapsed()<Duration::from_secs(600))&&p.list.iter().any(|i|i.id==it.id)).count();
            json!({"id":it.id,"name":it.title,"size":it.size,"ext":it.ext,"saved":c.saved.contains_key(&it.id),"partial":c.partials.contains_key(&it.id),"peers":count,"song":it.song()})
        }).collect();
        let shared: Vec<_> = c.shared.values().collect();
        let progress = s
            .progress
            .as_ref()
            .map(|p| json!({"id":p.id,"done":p.done,"total":p.total,"workers":p.workers,"resumed":p.resumed,"pieces":p.pieces,"blocks":p.total.div_ceil(library::PIECE as u64)}));
        let reason = if c.enabled && self.secret.get().is_none() {
            "设备密钥未解锁"
        } else {
            s.blocked()
        };
        json!({"name":c.name,"enabled":c.enabled,"active":s.online(),"address":addr,"port":s.port,
            "upload":c.upload,"download":c.download,"wan":c.wan,"wifi":c.wifi_only,"save_power":c.save_power,
            "up_limit":c.up_limit,"down_limit":c.down_limit,"connections":c.connections,"quota":c.quota,
            "traffic":s.traffic.summary(now),"reserved":c.partials.values().map(|i|i.size).sum::<u64>(),"partials":c.partials.len(),
            "used":library::usage(c),"active_count":s.active,"pairing":ttl,"pending":pending,"nearby":nearby,"peers":peers,
            "tracks":tracks,"shared":shared,"progress":progress,"status":s.status,"blocked":reason,"refreshing":s.refreshing})
    }
    fn command(self: &Arc<Self>, args: &Value) -> Result<Value> {
        let op = args["action"].as_str().unwrap_or("state");
        let id = args["id"].as_str().unwrap_or("");
        let on = args["on"].as_bool().unwrap_or(false);
        match op {
            "state" => (),
            "identity" => self.identify(key(args["key"].as_str().ok_or(BAD)?)?)?,
            "env" => {
                self.environment(
                    args["foreground"] == true,
                    args["wifi"] == true,
                    args["low"] == true,
                )?;
                return Ok(json!({}));
            }
            "enabled" | "download" | "upload" | "wifi" | "save_power" | "wan" => {
                self.mode(op, on)?
            }
            "pairing" => self.pairing_window(on)?,
            "found" => {
                self.found(endpoint(id, false)?, args["name"].as_str().ok_or(BAD)?);
                return Ok(json!({}));
            }
            "pair" => {
                let wan = self.state.lock().unwrap().cfg.wan;
                self.dial(endpoint(id, wan)?)?;
            }
            "approve" => self.decide(id, on)?,
            "forget" => self.forget(id)?,
            "limit" => self.limit(id, args["value"].as_u64().ok_or(BAD)?)?,
            "reset_stats" => self.reset_counters()?,
            "pause_peer" => self.pause_peer(id, on)?,
            "reconnect" => self.reconnect(id, args["addr"].as_str().unwrap_or(""))?,
            "refresh" => self.refresh()?,
            "share" => {
                if args["authorized"] != true {
                    return Err("请确认有权分享这份录音");
                }
                self.publish(
                    Path::new(args["path"].as_str().ok_or(BAD)?),
                    args["title"].as_str().unwrap_or(""),
                )?;
            }
            "unshare" => self.remove_file(id, true)?,
            "delete" => self.remove_file(id, false)?,
            "save" => self.save(id)?,
            "clear_partial" => self.clear_incomplete()?,
            "cancel" => {
                self.state.lock().unwrap().progress = None;
                self.notice("已暂停，再次播放或保存时将校验续传")
            }
            "rename" => {
                let name = label(id, 48);
                if name.is_empty() {
                    return Err("设备名称不能为空");
                }
                self.edit(|c| {
                    c.name = name;
                    Ok(())
                })?
            }
            _ => return Err("未知互联设置"),
        }
        Ok(self.snapshot())
    }
}

static NODE: OnceLock<Arc<Node>> = OnceLock::new();
fn global() -> &'static Arc<Node> {
    NODE.get_or_init(|| {
        let _ = super::sources::sharing();
        Node::load(
            storage::cache_dir().with_file_name("peers"),
            super::community::GLOBAL.clone(),
            SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT),
            cfg!(any(target_os = "android", target_os = "ios")),
        )
    })
}
pub fn command(args: &Value) -> std::result::Result<Value, String> {
    let op = args["action"].as_str();
    // Suspend public traffic first, even when private mode cannot unlock or bind.
    if matches!(op, Some("env" | "mesh_found")) {
        let mut status = json!({});
        super::public_mesh::control(args, &mut status)?;
        if op == Some("env") {
            if let Err(msg) = global().command(args) {
                global().notice(msg)
            }
        }
        return Ok(status);
    }
    let mut result = if op == Some("mesh_enabled") {
        global().snapshot()
    } else {
        global().command(args).map_err(str::to_owned)?
    };
    super::public_mesh::control(args, &mut result)?;
    Ok(result)
}
pub fn export(id: &str) -> std::result::Result<Vec<u8>, String> {
    global().export(id).map_err(str::to_owned)
}
pub fn listing() -> Vec<super::Song> {
    global().available().into_iter().map(|i| i.song()).collect()
}
pub(super) fn playback(id: &str, g: u64) -> std::result::Result<(PathBuf, String), String> {
    global().playback(id, g).map_err(str::to_owned)
}

#[allow(dead_code)]
pub fn unlock(key: [u8; 32]) -> std::result::Result<(), String> {
    global().identify(key).map_err(str::to_owned)
}
