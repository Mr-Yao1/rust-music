//! One ordered playback policy for desktop and mobile. Credentials stay in the platform vault.
use super::{atomic, libraries, public_audio, storage, Client, Duration, Instant, Platform, Song};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, LazyLock, Mutex,
    },
};

#[path = "failures.rs"]
mod failures;

pub(super) fn public_index(i: usize) -> Option<usize> {
    match i {
        1..=3 => Some(i - 1),
        7..=9 => Some(i - 4),
        11 | 12 => Some(i - 5),
        _ => None,
    }
}

pub(crate) fn search_open(query: &str, limit: usize) -> Vec<Song> {
    let enabled = CONFIG.lock().unwrap().enabled;
    public_audio::search_open(query, limit, enabled[7], enabled[8], enabled[9])
}

pub(super) const CROSS: usize = 10;
pub(super) fn split(song: &Song) -> bool {
    matches!(
        song.platform,
        Platform::QQ | Platform::Kugou | Platform::Migu
    )
}
fn direct_source(song: &Song, id: usize) -> bool {
    if id == CROSS {
        return split(song);
    }
    song.platform != Platform::Open
        || match id {
            7 => song.id.starts_with("mix-"),
            8 => song.id.starts_with("loc-"),
            9 => song.id.starts_with("key-"),
            _ => false,
        }
}

pub const COUNT: usize = 13;
// Stable IDs are persisted and shared with the Java and Swift front ends.
pub const NAMES: [&str; COUNT] = [
    "星海在线解析",
    "Internet Archive",
    "Wikimedia Commons",
    "Openverse",
    "Navidrome",
    "Jellyfin",
    "自定义 HTTPS 曲库",
    "ccMixter",
    "National Jukebox",
    "Keynata Commons",
    "跨平台匹配 · 酷我 / GD",
    "Audius",
    "hearthis.at",
];
const ORDER: [usize; COUNT] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
const HEDGE: Duration = Duration::from_millis(850);
const COOL: Duration = Duration::from_secs(60);
const SAVE: &str = "无法保存音源设置";
const BAD: &str = "无效的音源设置";

#[derive(Clone, Serialize, Deserialize, Debug)]
struct Config {
    #[serde(default)]
    skip_warm: bool,
    #[serde(default)]
    classic: bool,
    #[serde(default)]
    buffer: bool,
    #[serde(default)]
    fixed_order: bool,
    #[serde(default)]
    community: bool,
    order: [usize; COUNT],
    enabled: [bool; COUNT],
    pins: BTreeMap<String, usize>,
    recent: Vec<(String, usize)>,
}
impl Config {
    fn new(old: [bool; 3]) -> Self {
        Self {
            skip_warm: false,
            classic: false,
            buffer: false,
            fixed_order: false,
            community: false,
            order: ORDER,
            enabled: [
                true,
                old[0],
                old[1],
                old[2],
                true,
                true,
                true,
                old.contains(&true),
                old.contains(&true),
                old.contains(&true),
                true,
                old.contains(&true),
                old.contains(&true),
            ],
            pins: BTreeMap::new(),
            recent: Vec::new(),
        }
    }
    fn valid(&self) -> bool {
        let mut ids = self.order;
        ids.sort_unstable();
        ids == ORDER
            && self.pins.values().all(|i| *i < COUNT)
            && self.recent.iter().all(|(_, i)| *i < COUNT)
    }
    fn last(&self, key: &str) -> Option<usize> {
        self.recent
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, id)| *id)
    }
    fn remember(&mut self, key: &str, id: usize) {
        self.recent.retain(|(k, _)| k != key);
        self.recent.insert(0, (key.into(), id));
        self.recent.truncate(1000);
    }
    fn edit(&mut self, id: usize, op: &str) -> Result<(), String> {
        if matches!(op, "warm_on" | "warm_off") {
            self.skip_warm = op == "warm_off";
            if self.skip_warm {
                self.buffer = false;
            }
            return Ok(());
        }
        match op {
            "stream_on" | "stream_off" => {
                self.classic = op == "stream_off";
                return Ok(());
            }
            "buffer_on" | "buffer_off" => {
                self.buffer = op == "buffer_on";
                if self.buffer {
                    self.skip_warm = false
                };
                return Ok(());
            }
            "community_on" | "community_off" => {
                self.community = op == "community_on";
                return Ok(());
            }
            "smart_on" | "smart_off" => {
                self.fixed_order = op == "smart_off";
                return Ok(());
            }
            _ => (),
        }
        if op == "forget" {
            self.recent.clear();
            return Ok(());
        }
        if op == "reset" {
            self.order = ORDER;
            return Ok(());
        }
        let pos = self.order.iter().position(|v| *v == id).ok_or(BAD)?;
        match op {
            "up" if pos > 0 => self.order.swap(pos, pos - 1),
            "down" if pos + 1 < COUNT => self.order.swap(pos, pos + 1),
            "enable" => self.enabled[id] = true,
            "disable" => self.enabled[id] = false,
            _ => return Err(BAD.into()),
        }
        Ok(())
    }
    fn choose(&mut self, key: &str, id: Option<usize>) -> Result<(), String> {
        if let Some(i) = id {
            if !self.enabled.get(i).copied().unwrap_or(false) {
                return Err("请先启用该音源".into());
            }
            self.pins.insert(key.into(), i);
        } else {
            self.pins.remove(key);
            self.recent.retain(|(k, _)| k != key);
        }
        Ok(())
    }
    fn plan(&self, key: &str, available: [bool; COUNT]) -> Vec<usize> {
        let mut result = Vec::new();
        for i in self
            .pins
            .get(key)
            .copied()
            .into_iter()
            .chain(self.last(key))
            .chain(self.order)
        {
            if self.enabled[i] && available[i] && !result.contains(&i) {
                result.push(i)
            }
        }
        result
    }
}
// A short, process-local diagnostic log. Only pass internal labels, status codes and durations.
// Never include track names, URLs, raw transport errors or server response text.
static DIAGNOSTICS: Mutex<std::collections::VecDeque<String>> =
    Mutex::new(std::collections::VecDeque::new());
