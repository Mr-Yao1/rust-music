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

pub const COUNT: usize = 7;
// Stable IDs are persisted and shared with the Java and Swift front ends.
pub const NAMES: [&str; COUNT] = [
    "默认在线解析",
    "Internet Archive",
    "Wikimedia Commons",
    "Openverse",
    "Navidrome",
    "Jellyfin",
    "自定义 HTTPS 曲库",
];
const ORDER: [usize; COUNT] = [0, 1, 2, 3, 4, 5, 6];
const HEDGE: Duration = Duration::from_millis(1500);
const COOL: Duration = Duration::from_secs(60);
const SAVE: &str = "无法保存音源设置";
const BAD: &str = "无效的音源设置";

#[derive(Clone, Serialize, Deserialize, Debug)]
struct Config {
    #[serde(default)]
    skip_warm: bool,
    order: [usize; COUNT],
    enabled: [bool; COUNT],
    pins: BTreeMap<String, usize>,
    recent: Vec<(String, usize)>,
}
impl Config {
    fn new(old: [bool; 3]) -> Self {
        Self {
            skip_warm: false,
            order: ORDER,
            enabled: [true, old[0], old[1], old[2], true, true, true],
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
            return Ok(());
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
    // v0.5.8 had six persistent source IDs. Keep the old order, pins, flags and history.
    if v.get("order")?.as_array()?.len() == 6 && v.get("enabled")?.as_array()?.len() == 6 {
        v["order"].as_array_mut()?.push(6.into());
        v["enabled"].as_array_mut()?.push(true.into());
    }
    serde_json::from_value::<Config>(v)
        .ok()
        .filter(Config::valid)
}
fn path() -> std::path::PathBuf {
    storage::cache_dir().with_file_name("sources.json")
}
fn load() -> Config {
    match fs::read(path()) {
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
static CONFIG: LazyLock<Mutex<Config>> = LazyLock::new(|| Mutex::new(load()));
fn update(f: impl FnOnce(&mut Config) -> Result<(), String>) -> Result<(), String> {
    let mut guard = CONFIG.lock().map_err(|_| SAVE)?;
    let mut next = guard.clone();
    f(&mut next)?;
    storage::ensure_dirs();
    atomic(&path(), &serde_json::to_vec(&next).map_err(|_| SAVE)?).map_err(|_| SAVE)?;
    *guard = next;
    Ok(())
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
    if id.is_some_and(|i| !connected(i)) {
        return Err("请先连接曲库".into());
    }
    update(|c| c.choose(&song.unique_key(), id))?;
    super::prewarm::cancel();
    Ok(())
}
fn connected(i: usize) -> bool {
    match i {
        0..=3 => true,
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
                "连接正常"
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
pub(super) fn plan(song: &Song) -> (Vec<usize>, bool) {
    let now = Instant::now();
    let ready: [bool; COUNT] = std::array::from_fn(connected);
    let c = CONFIG.lock().unwrap();
    let health = HEALTH.lock().unwrap();
    let key = song.unique_key();
    let list = c.plan(
        &key,
        std::array::from_fn(|i| ready[i] && health[i].remaining(now) == 0),
    );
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
                health[i].label(now)
            },
            selected: c.pins.get(&key) == Some(&i),
            last: c.last(&key) == Some(i),
        })
        .collect()
}
// Probe only service reachability, without sending a track, credentials or requesting audio.
pub fn probe(i: usize) -> Result<(), String> {
    if !connected(i) {
        return Err("请先连接曲库".into());
    }
    let start = Instant::now();
    let result = if i >= 4 {
        libraries::probe(i - 4).map_err(str::to_string)
    } else {
        let c = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(if i == 0 {
                super::super::RESOLVE_TIMEOUT
            } else {
                Duration::from_secs(5)
            })
            .connect_timeout(if i == 0 {
                super::super::RESOLVE_TIMEOUT
            } else {
                Duration::from_secs(3)
            })
            .user_agent(concat!(
                "RustMusic/",
                env!("CARGO_PKG_VERSION"),
                " (https://github.com/Mr-Yao1/rust-music)"
            ))
            .build()
            .map_err(|_| "无法初始化网络")?;
        let endpoints: &[&str] = match i {
            0 => &super::super::XINGHAI_HOSTS,
            1 => &["https://archive.org/advancedsearch.php"],
            2 => &["https://commons.wikimedia.org/w/api.php"],
            _ => &["https://api.openverse.org/v1/audio/"],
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
        for (index, (response, elapsed)) in responses.into_iter().enumerate() {
            let name = if i == 0 {
                if index == 0 {
                    "默认节点 1"
                } else {
                    "默认节点 2"
                }
            } else {
                NAMES[i]
            };
            let state = match response {
                Ok(response) => {
                    let status = response.status();
                    let reached = status.is_success() || status.as_u16() == 405;
                    ok |= reached;
                    if i == 0 && reached {
                        if let Ok(mut g) = super::super::GATEWAYS[index].lock() {
                            g.reachable(Instant::now());
                        }
                    }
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
    if i >= 4 {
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
    Ok(serde_json::json!({"rows":rows(song.as_ref()),"warm":warming()}))
}

// A single playback request owns the race. Only its winner is allowed to write audio.
static GENERATION: AtomicU64 = AtomicU64::new(0);
pub fn begin() -> u64 {
    super::prewarm::foreground();
    GENERATION.fetch_add(1, Ordering::SeqCst) + 1
}
pub(super) fn current(g: u64) -> bool {
    (cfg!(test) && g == 0) || GENERATION.load(Ordering::SeqCst) == g
}
pub(super) struct Work {
    generation: u64,
    stop: AtomicBool,
    transfer: Mutex<bool>,
    limit: Instant,
}
impl Work {
    pub fn active(&self) -> bool {
        !self.stop.load(Ordering::Relaxed)
            && current(self.generation)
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
) -> Result<(usize, T), String> {
    let attempt = Arc::new(attempt);
    let (tx, rx) = mpsc::channel();
    let mut pending = plan.iter().copied().peekable();
    let mut active = Vec::new();
    let mut next = Instant::now();
    let mut reason = None;
    while work.active() {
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
                    if reason.is_none()
                        || id == 0
                        || out == Outcome::Failed
                            && reason
                                .as_ref()
                                .is_some_and(|(old, _)| *old == Outcome::NoMatch)
                    {
                        reason = Some((out, format!("{} · {}", NAMES[id], msg)));
                    }
                    next = Instant::now();
                }
            }
        }
    }
    work.stop.store(true, Ordering::Release);
    if !current(work.generation) {
        return Err("已切换歌曲".into());
    }
    if !active.is_empty() {
        for i in active {
            report(i, Outcome::Failed, Instant::now())
        }
        note("调度", "音源请求超时");
        return Err("音源请求超时".into());
    }
    Err(reason
        .map(|(_, e)| e)
        .unwrap_or_else(|| "暂无可用音源，请在设置中启用或测试音源".into()))
}
pub(super) fn race<T: Send + 'static>(
    plan: &[usize],
    generation: u64,
    manual: bool,
    attempt: impl Fn(usize, &Work) -> Answer<T> + Send + Sync + 'static,
) -> Result<(usize, T), String> {
    let work = Arc::new(Work {
        generation,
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
        |id, out, start| HEALTH.lock().unwrap()[id].record(id, out, start, Instant::now(), false),
    )
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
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
        assert_eq!(config.plan("a", [true; COUNT]), [0, 2, 4, 5, 6]);
        config.edit(2, "up").unwrap();
        config.edit(2, "up").unwrap();
        config.remember("a", 5);
        config.choose("a", Some(4)).unwrap();
        let mut c: Config = serde_json::from_slice(&serde_json::to_vec(&config).unwrap()).unwrap();
        assert!(c.valid());
        assert_eq!(c.plan("a", [true; COUNT]), [4, 5, 2, 0, 6]);
        assert_eq!(c.plan("b", [true; COUNT]), [2, 0, 4, 5, 6]);
        c.edit(4, "disable").unwrap();
        assert_eq!(c.plan("a", [true; COUNT]), [5, 2, 0, 6]);
        assert!(c.choose("a", Some(1)).is_err());
        c.choose("a", None).unwrap();
        assert_eq!(c.plan("a", [true; COUNT]), [2, 0, 5, 6]);
        c.order[1] = c.order[0];
        assert!(!c.valid());
    }
    #[test]
    fn migrate_six_sources() {
        let v = serde_json::json!({"order":[3,0,1,2,4,5],"enabled":[true,false,true,true,false,false],"pins":{"song":3},"recent":[["song",2]]});
        let c = decode(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert_eq!(c.plan("song", [true; COUNT]), [3, 2, 0, 6]);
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
            stop: AtomicBool::new(false),
            transfer: Mutex::new(false),
            limit: Instant::now() + Duration::from_secs(3),
        })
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
        )
        .unwrap();
        assert_eq!(id, 2);
        assert_eq!(events, [3, 1, 2]);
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
                |_, _, _| {}
            )
            .is_err())
        }
    }
}