pub(crate) fn note(label: &str, message: &str) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        % 86400;
    let mut log = DIAGNOSTICS.lock().unwrap();
    if log.len() >= 40 {
        log.pop_back();
    }
    log.push_front(format!(
        "{:02}:{:02}:{:02}  {} · {}",
        now / 3600,
        now / 60 % 60,
        now % 60,
        label,
        message
    ));
}
pub fn diagnostics(clear: bool) -> String {
    let mut log = DIAGNOSTICS.lock().unwrap();
    if clear {
        log.clear()
    }
    log.iter().cloned().collect::<Vec<_>>().join("\n")
}
fn decode(bytes: &[u8]) -> Option<Config> {
    let mut v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    // Validate the old IDs before appending new ones. Never reinterpret a corrupt
    // preference as a request to send metadata to a newly introduced service.
    let n = v.get("order")?.as_array()?.len();
    if !matches!(n, 6 | 7 | 9 | 10 | COUNT) || n != v.get("enabled")?.as_array()?.len() {
        return None;
    }
    let public = v["enabled"].as_array()?[1..4]
        .iter()
        .any(|f| f.as_bool() == Some(true));
    let online = v["enabled"][0].as_bool()?;
    for i in n..COUNT {
        v["order"].as_array_mut()?.push(i.into());
        v["enabled"]
            .as_array_mut()?
            .push((if i == CROSS { online } else { i == 6 || public }).into());
    }
    let c = serde_json::from_value::<Config>(v).ok()?;
    (c.valid() && c.pins.values().all(|i| *i < n) && c.recent.iter().all(|(_, i)| *i < n))
        .then_some(c)
}
fn path() -> std::path::PathBuf {
    storage::cache_dir().with_file_name("sources-v2.json")
}
fn load() -> Config {
    // Leave v0.7.7 preferences readable if a preview user goes back.
    let file = path();
    match fs::read(&file).or_else(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            fs::read(file.with_file_name("sources.json"))
        } else {
            Err(err)
        }
    }) {
        Ok(b) => decode(&b).unwrap_or_else(closed),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::new(public_audio::settings()),
        Err(_) => closed(),
    }
}
fn closed() -> Config {
    let mut c = Config::new([false; 3]);
    c.enabled = [false; COUNT];
    c
}
static CONFIG: LazyLock<Mutex<Config>> = LazyLock::new(|| {
    let cfg = load();
    super::community::GLOBAL.enable(cfg.community);
    Mutex::new(cfg)
});
fn update(f: impl FnOnce(&mut Config) -> Result<(), String>) -> Result<(), String> {
    let mut guard = CONFIG.lock().map_err(|_| SAVE)?;
    let mut next = guard.clone();
    f(&mut next)?;
    storage::ensure_dirs();
    atomic(&path(), &serde_json::to_vec(&next).map_err(|_| SAVE)?).map_err(|_| SAVE)?;
    if guard.community != next.community {
        super::community::GLOBAL.enable(next.community)
    }
    *guard = next;
    Ok(())
}
pub fn options() -> (bool, bool, bool) {
    CONFIG
        .lock()
        .map(|c| (!c.classic, c.buffer && !c.skip_warm, !c.fixed_order))
        .unwrap_or_default()
}
pub fn sharing() -> bool {
    LazyLock::force(&CONFIG);
    super::community::GLOBAL.enabled()
}
pub(super) fn preferences(song: &Song) -> (Option<usize>, Option<usize>) {
    let c = CONFIG.lock().unwrap();
    let key = song.unique_key();
    (c.pins.get(&key).copied(), c.last(&key))
}
pub fn warming() -> bool {
    CONFIG.lock().is_ok_and(|c| !c.skip_warm)
}
pub fn change(id: usize, op: &str) -> Result<(), String> {
    update(|c| c.edit(id, op))?;
    super::prewarm::cancel();
    Ok(())
}
pub fn choose(song: &Song, id: Option<usize>) -> Result<(), String> {
    if song.platform == Platform::Local || song.id.is_empty() {
        return Err("本地文件无需切换音源".into());
    }
    if song.platform == Platform::Open {
        return Err("开放曲库录音使用原始来源".into());
    }
    if id == Some(CROSS) && !split(song) {
        return Err("此曲目已包含独立线路".into());
    }
    if id.is_some_and(|i| !connected(i)) {
        return Err("请先连接曲库".into());
    }
    update(|c| c.choose(&song.unique_key(), id))?;
    super::prewarm::cancel();
    Ok(())
}
fn connected(i: usize) -> bool {
    match i {
        0..=3 | 7..=12 => true,
        4..=6 => !libraries::address(i - 4).is_empty(),
        _ => false,
    }
}
pub(super) fn remember(song: &Song, i: usize) {
    let key = song.unique_key();
    let _ = update(|c| {
        c.remember(&key, i);
        Ok(())
    });
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Outcome {
    Success,
    NoMatch,
    Failed,
    Neutral,
}
#[derive(Default)]
struct Health {
    last_failure: Option<Instant>,
    until: Option<Instant>,
    latency: Option<u128>,
    play_ms: Option<u64>,
    ping_ms: Option<u64>,
    misses: u8,
    note: &'static str,
}
impl Health {
    fn remaining(&self, now: Instant) -> u64 {
        self.until
            .and_then(|t| t.checked_duration_since(now))
            .map_or(0, |d| d.as_secs() + 1)
    }
    fn record(&mut self, id: usize, out: Outcome, start: Instant, now: Instant, test: bool) {
        if out == Outcome::Neutral {
            return;
        }
        self.latency = Some(now.saturating_duration_since(start).as_millis());
        let ms = now.saturating_duration_since(start).as_millis().min(60000) as u64;
        match out {
            Outcome::Success => {
                let avg = if test {
                    &mut self.ping_ms
                } else {
                    self.misses = 0;
                    &mut self.play_ms
                };
                *avg = Some(avg.map_or(ms, |old| (old * 3 + ms) / 4))
            }
            Outcome::NoMatch => self.misses = self.misses.saturating_add(1).min(4),
            _ => (),
        }
        if out == Outcome::Failed {
            // Default gateways already have individual backoff. Never suppress the entire group, including its independent fallback.
            let repeated = self
                .last_failure
                .is_some_and(|t| now.saturating_duration_since(t) < super::super::FAILURE_WINDOW);
            self.last_failure = Some(now);
            self.note = if test { "连接失败" } else { "请求失败" };
            if id != 0 && repeated {
                self.until = Some(now + COOL);
                self.last_failure = None;
            }
        } else {
            self.note = if test {
                if public_index(id).is_some() {
                    "目录可达"
                } else {
                    "连接正常"
                }
            } else if out == Outcome::NoMatch {
                "无匹配录音"
            } else {
                "播放可用"
            };
            self.last_failure = None;
            self.until = None;
        }
    }
    fn label(&self, now: Instant) -> String {
        let seconds = self.remaining(now);
        if seconds > 0 {
            return format!("冷却中 · {seconds} 秒");
        }
        if self.until.is_some() {
            return "等待重试".into();
        }
        self.latency.map_or_else(
            || "未测试".into(),
            |ms| format!("{} · {} ms", self.note, ms),
        )
    }
}
static HEALTH: LazyLock<Mutex<[Health; COUNT]>> =
    LazyLock::new(|| Mutex::new(std::array::from_fn(|_| Health::default())));
pub(super) fn reconnect(index: usize) {
    super::prewarm::cancel();
    if let Some(h) = HEALTH.lock().unwrap().get_mut(index + 4) {
        *h = Health::default()
    }
}
// Rank in coarse buckets so small fluctuations keep the user's order. Ping only
// distinguishes untried sources. A pin and a track's verified winner stay first.
fn rank(list: &mut [usize], c: &Config, key: &str, h: &[Health; COUNT], now: Instant) {
    if c.fixed_order {
        return;
    }
    let pinned = c.pins.get(key).copied();
    let last = c.last(key);
    list.sort_by_key(|&id| {
        if Some(id) == pinned {
            return (0, 0);
        }
        if Some(id) == last {
            return (1, 0);
        }
        let a = &h[id];
        let latency = a
            .play_ms
            .unwrap_or_else(|| a.ping_ms.map_or(5000, |n| 2600 + n.min(6000)));
        let penalty = if a
            .last_failure
            .is_some_and(|t| now.saturating_duration_since(t) < super::super::FAILURE_WINDOW)
        {
            6000
        } else {
            0
        };
        let community = if c.community {
            super::community::GLOBAL.penalty(id, now)
        } else {
            0
        };
        (
            2,
            (latency
                + penalty
                + u64::from(a.misses) * 1200
                + community
                + super::public_mesh::penalty(id, now))
                / 250,
        )
    });
}
pub(super) fn plan(song: &Song) -> (Vec<usize>, bool) {
    let now = Instant::now();
    let ready: [bool; COUNT] = std::array::from_fn(connected);
    let c = CONFIG.lock().unwrap();
    let health = HEALTH.lock().unwrap();
    let key = song.unique_key();
    let mut list = c.plan(
        &key,
        std::array::from_fn(|i| {
            ready[i] && direct_source(song, i) && health[i].remaining(now) == 0
        }),
    );
    // Only adjust ties in smart mode. Pins, validated results, health and
    // user-defined fixed order still take precedence.
    if split(song) && !c.fixed_order {
        list.sort_by_key(|&id| match id {
            0 => 0,
            CROSS => 1,
            4..=6 => 2,
            11 | 12 => 3,
            _ => 4,
        });
    }
    rank(&mut list, &c, &key, &health, now);
    let manual = c.pins.get(&key).is_some_and(|i| list.first() == Some(i));
    (list, manual)
}
#[derive(Serialize)]
pub struct Row {
    pub id: usize,
    pub name: &'static str,
    pub status: String,
    pub enabled: bool,
    pub connected: bool,
    pub selected: bool,
    pub last: bool,
}
pub fn rows(song: Option<&Song>) -> Vec<Row> {
    let ready: [bool; COUNT] = std::array::from_fn(connected);
    let c = CONFIG.lock().unwrap();
    let health = HEALTH.lock().unwrap();
    let now = Instant::now();
    let key = song.map(Song::unique_key).unwrap_or_default();
    c.order
        .iter()
        .filter(|&&i| i != CROSS || song.is_none_or(split))
        .map(|&i| Row {
            id: i,
            name: NAMES[i],
            enabled: c.enabled[i],
            connected: ready[i],
            status: if !ready[i] {
                "未连接".into()
            } else if !c.enabled[i] {
                "已停用".into()
            } else {
                health[i].label(now) + &super::community::GLOBAL.label(i, now)
            },
            selected: c.pins.get(&key) == Some(&i),
            last: c.last(&key) == Some(i),
        })
        .collect()
}
// Exercise only public API contracts. No device ID, account or track goes
// into the test. Do not treat an HTML status page as resolver availability.
fn endpoint_check(
    index: usize,
    json: &serde_json::Value,
) -> Result<&'static str, super::super::Issue> {
    use super::super::{check_code, Issue};
    check_code(json)?;
    match index {
        0 if json["ip"]
            .as_str()
            .is_some_and(|s| s.parse::<std::net::IpAddr>().is_ok()) =>
        {
            Ok("会话接口可达")
        }
        // No song ID was submitted. A missing-parameter response proves only
        // that we reached the handler, not that authentication will work.
        1 if (json["code"] == 400 || json["code"] == "400")
            && json["msg"].as_str().is_some_and(|m| {
                m.to_ascii_lowercase().contains("songmid") || m.contains("hash")
            }) =>
        {
            Ok("接口可达 · 未验证授权")
        }
        2 if json.is_array() => Ok("搜索接口可达"),
        _ => Err(Issue::Invalid),
    }
}

fn probe_online() -> Result<(), String> {
    use super::super::{read_json, xinghai, Issue, GATEWAYS, XINGHAI_HOSTS};
    let start = Instant::now();
    let client = &*super::API;
    let results = std::thread::scope(|scope| {
        let requests = [
            client
                .get(xinghai::SESSION_URL)
                .header("X-Client", xinghai::platform_client()),
            client.get(XINGHAI_HOSTS[1]),
            client.get(xinghai::GD).query(&[
                ("types", "search"),
                ("source", "netease"),
                ("name", "rm_network_check"),
                ("count", "1"),
                ("pages", "1"),
            ]),
        ];
        let jobs = requests.map(|request| {
            scope.spawn(move || {
                let now = Instant::now();
                let result = read_json(request);
                (result, now.elapsed())
            })
        });
        jobs.map(|j| {
            j.join()
                .unwrap_or_else(|_| (Err(Issue::Invalid), start.elapsed()))
        })
    });
    let mut errors = Vec::new();
    let mut fastest = None;
    for (index, (reply, elapsed)) in results.into_iter().enumerate() {
        let name = ["星海聚合", "星海兼容", "星海 GD"][index];
        let result = reply.and_then(|v| endpoint_check(index, &v));
        let state = if index == 2 {
            &*xinghai::GD_STATE
        } else {
            &GATEWAYS[index]
        };
        if let Ok(mut gateway) = state.lock() {
            if result == Err(Issue::Http(429)) {
                gateway.record(Some(Issue::Http(429)), Instant::now());
            } else if result.is_ok() && gateway.settled.is_none_or(|t| t <= start) {
                gateway.reachable(Instant::now());
            }
        }
        let text = match result {
            Ok(label) => {
                fastest = Some(fastest.map_or(elapsed, |d: Duration| d.min(elapsed)));
                label.to_owned()
            }
            Err(e) => {
                let text = e.message();
                errors.push(format!("{name} {text}"));
                text
            }
        };
        note(
            name,
            &format!("连接测试 · {text} · {} ms", elapsed.as_millis()),
        );
    }
    let mut health = HEALTH.lock().unwrap();
    let h = &mut health[0];
    if let Some(delay) = fastest {
        h.record(0, Outcome::Success, start, start + delay, true);
        h.note = match errors.len() {
            0 => "3/3 接口可达",
            1 => "2/3 接口可达",
            _ => "1/3 接口可达",
        };
        Ok(())
    } else {
        h.record(0, Outcome::Failed, start, Instant::now(), true);
        Err(errors.join(" / "))
    }
}

#[cfg(test)]
#[test]
fn online_probe_requires_expected_response_and_respects_denial() {
    use super::super::Issue;
    use serde_json::json;
    assert!(endpoint_check(0, &json!({"ip":"192.0.2.1"})).is_ok());
    assert!(endpoint_check(0, &json!({"ip":"not an IP"})).is_err());
    assert!(endpoint_check(1, &json!({"code":400,"msg":"缺少 songmid 或 hash"})).is_ok());
    assert!(endpoint_check(1, &json!({"code":400,"msg":"other"})).is_err());
    assert!(endpoint_check(2, &json!([])).is_ok());
    for i in 0..3 {
        assert!(endpoint_check(i, &json!({"code":200})).is_err());
        assert_eq!(
            endpoint_check(i, &json!({"code":429})),
            Err(Issue::Http(429))
        );
        assert_eq!(
            endpoint_check(i, &json!({"code":403})),
            Err(Issue::Restricted)
        );
    }
}
#[cfg(test)]
#[test]
#[ignore = "manual public connectivity check without requesting a recording"]
fn live_online_interfaces() {
    let r = probe_online();
    eprintln!("{}", diagnostics(false));
    eprintln!(
        "summary: {}",
        HEALTH.lock().unwrap()[0].label(Instant::now())
    );
    assert!(r.is_ok(), "{r:?}");
}

// Probe only service reachability, without sending a track, credentials or requesting audio.
pub fn probe(i: usize) -> Result<(), String> {
    if i == 0 {
        return probe_online();
    }
    if !connected(i) {
        return Err("请先连接曲库".into());
    }
    let start = Instant::now();
    let result = if (4..=6).contains(&i) {
        libraries::probe(i - 4).map_err(str::to_string)
    } else {
        let c = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .connect_timeout(Duration::from_secs(3))
            .user_agent(concat!(
                "RustMusic/",
                env!("CARGO_PKG_VERSION"),
                " (https://github.com/Mr-Yao1/rust-music)"
            ))
            .build()
            .map_err(|_| "无法初始化网络")?;
        let endpoints: &[&str] = match i {
            1 => &["https://archive.org/advancedsearch.php"],
            2 => &["https://commons.wikimedia.org/w/api.php"],
            3 => &["https://api.openverse.org/v1/audio/"],
            7 => &["https://ccmixter.org/api/query?f=json&lic=pd&limit=1"],
            8 => &["https://data.labs.loc.gov/jukebox/manifest.json"],
            9 => &["https://carf-coder.github.io/keynata-commons/release/index.json"],
            CROSS => &[
                "https://antiserver.kuwo.cn/anti.s?type=convert_url&response=url",
                "https://music-api.gdstudio.xyz/api.php",
            ],
            11 => &["https://api.audius.co/v1/tracks/trending?limit=1&app_name=RustMusic"],
            12 => &["https://api-v2.hearthis.at/"],
            _ => return Err(BAD.into()),
        };
        let mut ok = false;
        let mut problems = Vec::new();
        let responses = std::thread::scope(|scope| {
            let jobs: Vec<_> = endpoints
                .iter()
                .map(|&url| {
                    let c = &c;
                    scope.spawn(move || {
                        let t = Instant::now();
                        let state = c.head(url).send();
                        (state, t.elapsed())
                    })
                })
                .collect();
            jobs.into_iter()
                .map(|job| job.join().map_err(|_| "测试任务异常"))
                .collect::<Result<Vec<_>, _>>()
        })?;
        for (response, elapsed) in responses {
            let name = NAMES[i];
            let state = match response {
                Ok(response) => {
                    let status = response.status();
                    let reached = status.is_success() || status.as_u16() == 405;
                    ok |= reached;
                    let text = format!("HTTP {}", status.as_u16());
                    if !reached {
                        problems.push(format!("{name} {text}"))
                    }
                    text
                }
                Err(e) => {
                    let text = super::super::Issue::network(e).message();
                    problems.push(format!("{name} {text}"));
                    text
                }
            };
            note(
                name,
                &format!("连接测试 · {state} · {} ms", elapsed.as_millis()),
            );
        }
        if ok {
            Ok(())
        } else {
            Err(problems.join(" / "))
        }
    };
    if (4..=6).contains(&i) {
        note(
            NAMES[i],
            result
                .as_ref()
                .err()
                .map(String::as_str)
                .unwrap_or("连接测试通过"),
        )
    }
    HEALTH.lock().unwrap()[i].record(
        i,
        if result.is_ok() {
            Outcome::Success
        } else {
            Outcome::Failed
        },
        start,
        Instant::now(),
        true,
    );
    result
}
#[allow(dead_code)]
pub fn command(arg: &serde_json::Value) -> Result<serde_json::Value, String> {
    let id = arg["i"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(usize::MAX);
    let song: Option<Song> = arg
        .get("song")
        .map(|v| serde_json::from_value(v.clone()))
        .transpose()
        .map_err(|_| "无效曲目")?;
    match arg["action"].as_str().unwrap_or("list") {
        "list" => (),
        "log" | "clear_log" => {
            return Ok(serde_json::json!({"log":diagnostics(arg["action"]=="clear_log")}))
        }
        "test" => probe(id)?,
        "choose" => choose(song.as_ref().ok_or(BAD)?, Some(id))?,
        "auto" => choose(song.as_ref().ok_or(BAD)?, None)?,
        action => change(id, action)?,
    }
    let (stream, buffer, smart) = options();
    Ok(
        serde_json::json!({"rows":rows(song.as_ref()),"warm":warming(),"stream":stream,"buffer":buffer,"smart":smart,"community":sharing()}),
    )
}

// A single playback request owns the race. Only its winner is allowed to write audio.
static GENERATION: AtomicU64 = AtomicU64::new(0);
pub fn begin() -> u64 {
    super::prewarm::foreground();
    let g = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    super::stream::reset();
    g
}
pub(super) fn current(g: u64) -> bool {
    (cfg!(test) && g == 0) || GENERATION.load(Ordering::SeqCst) == g
}
pub(super) struct Work {
    pub(super) generation: u64,
    pub(super) flac_only: bool,
    loaded: AtomicU64,
    stop: AtomicBool,
    transfer: Mutex<bool>,
    limit: Instant,
}
impl Work {
    pub(super) fn progress(&self, n: usize) {
        if self.generation == 0 {
            self.loaded.store(n as u64, Ordering::Relaxed)
        }
    }
    pub(super) fn download() -> Self {
        Self {
            generation: 0,
            flac_only: false,
            loaded: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            transfer: Mutex::new(false),
            limit: Instant::now() + Duration::from_secs(75),
        }
    }
    pub fn active(&self) -> bool {
        !self.stop.load(Ordering::Relaxed)
            && (self.generation == 0 || current(self.generation))
            && Instant::now() < self.limit
    }
    // Avoid holding two large audio buffers on a phone. Metadata lookups may overlap.
    pub fn acquire(&self) -> Option<std::sync::MutexGuard<'_, bool>> {
        let lock = self.transfer.lock().ok()?;
        (self.active() && !*lock).then_some(lock)
    }
}
pub(super) struct Problem(pub Outcome, pub String);
impl Problem {
    pub fn failed(s: impl Into<String>) -> Self {
        Self(Outcome::Failed, s.into())
    }
    pub fn missing() -> Self {
        Self(Outcome::NoMatch, "没有匹配的录音".into())
    }
    pub fn cancelled() -> Self {
        Self(Outcome::Neutral, "已切换歌曲".into())
    }
}
type Answer<T> = Result<T, Problem>;
fn schedule<T: Send + 'static>(
    plan: &[usize],
    work: Arc<Work>,
    delay: Duration,
    attempt: impl Fn(usize, &Work) -> Answer<T> + Send + Sync + 'static,
    mut report: impl FnMut(usize, Outcome, Instant),
    mut progress: impl FnMut(u64),
) -> Result<(usize, T), String> {
    let attempt = Arc::new(attempt);
    let (tx, rx) = mpsc::channel();
    let mut pending = plan.iter().copied().peekable();
    let mut active = Vec::new();
    let mut next = Instant::now();
    let mut reasons = failures::Reasons::default();
    let mut last = 0;
    while work.active() {
        let loaded = work.loaded.load(Ordering::Relaxed);
        if loaded >= last + 256 * 1024 {
            progress(loaded);
            last = loaded
        }
        let now = Instant::now();
        if active.len() < 2
            && (active.is_empty() || now >= next && work.transfer.try_lock().is_ok_and(|g| !*g))
        {
            if let Some(i) = pending.next() {
                let send = tx.clone();
                let task = work.clone();
                let run = attempt.clone();
                if std::thread::Builder::new()
                    .spawn(move || {
                        if !task.active() {
                            return;
                        }
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            run(i, &task)
                        }))
                        .unwrap_or_else(|_| Err(Problem::failed("音源处理异常")));
                        let _ = send.send((i, result, now));
                    })
                    .is_ok()
                {
                    active.push(i);
                    next = now + delay;
                }
                continue;
            }
        }
        if active.is_empty() {
            break;
        }
        let mut wait = Duration::from_millis(100).min(work.limit.saturating_duration_since(now));
        if active.len() < 2 && pending.peek().is_some() && next > now {
            wait = wait.min(next - now)
        }
        if let Ok((id, res, start)) = rx.recv_timeout(wait) {
            if !work.active() {
                break;
            }
            active.retain(|&n| n != id);
            match res {
                Ok(value) => {
                    work.stop.store(true, Ordering::Release);
                    note(
                        NAMES[id],
                        &format!("通过音频校验 · {} ms", start.elapsed().as_millis()),
                    );
                    report(id, Outcome::Success, start);
                    return Ok((id, value));
                }
                Err(Problem(out, msg)) => {
                    note(NAMES[id], &msg);
                    report(id, out, start);
                    reasons.record(id, out, &msg);
                    next = Instant::now();
                }
            }
        }
    }
    work.stop.store(true, Ordering::Release);
    if work.generation != 0 && !current(work.generation) {
        return Err("已切换歌曲".into());
    }
    if !active.is_empty() {
        for i in active {
            report(i, Outcome::Failed, Instant::now())
        }
        note("调度", "音源请求超时");
        return Err(reasons.finish(true));
    }
    Err(reasons.finish(false))
}
pub(super) fn download(
    plan: &[usize],
    manual: bool,
    flac: bool,
    progress: impl FnMut(u64),
    attempt: impl Fn(usize, &Work) -> Answer<Vec<u8>> + Send + Sync + 'static,
) -> Result<Vec<u8>, String> {
    let mut work = Work::download();
    work.flac_only = flac;
    work.limit = Instant::now() + Duration::from_secs(180);
    let (_, bytes) = schedule(
        plan,
        Arc::new(work),
        if manual {
            Duration::from_secs(8)
        } else {
            HEDGE
        },
        attempt,
        |id, out, start| super::public_mesh::record(id, out, start, Instant::now()),
        progress,
    )?;
    Ok(bytes)
}
pub(super) fn race<T: Send + 'static>(
    plan: &[usize],
    generation: u64,
    manual: bool,
    attempt: impl Fn(usize, &Work) -> Answer<T> + Send + Sync + 'static,
) -> Result<(usize, T), String> {
    let work = Arc::new(Work {
        generation,
        flac_only: false,
        loaded: AtomicU64::new(0),
        stop: AtomicBool::new(false),
        transfer: Mutex::new(false),
        limit: Instant::now() + Duration::from_secs(55),
    });
    schedule(
        plan,
        work,
        if manual {
            Duration::from_secs(8)
        } else {
            HEDGE
        },
        attempt,
        |id, out, start| {
            let now = Instant::now();
            let ready = if out == Outcome::Success {
                super::stream::ready_time(generation).unwrap_or(now)
            } else {
                now
            };
            HEALTH.lock().unwrap()[id].record(id, out, start, ready, false);
            super::public_mesh::record(id, out, start, ready);
            super::community::GLOBAL.record(id, out, start, ready)
        },
        |_| {},
    )
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    #[test]
    fn speed_order_respects_user_and_success() {
        let mut c = Config::new([true; 3]);
        let now = Instant::now();
        let mut h: [Health; COUNT] = std::array::from_fn(|_| Health::default());
        for (i, ms) in [(0, 1000), (1, 3400), (2, 210), (3, 200)] {
            h[i].record(
                i,
                Outcome::Success,
                now - Duration::from_millis(ms),
                now,
                false,
            )
        }
        let plan = |config: &Config, health: &[Health; COUNT]| {
            let mut list = config.plan("a", [true; COUNT]);
            rank(&mut list, config, "a", health, now);
            list
        };
        assert_eq!(plan(&c, &h)[..4], [2, 3, 0, 1]);
        h[2].record(2, Outcome::Failed, now, now, false);
        assert_eq!(plan(&c, &h)[0], 3);
        c.choose("a", Some(1)).unwrap();
        c.remember("a", 4);
        assert_eq!(plan(&c, &h)[..3], [1, 4, 3]);
        c.edit(0, "smart_off").unwrap();
        assert_eq!(plan(&c, &h)[..4], [1, 4, 0, 2]);
        c.edit(0, "buffer_on").unwrap();
        assert!(c.buffer && !c.skip_warm);
        c.edit(0, "warm_off").unwrap();
        assert!(!c.buffer);
    }
    #[test]
    fn preferences_migrate_and_persist() {
        let mut config = Config::new([false, true, false]);
        assert!(!config.skip_warm);
        config.edit(0, "warm_off").unwrap();
        assert!(
            decode(&serde_json::to_vec(&config).unwrap())
                .unwrap()
                .skip_warm
        );
        config.edit(0, "warm_on").unwrap();
        assert!(!config.skip_warm);
        assert_eq!(
            config.plan("a", [true; COUNT]),
            [0, 2, 4, 5, 6, 7, 8, 9, 10, 11, 12]
        );
        config.edit(2, "up").unwrap();
        config.edit(2, "up").unwrap();
        config.remember("a", 5);
        config.choose("a", Some(4)).unwrap();
        let mut c: Config = serde_json::from_slice(&serde_json::to_vec(&config).unwrap()).unwrap();
        assert!(c.valid());
        assert_eq!(
            c.plan("a", [true; COUNT]),
            [4, 5, 2, 0, 6, 7, 8, 9, 10, 11, 12]
        );
        assert_eq!(
            c.plan("b", [true; COUNT]),
            [2, 0, 4, 5, 6, 7, 8, 9, 10, 11, 12]
        );
        c.edit(4, "disable").unwrap();
        assert_eq!(
            c.plan("a", [true; COUNT]),
            [5, 2, 0, 6, 7, 8, 9, 10, 11, 12]
        );
        assert!(c.choose("a", Some(1)).is_err());
        c.choose("a", None).unwrap();
        assert_eq!(
            c.plan("a", [true; COUNT]),
            [2, 0, 5, 6, 7, 8, 9, 10, 11, 12]
        );
        c.order[1] = c.order[0];
        assert!(!c.valid());
    }

    #[test]
    fn migration_keeps_existing_order_privacy_and_warm_preferences() {
        let mut v = serde_json::json!({"order":[1,0,2,3,4,5,6],"enabled":[true,true,true,true,false,false,false],"pins":{"song":3},"recent":[["other",2]],"skip_warm":false});
        let get = |v: &serde_json::Value| decode(&serde_json::to_vec(v).unwrap());
        let c = get(&v).unwrap();
        assert!(!c.skip_warm);
        assert_eq!(
            c.plan("x", [true; COUNT]),
            [1, 0, 2, 3, 7, 8, 9, 10, 11, 12]
        );
        assert_eq!(c.pins["song"], 3);
        assert_eq!(c.last("other"), Some(2));
        v["enabled"] = serde_json::json!([true, false, false, false, true, true, true]);
        assert_eq!(
            get(&v).unwrap().plan("x", [true; COUNT]),
            [0, 4, 5, 6, CROSS]
        );
        v["pins"]["song"] = 7.into();
        assert!(get(&v).is_none());
    }
    #[test]
    fn public_ids_do_not_overlap_private_libraries() {
        assert_eq!(
            ORDER.map(public_index),
            [
                None,
                Some(0),
                Some(1),
                Some(2),
                None,
                None,
                None,
                Some(3),
                Some(4),
                Some(5),
                None,
                Some(6),
                Some(7)
            ]
        );
        let mut song = super::super::tests::song();
        song.platform = Platform::Open;
        for (name, id) in [
            ("mix-71509", 7),
            ("loc-33811", 8),
            ("key-classical_duo_24000", 9),
            ("other", COUNT),
        ] {
            song.id = name.into();
            for i in ORDER {
                assert_eq!(direct_source(&song, i), id == i);
            }
        }
    }
    #[test]
    fn migrate_v077_preserves_disabled_groups_order_and_pins() {
        let old = serde_json::json!({"order":[4,5,0,1,2,3,6,7,8,9],"enabled":[false,false,false,false,true,true,false,false,false,false],"pins":{"track":4},"recent":[["song",5]]});
        let restored = decode(&serde_json::to_vec(&old).unwrap()).unwrap();
        assert_eq!(restored.plan("song", [true; COUNT]), [5, 4]);
        assert_eq!(restored.plan("track", [true; COUNT]), [4, 5]);
        assert!(restored.enabled[10..].iter().all(|v| !v));
    }
    #[test]
    fn migrate_six_sources() {
        let v = serde_json::json!({"order":[3,0,1,2,4,5],"enabled":[true,false,true,true,false,false],"pins":{"song":3},"recent":[["song",2]]});
        let c = decode(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert_eq!(
            c.plan("song", [true; COUNT]),
            [3, 2, 0, 6, 7, 8, 9, 10, 11, 12]
        );
        assert_eq!(c.last("song"), Some(2));
    }
    #[test]
    fn cooldown_and_no_match() {
        let mut h = Health::default();
        let t = Instant::now();
        for out in [Outcome::Failed, Outcome::NoMatch, Outcome::Failed] {
            h.record(1, out, t, t, false)
        }
        assert_eq!(h.remaining(t), 0);
        h.record(1, Outcome::Failed, t, t, false);
        assert!(h.remaining(t) > 0);
        assert_eq!(h.remaining(t + Duration::from_secs(61)), 0);
        h.record(1, Outcome::Success, t, t, true);
        assert_eq!(h.remaining(t), 0);
    }
    #[test]
    fn individual_failures_never_block_the_whole_default_group() {
        let mut h = Health::default();
        let t = Instant::now();
        for _ in 0..4 {
            h.record(0, Outcome::Failed, t, t, false)
        }
        assert_eq!(h.remaining(t), 0);
        let mut alternate = Health::default();
        alternate.record(1, Outcome::Failed, t, t, false);
        let later = t + super::super::super::FAILURE_WINDOW;
        alternate.record(1, Outcome::Failed, later, later, false);
        assert_eq!(alternate.remaining(later), 0);
    }
    pub(in super::super) fn work() -> Arc<Work> {
        Arc::new(Work {
            generation: 0,
            flac_only: false,
            loaded: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            transfer: Mutex::new(false),
            limit: Instant::now() + Duration::from_secs(3),
        })
    }
    #[test]
    fn stalled_headers_and_partial_body_do_not_claim_a_stream() {
        use super::super::{receive, stream, tests::wav, ResolvedAudio};
        use std::io::{Read, Write};
        for prefix in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let a = ResolvedAudio {
                downloadable: true,
                url: format!("http://{}/silent.wav", listener.local_addr().unwrap()),
                via: "mock".into(),
                format: "wav".into(),
            };
            let client = Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(4))
                .build()
                .unwrap();
            let (hold, release) = mpsc::channel::<()>();
            let (signal, connected) = mpsc::sync_channel(1);
            let started = Instant::now();
            let server = std::thread::spawn(move || {
                let mut conn = loop {
                    if let Ok((s, _)) = listener.accept() {
                        break s;
                    }
                    assert!(started.elapsed() < Duration::from_secs(5));
                    std::thread::sleep(Duration::from_millis(5));
                };
                conn.set_nonblocking(false).unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                assert!(conn.read(&mut [0u8; 2048]).unwrap() > 0);
                if prefix {
                    conn.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 96044\r\n\r\nRIFF").unwrap();
                }
                signal.send(()).unwrap();
                let _ = release.recv_timeout(Duration::from_secs(4));
            });
            let w = work();
            let result = schedule(
                &[0, 1],
                w.clone(),
                HEDGE,
                move |i, w| {
                    if i == 0 {
                        let _ = receive(&client, &a, 6, Some(w));
                        return Err(Problem::cancelled());
                    }
                    let mut lock = w.acquire().ok_or_else(Problem::cancelled)?;
                    let bytes = stream::validate(wav(6), 6, Some(w))
                        .map_err(Problem::failed)?
                        .0;
                    *lock = true;
                    Ok(bytes)
                },
                |_, _, _| {},
                |_| {},
            );
            let elapsed = started.elapsed();
            let _ = hold.send(());
            server.join().unwrap();
            assert!(connected.try_recv().is_ok());
            let (id, bytes) = result.unwrap();
            assert_eq!(id, 1);
            assert_eq!(bytes, wav(6));
            assert!(w.acquire().is_none());
            eprintln!(
                "slow prefix={prefix} verified fallback after {}ms",
                elapsed.as_millis()
            );
        }
    }
    #[test]
    fn slow_first_hedges_then_stops() {
        let w = work();
        let started = Instant::now();
        let (id, _) = schedule(
            &[0, 1, 2],
            w.clone(),
            HEDGE,
            |i, w| {
                if i == 0 {
                    while w.active() {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    return Err(Problem::cancelled());
                }
                Ok(i)
            },
            |_, _, _| {},
            |_| {},
        )
        .unwrap();
        assert_eq!(id, 1);
        assert!(started.elapsed() >= HEDGE);
        assert!(!w.active());
    }
    #[test]
    fn invalid_audio_falls_through_to_validated_copy() {
        let mut events = vec![];
        let (id, _) = schedule(
            &[3, 1, 2],
            work(),
            HEDGE,
            |i, _| {
                if i == 3 {
                    return Err(Problem::missing());
                }
                super::super::inspect(super::super::tests::wav(if i == 1 { 2 } else { 6 }), 6)
                    .map_err(Problem::failed)
            },
            |i, _, _| events.push(i),
            |_| {},
        )
        .unwrap();
        assert_eq!(id, 2);
        assert_eq!(events, [3, 1, 2]);
    }

    #[test]
    fn download_stays_independent_and_rejects_preview_before_fallback() {
        let mut sizes = Vec::new();
        let data = download(
            &[0, 1],
            false,
            false,
            |n| sizes.push(n),
            |i, w| {
                assert_eq!(w.generation, 0);
                assert!(!w.flac_only);
                let mut permit = w.acquire().unwrap();
                let n = if i == 0 { 11 } else { 43 };
                let bytes = super::super::tests::wav(n);
                w.progress(bytes.len());
                let (data, _) =
                    super::super::stream::validate(bytes, 43, Some(w)).map_err(Problem::failed)?;
                *permit = true;
                Ok(data)
            },
        )
        .unwrap();
        assert_eq!(data, super::super::tests::wav(43));
        let error = download(
            &[0],
            false,
            true,
            |_| {},
            |_, w| {
                assert!(w.flac_only);
                Err(Problem::failed("未提供 FLAC 原文件"))
            },
        )
        .unwrap_err();
        assert!(error.contains("FLAC"));
    }
    #[test]
    fn validated_winner_blocks_duplicate_transfer() {
        let w = work();
        let mut guard = w.acquire().unwrap();
        *guard = true;
        drop(guard);
        assert!(w.acquire().is_none());
    }
    #[test]
    fn cancelled_or_empty_never_starts() {
        let w = work();
        w.stop.store(true, Ordering::Relaxed);
        for (ids, w) in [(vec![0], w), (vec![], work())] {
            assert!(schedule::<()>(
                &ids,
                w,
                HEDGE,
                |_, _| panic!("unexpected worker"),
                |_, _, _| {},
                |_| {}
            )
            .is_err())
        }
    }
}
