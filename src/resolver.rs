use crate::model::{LyricLine, Platform, Quality, ResolvedAudio, Song};
use crate::search::http_client;
use crate::storage;
use reqwest::blocking::Client;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

// A successful cold handshake can take over 9s on a congested gateway.
// The overall playback deadline and independent source scheduling still apply.
const RESOLVE_CONNECT: Duration = Duration::from_secs(14);
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(24);
const FAILURE_WINDOW: Duration = Duration::from_secs(90);
#[path = "xinghai.rs"]
mod xinghai;
const XINGHAI_HOSTS: [&str; 2] = [xinghai::API, "https://yy.kxwa.top/lx/api/"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Issue {
    Timeout,
    ConnectTimeout,
    Connect,
    Dns,
    Tls,
    Reset,
    Http(u16),
    Invalid,
    Missing,
    Storage,
    Restricted,
}
impl Issue {
    fn network(e: reqwest::Error) -> Self {
        if e.is_timeout() && e.is_connect() {
            Self::ConnectTimeout
        } else if e.is_timeout() {
            Self::Timeout
        } else if e.is_connect() {
            Self::connection_cause(&e)
        } else {
            Self::Invalid
        }
    }
    fn body(e: std::io::Error) -> Self {
        use std::io::ErrorKind;
        match e.kind() {
            ErrorKind::TimedOut | ErrorKind::WouldBlock => Self::Timeout,
            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => Self::Reset,
            _ if e
                .get_ref()
                .and_then(|e| e.downcast_ref::<reqwest::Error>())
                .is_some_and(reqwest::Error::is_timeout) =>
            {
                Self::Timeout
            }
            _ => Self::Connect,
        }
    }
    fn connection_cause(e: &(dyn std::error::Error + 'static)) -> Self {
        let mut cause = e.source();
        while let Some(err) = cause {
            if let Some(io) = err.downcast_ref::<std::io::Error>() {
                if matches!(
                    io.kind(),
                    std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                ) {
                    return Self::Reset;
                }
            }
            let text = err.to_string().to_lowercase();
            if ["certificate", "tls", "handshake"]
                .iter()
                .any(|v| text.contains(v))
            {
                return Self::Tls;
            }
            if ["dns", "name resolution", "lookup address"]
                .iter()
                .any(|v| text.contains(v))
            {
                return Self::Dns;
            }
            if text.contains("connection reset") {
                return Self::Reset;
            }
            cause = err.source();
        }
        Self::Connect
    }
    fn message(self) -> String {
        match self {
            Self::ConnectTimeout => "连接解析服务超时，请检查网络或稍后重试".into(),
            Self::Timeout => "解析服务响应超时，请稍后重试".into(),
            Self::Dns => "域名解析失败".into(),
            Self::Tls => "TLS 握手或证书验证失败".into(),
            Self::Reset => "连接被重置".into(),
            Self::Connect => "无法连接解析服务，请检查网络或稍后重试".into(),
            Self::Http(429) => "解析服务请求频繁，请稍后重试（429）".into(),
            Self::Http(n) => format!("解析服务暂不可用（HTTP {n}）"),
            Self::Restricted => "该来源未授权播放".into(),
            Self::Invalid => "解析服务返回了无效数据".into(),
            Self::Storage => "无法保存播放配置，请检查存储权限".into(),
            Self::Missing => "未找到匹配的可播放版本".into(),
        }
    }
    fn transient(self) -> bool {
        matches!(
            self,
            Self::Timeout
                | Self::ConnectTimeout
                | Self::Connect
                | Self::Dns
                | Self::Tls
                | Self::Reset
                | Self::Http(408 | 500..=599)
                | Self::Invalid
        )
    }
}
type Resolution = Result<ResolvedAudio, Issue>;
fn response(
    request: reqwest::blocking::RequestBuilder,
) -> Result<reqwest::blocking::Response, Issue> {
    let r = request.send().map_err(Issue::network)?;
    match r.status().as_u16() {
        200..=299 => Ok(r),
        401 => Err(Issue::Http(401)),
        403 => {
            sources::note("星海在线解析", "HTTP 403 · 无访问权限");
            Err(Issue::Restricted)
        }
        404 => Err(Issue::Missing),
        n => Err(Issue::Http(n)),
    }
}
fn read_json(request: reqwest::blocking::RequestBuilder) -> Result<Value, Issue> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let response = response(request.timeout(RESOLVE_TIMEOUT))?;
    if response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| {
            let mime = s.to_ascii_lowercase();
            mime.starts_with("audio/") || mime.starts_with("video/")
        })
    {
        return Err(Issue::Invalid);
    }
    response
        .take(256 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(Issue::body)?;
    if bytes.len() > 256 * 1024 {
        return Err(Issue::Invalid);
    }
    serde_json::from_slice(&bytes).map_err(|_| Issue::Invalid)
}

// Never report credentials, query strings or temporary playback links in errors.
#[derive(Default)]
struct Gateway {
    pending: Option<Refresh>,
    last_success: Option<(Duration, Instant)>,
    last_failure: Option<Instant>,
    failures: u8,
    settled: Option<Instant>,
    token: Option<(String, Instant)>,
    cooldown: Option<(Issue, Instant)>,
}
impl Gateway {
    fn blocked(&self, now: Instant) -> Option<Issue> {
        self.cooldown
            .filter(|(_, until)| *until > now)
            .map(|(e, _)| e)
    }
    fn reset(&mut self) {
        self.cooldown = None;
        self.failures = 0;
        self.last_failure = None;
    }
    fn record(&mut self, issue: Option<Issue>, now: Instant) {
        // A late success from a parallel request must not cancel a rate limit.
        if self.blocked(now) == Some(Issue::Http(429)) && issue != Some(Issue::Http(429)) {
            return;
        }
        self.settled = Some(now);
        match issue {
            Some(e @ Issue::Http(429)) => {
                self.reset();
                self.cooldown = Some((e, now + Duration::from_secs(60)));
            }
            Some(e) if e.transient() => {
                // A second completion while the circuit is already open
                // does not extend the timer or advance the backoff.
                if self.blocked(now).is_some() {
                    return;
                }
                // Start the retry window at the end of a previous pause, so
                // the longest pause cannot reset its own failure streak.
                let baseline = self.cooldown.map(|(_, until)| until).or(self.last_failure);
                self.failures = if baseline
                    .is_some_and(|t| now.saturating_duration_since(t) < FAILURE_WINDOW)
                {
                    self.failures.saturating_add(1).min(5)
                } else {
                    1
                };
                self.last_failure = Some(now);
                self.cooldown = match self.failures {
                    0 | 1 => None,
                    n => {
                        let secs = (20_u64 << (n - 2)).min(120);
                        Some((e, now + Duration::from_secs(secs)))
                    }
                };
            }
            _ => self.reset(),
        }
    }
    fn reachable(&mut self, now: Instant) {
        self.record(None, now)
    }
    fn observe(&mut self, start: Instant, issue: Option<Issue>, now: Instant) -> bool {
        // Overlapping requests can await one token job. A late failure must
        // not count it twice or override a newer successful probe.
        if issue.is_some_and(Issue::transient) && self.settled.is_some_and(|at| at > start) {
            return false;
        }
        self.record(issue, now);
        true
    }
}
// A track can be matched against several catalogs. One transport outage must
// not count as several failures just because these catalogs share a gateway.
struct GatewayPass<'a> {
    speculative: bool,
    failed: [Option<Issue>; XINGHAI_HOSTS.len()],
    active: &'a dyn Fn() -> bool,
    opened: Instant,
    request_started: Instant,
    sent: bool,
}
impl<'a> GatewayPass<'a> {
    fn new(active: &'a dyn Fn() -> bool) -> Self {
        let now = Instant::now();
        Self {
            speculative: false,
            failed: [None; XINGHAI_HOSTS.len()],
            active,
            opened: now,
            request_started: now,
            sent: false,
        }
    }
    // Only real outcomes should affect a catalog's success rate. Replaying
    // the reason from a skipped gateway is not a new network observation.
    fn attempted(&self) -> bool {
        self.sent && (self.active)()
    }

    // Eligibility may shrink during a playback but never grow. Snapshot all
    // hosts before the first blocking operation, even if the preferred one
    // is not itself cooling. A future playback gets a fresh snapshot.
    fn freeze(&mut self, states: &[Mutex<Gateway>]) -> Result<(), Issue> {
        for (failed, state) in self.failed.iter_mut().zip(states) {
            let blocked = state.lock().ok().and_then(|g| g.blocked(self.opened));
            if blocked == Some(Issue::Http(429)) || *failed == Some(Issue::Http(429)) {
                self.failed.fill(Some(Issue::Http(429)));
                return Err(Issue::Http(429));
            }
            if failed.is_none() {
                *failed = blocked;
            }
        }
        if (self.active)() {
            Ok(())
        } else {
            Err(Issue::Missing)
        }
    }
}
static GATEWAYS: std::sync::LazyLock<Gateways> =
    std::sync::LazyLock::new(|| Arc::new(std::array::from_fn(|_| Mutex::new(Gateway::default()))));

fn installation_id(dir: &std::path::Path) -> std::io::Result<String> {
    use ring::rand::{SecureRandom, SystemRandom};
    use std::io::Write;
    let path = dir.join("resolver-id");
    if let Ok(id) = fs::read_to_string(&path) {
        if id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Ok(id);
        }
    }
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| std::io::Error::other("random"))?;
    let id = bytes.iter().map(|v| format!("{v:02x}")).collect::<String>();
    fs::create_dir_all(dir)?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)?;
    file.write_all(id.as_bytes())?;
    Ok(id)
}
fn device_id() -> Result<&'static str, Issue> {
    static ID: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    ID.get_or_init(|| installation_id(&storage::cache_dir().with_file_name("verified")).ok())
        .as_deref()
        .ok_or(Issue::Storage)
}
fn fetch_token(client: &Client, base: &str, state: &Mutex<Gateway>) -> Result<String, Issue> {
    if let Ok(g) = state.lock() {
        if let Some((token, until)) = &g.token {
            if *until > Instant::now() {
                return Ok(token.clone());
            }
        }
    }
    if base == xinghai::API {
        let token = xinghai::session(client, base, device_id()?)?;
        if let Ok(mut g) = state.lock() {
            g.token = Some((token.clone(), Instant::now() + Duration::from_secs(270)));
        }
        return Ok(token);
    }
    let json = read_json(
        client
            .get(format!("{base}token.php"))
            .query(&[("device_id", device_id()?)])
            .header("User-Agent", "lx-music")
            .header("X-Client", "LX-Music-Mobile"),
    )?;
    check_code(&json)?;
    let token = json
        .pointer("/data/token")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or(Issue::Invalid)?
        .to_string();
    let ttl = json
        .pointer("/data/expires_in")
        .and_then(Value::as_u64)
        .unwrap_or(240)
        .min(86400);
    let until = Instant::now() + Duration::from_secs(ttl - 30.min(ttl / 5));
    if let Ok(mut g) = state.lock() {
        g.token = Some((token.clone(), until))
    }
    Ok(token)
}
fn check_code(json: &Value) -> Result<(), Issue> {
    let code = json["code"]
        .as_u64()
        .or_else(|| json["code"].as_str()?.parse().ok());
    match code {
        Some(401 | 403) => Err(Issue::Restricted),
        Some(429) => Err(Issue::Http(429)),
        Some(n @ 500..=599) => Err(Issue::Http(n as u16)),
        _ => Ok(()),
    }
}
// Only token preparation may overlap across endpoints. All callers sharing a
// cold host join the same short-lived job. A cancelled song never starts an
// audio lookup after its token arrives. At most one worker per host can run.
type Gateways = Arc<[Mutex<Gateway>; 2]>;
type Refresh = Arc<OnceLock<Result<String, Issue>>>;
const STAGGER: Duration = Duration::from_millis(620);
const POLL: Duration = Duration::from_millis(12);
struct Ticket {
    cached: bool,
    value: Refresh,
}
fn limited(states: &[Mutex<Gateway>]) -> bool {
    let now = Instant::now();
    states.iter().any(|s| {
        s.lock()
            .is_ok_and(|g| g.blocked(now) == Some(Issue::Http(429)))
    })
}
fn prepare_token(
    states: &Gateways,
    i: usize,
    load: impl FnOnce(&Mutex<Gateway>) -> Result<String, Issue> + Send + 'static,
) -> Ticket {
    let mut g = states[i].lock().unwrap();
    if let Some((value, _)) = g.token.as_ref().filter(|(_, t)| *t > Instant::now()) {
        return Ticket {
            cached: true,
            value: Arc::new(OnceLock::from(Ok(value.clone()))),
        };
    }
    if let Some(value) = &g.pending {
        return Ticket {
            cached: false,
            value: value.clone(),
        };
    }
    let value = Refresh::default();
    g.pending = Some(value.clone());
    drop(g);
    let complete = value.clone();
    let hosts = states.clone();
    if std::thread::Builder::new()
        .name("resolver-session".into())
        .spawn(move || {
            let already_limited = limited(&*hosts);
            let result = if already_limited {
                Err(Issue::Http(429))
            } else {
                load(&hosts[i])
            };
            let mut g = hosts[i].lock().unwrap();
            // The initiator may already have returned on a faster gateway.
            if !already_limited && result == Err(Issue::Http(429)) {
                g.record(Some(Issue::Http(429)), Instant::now());
            }
            let _ = complete.set(result);
            g.pending = None;
        })
        .is_err()
    {
        let _ = value.set(Err(Issue::Connect));
        states[i].lock().unwrap().pending = None;
    }
    Ticket {
        cached: false,
        value,
    }
}

fn begin_token(client: &Client, i: usize) -> Ticket {
    let c = client.clone();
    prepare_token(&GATEWAYS, i, move |state| {
        fetch_token(&c, XINGHAI_HOSTS[i], state)
    })
}

fn check_active(
    states: &[Mutex<Gateway>],
    active: &dyn Fn() -> bool,
    tickets: &[Option<Ticket>; 2],
) -> Result<(), Issue> {
    if limited(states) {
        return Err(Issue::Http(429));
    }
    for t in tickets.iter().flatten() {
        match t.value.get() {
            Some(Err(Issue::Http(401 | 403) | Issue::Restricted)) => return Err(Issue::Restricted),
            Some(Err(e @ (Issue::Http(429) | Issue::Storage))) => return Err(*e),
            _ => (),
        }
    }
    if active() {
        Ok(())
    } else {
        Err(Issue::Missing)
    }
}

// No second business request on a slow response. If startup itself lags,
// prepare the second host, then resolve on the first ready session only.
// An immediate failure still uses the normal sequential fallback.
fn warm_order(
    states: &[Mutex<Gateway>],
    first: usize,
    active: &dyn Fn() -> bool,
    tickets: &mut [Option<Ticket>; 2],
    start: impl Fn(usize) -> Ticket,
) -> Result<usize, Issue> {
    check_active(states, active, tickets)?;
    let at = Instant::now();
    if states[first].lock().is_ok_and(|g| g.blocked(at).is_some()) {
        return Ok(first);
    }
    tickets[first] = Some(start(first));
    loop {
        check_active(states, active, tickets)?;
        for i in [first, 1 - first] {
            if tickets[i].as_ref().is_some_and(|t| t.value.get().is_some()) {
                return Ok(i);
            }
        }
        if at.elapsed() >= STAGGER && tickets[1 - first].is_none() {
            if states[1 - first]
                .lock()
                .is_ok_and(|g| g.blocked(Instant::now()).is_some())
            {
                return Ok(first);
            }
            tickets[1 - first] = Some(start(1 - first));
        } else {
            std::thread::sleep(POLL)
        }
    }
}

fn recent_host(states: &[Mutex<Gateway>], now: Instant) -> Option<usize> {
    let recent = |i: usize| {
        states
            .get(i)?
            .lock()
            .ok()?
            .last_success
            .filter(|(_, at)| now.saturating_duration_since(*at) < Duration::from_secs(180))
            .map(|(delay, _)| delay)
    };
    let margin = Duration::from_millis(150);
    match (recent(0), recent(1)) {
        (Some(a), Some(b)) if a + margin < b => Some(0),
        (Some(a), Some(b)) if b + margin < a => Some(1),
        (None, Some(_)) => Some(1),
        _ => None,
    }
}

fn preferred(states: &[Mutex<Gateway>]) -> usize {
    if let Some(i) = recent_host(states, Instant::now()) {
        if sources::options().2 {
            return i;
        }
    }
    usize::from(states.len() == 2 && playback::public_mesh::prefer_second())
}

fn resolve_on(
    client: &Client,
    i: usize,
    params: &[(&str, String)],
    active: &dyn Fn() -> bool,
    tickets: &mut [Option<Ticket>; 2],
) -> Resolution {
    let hosts = &**GATEWAYS;
    let mut refreshed = false;
    let json = loop {
        check_active(hosts, active, tickets)?;
        let ticket = tickets[i].get_or_insert_with(|| begin_token(client, i));
        let cached = ticket.cached;
        let value = ticket.value.clone();
        let token = loop {
            check_active(hosts, active, tickets)?;
            if let Some(result) = value.get() {
                break result.clone()?;
            }
            std::thread::sleep(POLL)
        };
        let result = fetch_lookup(client, XINGHAI_HOSTS[i], params, &token, i == 0);
        let expired = match &result {
            Err(Issue::Http(401)) => true,
            Ok(v) => v["code"] == 401 || v["code"] == "401",
            _ => false,
        };
        if !cached || !expired || refreshed {
            break result?;
        }
        // A late 401 must not invalidate a session another request refreshed.
        if let Ok(mut g) = hosts[i].lock() {
            if g.token
                .as_ref()
                .is_some_and(|(current, _)| *current == token)
            {
                g.token = None;
            }
        }
        tickets[i] = None;
        refreshed = true;
    };
    check_active(hosts, active, tickets)?;
    xinghai::parse(&json, false)
}
fn fetch_lookup(
    client: &Client,
    endpoint: &str,
    params: &[(&str, String)],
    token: &str,
    modern: bool,
) -> Result<Value, Issue> {
    let label = if modern {
        xinghai::platform_client()
    } else {
        "LX-Music-Mobile".into()
    };
    read_json(
        client
            .get(endpoint)
            .query(params)
            .header("X-Token", token)
            .header("X-Client", label)
            .header("Accept", "application/json"),
    )
}
fn try_hosts(
    states: &[Mutex<Gateway>],
    pass: &mut GatewayPass,
    run: impl FnMut(usize, &Mutex<Gateway>) -> Resolution,
) -> Resolution {
    try_in_order(states, pass, preferred(states), run)
}
fn try_in_order(
    states: &[Mutex<Gateway>],
    pass: &mut GatewayPass,
    first: usize,
    mut run: impl FnMut(usize, &Mutex<Gateway>) -> Resolution,
) -> Resolution {
    pass.sent = false;
    let mut reason = Issue::Missing;
    let mut skipped = Issue::Missing;
    for index in 0..states.len() {
        pass.freeze(states)?;
        let i = if first == 1 { 1 - index } else { index };
        if let Some(e) = pass.failed[i] {
            skipped = e;
            continue;
        }
        let state = &states[i];
        let start = Instant::now();
        let result = run(i, state);
        // A rate limit is binding even if a different song is selected now.
        if matches!(result, Err(Issue::Http(429))) {
            if let Ok(mut g) = state.lock() {
                g.record(Some(Issue::Http(429)), Instant::now());
            }
            pass.failed.fill(Some(Issue::Http(429)));
            return result;
        }
        if limited(states) {
            pass.failed.fill(Some(Issue::Http(429)));
            return Err(Issue::Http(429));
        }
        if !(pass.active)() {
            return Err(Issue::Missing);
        }
        if pass.speculative {
            return result;
        }
        let issue = result.as_ref().err().copied();
        if let Some(e) = issue.filter(|e| e.transient()) {
            pass.failed[i] = Some(e);
        }
        let real = state
            .lock()
            .is_ok_and(|mut g| g.observe(pass.request_started, issue, Instant::now()));
        if real {
            pass.sent = true;
            if result.is_ok() || issue.is_some_and(Issue::transient) {
                playback::public_mesh::gateway(i, result.is_ok(), start)
            }
            if let Some(e) = issue {
                sources::note(
                    if i == 0 {
                        "星海聚合"
                    } else {
                        "星海兼容"
                    },
                    &e.message(),
                );
            }
        }
        match result {
            Ok(v) => return Ok(v),
            Err(Issue::Http(401 | 403)) => return Err(Issue::Restricted),
            Err(e @ (Issue::Restricted | Issue::Storage)) => return Err(e),
            Err(e) if e != Issue::Missing => {
                if real {
                    reason = e
                } else {
                    skipped = e
                }
            }
            _ => {}
        }
    }
    Err(if pass.attempted() { reason } else { skipped })
}
fn request_xinghai(
    client: &Client,
    pass: &mut GatewayPass,
    params: &[(&str, String)],
) -> Resolution {
    let states = &**GATEWAYS;
    let active = pass.active;
    let speculative = pass.speculative;
    pass.sent = false;
    pass.request_started = Instant::now();
    pass.freeze(states)?;
    let warm = !speculative && pass.failed.iter().all(Option::is_none);
    let mut tickets = [None, None];
    let started = Instant::now();
    let first = if warm {
        Some(warm_order(
            states,
            preferred(states),
            active,
            &mut tickets,
            |i| begin_token(client, i),
        )?)
    } else {
        None
    };
    let run = |i: usize, state: &Mutex<Gateway>| {
        let start = if first == Some(i) {
            started
        } else {
            Instant::now()
        };
        let result = resolve_on(client, i, params, active, &mut tickets);
        if result.is_ok() && !speculative && active() {
            if let Ok(mut g) = state.lock() {
                g.last_success = Some((start.elapsed(), Instant::now()));
            }
        }
        result
    };
    match first {
        Some(i) => try_in_order(states, pass, i, run),
        None => try_hosts(states, pass, run),
    }
}

#[cfg(test)]
mod gateway_tests {
    use super::*;
    fn ready() -> Ticket {
        Ticket {
            cached: true,
            value: Arc::new(OnceLock::from(Ok("test".into()))),
        }
    }
    fn hosts() -> Gateways {
        Arc::new(std::array::from_fn(|_| Mutex::new(Gateway::default())))
    }
    #[test]
    fn cooling_host_cannot_rejoin_mid_lookup_in_either_order() {
        for first in [0, 1] {
            let states = hosts();
            let other = 1 - first;
            let t = Instant::now();
            states[other].lock().unwrap().cooldown =
                Some((Issue::ConnectTimeout, t + Duration::from_secs(1)));
            let mut pass = GatewayPass::new(&|| true);
            let result = try_in_order(&*states, &mut pass, first, |i, _| {
                assert_eq!(i, first);
                // Simulate the other host's cooldown expiring while the
                // connection above was pending, without sleeping for seconds.
                states[other].lock().unwrap().cooldown = None;
                Err(Issue::Timeout)
            });
            assert_eq!(result.unwrap_err(), Issue::Timeout);
            assert!(pass.attempted());
            let next = try_in_order(&*states, &mut pass, other, |_, _| {
                panic!("same playback retried")
            });
            assert!(next.is_err());
            assert!(!pass.attempted());
            let out = try_in_order(&*states, &mut GatewayPass::new(&|| true), other, |i, _| {
                assert_eq!(i, other);
                Err(Issue::Restricted)
            });
            assert_eq!(out.unwrap_err(), Issue::Restricted);
        }
    }

    #[test]
    fn both_paused_do_not_create_failure_samples_or_override_live_misses() {
        let states = hosts();
        let now = Instant::now();
        for s in states.iter() {
            let mut g = s.lock().unwrap();
            g.record(Some(Issue::ConnectTimeout), now);
            g.record(Some(Issue::ConnectTimeout), now);
        }
        let mut pass = GatewayPass::new(&|| true);
        for _ in 0..2 {
            let r = try_hosts(&*states, &mut pass, |_, _| panic!("paused"));
            assert_eq!(r.unwrap_err(), Issue::ConnectTimeout);
            assert!(!pass.attempted());
            states[0].lock().unwrap().reachable(Instant::now());
        }
        let mut next = GatewayPass::new(&|| true);
        let r = try_hosts(&*states, &mut next, |i, _| {
            assert_eq!(i, 0);
            Err(Issue::Missing)
        });
        assert_eq!(r.unwrap_err(), Issue::Missing);
        assert!(next.attempted());
        assert_eq!(states[1].lock().unwrap().failures, 2);
    }

    #[test]
    fn progressive_delays_are_bounded_and_reset_on_recovery() {
        let mut g = Gateway::default();
        let mut now = Instant::now();
        g.record(Some(Issue::ConnectTimeout), now);
        assert!(g.blocked(now).is_none());
        for seconds in [20, 40, 80, 120, 120, 120] {
            now += Duration::from_secs(1);
            g.record(Some(Issue::ConnectTimeout), now);
            let until = now + Duration::from_secs(seconds);
            assert_eq!(g.cooldown, Some((Issue::ConnectTimeout, until)));
            g.record(Some(Issue::Reset), now + Duration::from_secs(1));
            assert_eq!(g.cooldown, Some((Issue::ConnectTimeout, until)));
            assert_eq!(g.blocked(until), None);
            now = until;
        }
        g.record(None, now);
        g.record(Some(Issue::Connect), now);
        assert_eq!(g.failures, 1);
        assert_eq!(g.blocked(now), None);
        g.record(Some(Issue::Connect), now);
        now += Duration::from_secs(20) + FAILURE_WINDOW;
        g.record(Some(Issue::Connect), now);
        assert!(g.blocked(now).is_none());
        assert_eq!(g.failures, 1);
        g.reachable(now);
        assert_eq!(g.failures, 0);
    }

    #[test]
    fn overlap_and_old_failures_do_not_undo_success_or_double_count() {
        let mut g = Gateway::default();
        let start = Instant::now();
        let first = start + Duration::from_millis(5);
        let late = first + Duration::from_millis(5);
        assert!(g.observe(start, Some(Issue::Connect), first));
        assert!(!g.observe(start, Some(Issue::Connect), late));
        assert_eq!(g.failures, 1);
        assert!(g.observe(first, None, late));
        assert!(!g.observe(start, Some(Issue::Timeout), late));
        assert_eq!(g.failures, 0);
        assert!(g.blocked(late).is_none());
    }

    #[test]
    fn concurrent_rate_limit_stops_fallback_and_cancelled_429_still_counts() {
        let states = hosts();
        let mut pass = GatewayPass::new(&|| true);
        let r = try_in_order(&*states, &mut pass, 0, |i, _| {
            assert_eq!(i, 0);
            states[1]
                .lock()
                .unwrap()
                .record(Some(Issue::Http(429)), Instant::now());
            Err(Issue::Timeout)
        });
        assert_eq!(r.unwrap_err(), Issue::Http(429));
        assert_eq!(states[0].lock().unwrap().failures, 0);
        let states = hosts();
        let active = std::cell::Cell::new(true);
        let check = || active.get();
        let mut pass = GatewayPass::new(&check);
        let r = try_in_order(&*states, &mut pass, 1, |_, _| {
            active.set(false);
            Err(Issue::Http(429))
        });
        assert_eq!(r.unwrap_err(), Issue::Http(429));
        assert!(limited(&*states));
        assert!(!pass.attempted());
    }

    #[test]
    fn diagnostics_distinguish_connection_from_response_without_url() {
        use std::io::{Error, ErrorKind};
        assert_eq!(
            Issue::body(Error::from(ErrorKind::TimedOut)),
            Issue::Timeout
        );
        assert_eq!(
            Issue::body(Error::from(ErrorKind::ConnectionReset)),
            Issue::Reset
        );
        assert!(Issue::ConnectTimeout.transient());
        assert_ne!(Issue::ConnectTimeout.message(), Issue::Timeout.message());
        let hidden = "https://hidden.invalid/?private=test";
        assert!(!Issue::body(Error::other(hidden)).message().contains(hidden));
    }

    #[test]
    fn ready_session_avoids_the_other_host_and_obeys_recent_latency() {
        let states = hosts();
        let now = Instant::now();
        states[0].lock().unwrap().last_success = Some((Duration::from_millis(1800), now));
        states[1].lock().unwrap().last_success = Some((Duration::from_millis(350), now));
        assert_eq!(recent_host(&*states, now), Some(1));
        assert_eq!(recent_host(&*states, now + Duration::from_secs(181)), None);
        let first = warm_order(&*states, 1, &|| true, &mut [None, None], |i| {
            assert_eq!(i, 1);
            ready()
        });
        assert_eq!(first, Ok(1));
    }

    #[test]
    fn delayed_second_session_and_late_rate_limit_cover_both_orders() {
        let states = hosts();
        let mut pending = [None, None];
        let at = Instant::now();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let wait = Mutex::new(Some(rx));
        let first = warm_order(&*states, 0, &|| true, &mut pending, |i| {
            if i == 1 {
                assert!(at.elapsed() >= STAGGER);
                return ready();
            }
            let rx = wait.lock().unwrap().take().unwrap();
            prepare_token(&states, i, move |_| {
                let _ = rx.recv_timeout(Duration::from_secs(4));
                Err(Issue::Http(429))
            })
        });
        assert_eq!(first, Ok(1));
        tx.send(()).unwrap();
        let end = Instant::now() + Duration::from_secs(2);
        while !limited(&*states) {
            assert!(Instant::now() < end);
            std::thread::sleep(POLL);
        }
        for i in [0, 1] {
            let out = try_in_order(
                &*states,
                &mut GatewayPass::new(&|| true),
                i,
                |_, _| panic!(),
            );
            assert_eq!(out.unwrap_err(), Issue::Http(429));
        }
    }

    #[test]
    fn simultaneous_cold_requests_join_and_cancelled_callers_stop() {
        let states = hosts();
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let a = prepare_token(&states, 0, move |_| {
            let _ = rx.recv_timeout(Duration::from_secs(4));
            Ok("test".into())
        });
        let b = prepare_token(&states, 0, |_| panic!("duplicate refresh"));
        assert!(Arc::ptr_eq(&a.value, &b.value));
        let live = std::cell::Cell::new(true);
        let result = warm_order(&*states, 0, &|| live.get(), &mut [None, None], |i| {
            assert_eq!(i, 0);
            live.set(false);
            prepare_token(&states, i, |_| panic!("duplicate refresh"))
        });
        assert_eq!(result, Err(Issue::Missing));
        tx.send(()).unwrap();
        let end = Instant::now() + Duration::from_secs(2);
        while b.value.get().is_none() {
            assert!(Instant::now() < end);
            std::thread::sleep(POLL);
        }
        assert!(matches!(b.value.get(), Some(Ok(_))));
    }

    #[test]
    fn slow_sessions_are_not_cut_off_by_stagger_and_denials_stop() {
        let states = hosts();
        let mut pending = [None, None];
        let a = Refresh::default();
        let first = warm_order(&*states, 0, &|| true, &mut pending, |i| {
            if i == 1 {
                a.set(Ok("ready".into())).unwrap();
            }
            Ticket {
                cached: false,
                value: if i == 0 {
                    a.clone()
                } else {
                    Refresh::default()
                },
            }
        });
        assert_eq!(first, Ok(0));
        for err in [Issue::Http(401), Issue::Restricted, Issue::Http(429)] {
            let result = warm_order(&*states, 0, &|| true, &mut [None, None], |i| {
                assert_eq!(i, 0);
                Ticket {
                    cached: false,
                    value: Arc::new(OnceLock::from(Err(err))),
                }
            });
            assert_eq!(
                result,
                Err(if err == Issue::Http(429) {
                    err
                } else {
                    Issue::Restricted
                })
            );
        }
    }

    #[test]
    fn distinct_installations_reuse_local_id() {
        let dir = std::env::temp_dir().join(format!(
            "rm-id-{}-{}",
            std::process::id(),
            env!("CARGO_PKG_NAME")
        ));
        let a = installation_id(&dir).unwrap();
        assert_eq!(a, installation_id(&dir).unwrap());
        assert_ne!(a, installation_id(&dir.join("second")).unwrap());
        for d in [dir.join("second"), dir] {
            fs::remove_file(d.join("resolver-id")).unwrap();
            fs::remove_dir(d).unwrap()
        }
    }
    #[test]
    fn cached_tokens_are_scoped_and_codes_are_checked() {
        let client = Client::builder().no_proxy().build().unwrap();
        for token in ["first", "second"] {
            let state = Mutex::new(Gateway {
                token: Some((token.into(), Instant::now() + Duration::from_secs(5))),
                ..Gateway::default()
            });
            assert_eq!(fetch_token(&client, "unused", &state).unwrap(), token);
        }
        assert_eq!(
            check_code(&serde_json::json!({"code":"429"})),
            Err(Issue::Http(429))
        );
        assert_eq!(
            check_code(&serde_json::json!({"code":504})),
            Err(Issue::Http(504))
        );
    }
    #[test]
    fn outage_backoff_and_recovery() {
        let states = [
            Mutex::new(Gateway::default()),
            Mutex::new(Gateway::default()),
        ];
        let mut calls = vec![];
        for _ in 0..3 {
            let result = try_hosts(&states, &mut GatewayPass::new(&|| true), |i, _| {
                calls.push(i);
                if i == 0 {
                    Err(Issue::Http(504))
                } else {
                    Ok(ResolvedAudio {
                        downloadable: true,
                        url: "test".into(),
                        via: String::new(),
                        format: String::new(),
                    })
                }
            });
            assert!(result.is_ok());
        }
        assert_eq!(calls, [0, 1, 0, 1, 1]);
        let g = states[0].lock().unwrap();
        assert_eq!(g.blocked(Instant::now() + Duration::from_secs(21)), None);
    }
    #[test]
    fn failed_gateway_is_counted_once_per_playback() {
        let states = [
            Mutex::new(Gateway::default()),
            Mutex::new(Gateway::default()),
        ];
        let mut calls = 0;
        for pass_index in 0..3 {
            let mut pass = GatewayPass::new(&|| true);
            for _ in 0..3 {
                let result = try_hosts(&states, &mut pass, |_, _| {
                    calls += 1;
                    Err(Issue::Timeout)
                });
                assert_eq!(result.unwrap_err(), Issue::Timeout);
            }
            assert_eq!(calls, [2, 4, 4][pass_index]);
        }
        let mut g = states[0].lock().unwrap();
        let now = Instant::now();
        assert_eq!(g.blocked(now), Some(Issue::Timeout));
        g.reachable(now);
        assert_eq!(g.blocked(now), None);
    }
    #[test]
    fn stale_failures_recovery_and_rate_limits() {
        let mut g = Gateway::default();
        let now = Instant::now();
        g.record(Some(Issue::Connect), now);
        assert_eq!(g.blocked(now), None);
        let later = now + FAILURE_WINDOW + Duration::from_secs(1);
        g.record(Some(Issue::Timeout), later);
        assert_eq!(g.blocked(later), None);
        g.record(None, later);
        g.record(Some(Issue::Reset), later);
        assert_eq!(g.blocked(later), None);
        g.record(Some(Issue::Http(429)), later);
        g.reachable(later);
        g.record(None, later);
        assert_eq!(
            g.blocked(later + Duration::from_secs(59)),
            Some(Issue::Http(429))
        );
        assert_eq!(g.blocked(later + Duration::from_secs(61)), None);
    }
    #[test]
    fn prewarm_does_not_penalize_a_timeout_but_obeys_rate_limits() {
        let states = [
            Mutex::new(Gateway::default()),
            Mutex::new(Gateway::default()),
        ];
        let mut pass = GatewayPass::new(&|| true);
        pass.speculative = true;
        for failure in [Issue::Timeout, Issue::Http(429)] {
            let out = try_hosts(&states, &mut pass, |i, _| {
                assert_eq!(i, 0);
                Err(failure)
            });
            assert_eq!(out.unwrap_err(), failure);
            let g = states[0].lock().unwrap();
            assert!(g.last_failure.is_none());
            assert_eq!(
                g.blocked(Instant::now()),
                (failure == Issue::Http(429)).then_some(failure)
            );
        }
    }
    #[test]
    fn cancelled_pass_cannot_cool_down_a_gateway() {
        let states = [
            Mutex::new(Gateway::default()),
            Mutex::new(Gateway::default()),
        ];
        let active = std::cell::Cell::new(true);
        let check = || active.get();
        let mut pass = GatewayPass::new(&check);
        let _ = try_hosts(&states, &mut pass, |i, _| {
            assert_eq!(i, 0);
            active.set(false);
            Err(Issue::Timeout)
        });
        assert!(states[0].lock().unwrap().last_failure.is_none());
    }
    #[test]
    fn slow_metadata_response_survives_old_twelve_second_limit() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0; 512];
            assert!(stream.read(&mut buf).unwrap() > 0);
            std::thread::sleep(Duration::from_millis(13100));
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\n{{}}"
            )
            .unwrap();
        });
        let client = Client::builder().no_proxy().build().unwrap();
        let result = read_json(client.get(format!("http://{addr}/metadata")));
        t.join().unwrap();
        assert_eq!(result.unwrap(), serde_json::json!({}));
        assert!(RESOLVE_CONNECT >= Duration::from_secs(10));
        assert!(RESOLVE_TIMEOUT >= Duration::from_secs(18));
    }
    #[test]
    fn respect_denials_and_rate_limits() {
        for err in [Issue::Restricted, Issue::Http(429)] {
            let states = [
                Mutex::new(Gateway::default()),
                Mutex::new(Gateway::default()),
            ];
            let result = try_hosts(&states, &mut GatewayPass::new(&|| true), |i, _| {
                assert_eq!(i, 0);
                Err(err)
            });
            assert_eq!(result.unwrap_err(), err);
        }
    }
    #[test]
    fn http_failures_are_distinct() {
        use std::io::{Read, Write};
        for (status, body, expected) in [
            (504, "gateway", Issue::Http(504)),
            (200, "<html>no</html>", Issue::Invalid),
            (403, "denied", Issue::Restricted),
            (429, "limited", Issue::Http(429)),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut s, _) = listener.accept().unwrap();
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                write!(s,"HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap()
            });
            let client = Client::builder().no_proxy().build().unwrap();
            let e = read_json(client.get(format!("http://{addr}/"))).unwrap_err();
            assert_eq!(e, expected);
            server.join().unwrap()
        }
    }
}

fn resolve_kuwo_anti(client: &Client, rid: &str) -> Resolution {
    let url = format!(
        "https://antiserver.kuwo.cn/anti.s?type=convert_url&rid=MUSIC_{}&format=mp3&response=url",
        rid.trim_start_matches("MUSIC_")
    );
    let resp = response(client.get(&url).timeout(Duration::from_secs(12)))?;
    let text = resp.text().map_err(Issue::network)?.trim().to_string();
    if reqwest::Url::parse(&text).is_ok_and(|url| xinghai::public_media(&url)) {
        return Ok(ResolvedAudio {
            downloadable: true,
            url: text,
            via: "通道 B".to_string(),
            format: "mp3".to_string(),
        });
    }
    Err(Issue::Missing)
}

#[path = "playback.rs"]
mod playback;
#[cfg(test)]
pub use playback::fetch_audio_file;
pub(crate) use playback::online_download;
#[cfg(test)]
pub(crate) use playback::xinghai_tests::verify_five_transfers;
pub(crate) use playback::{fetch_with_library, libraries, peer, prewarm, sources, stream};

pub fn fetch_cover_bytes(song: &Song) -> Option<(Vec<u8>, PathBuf)> {
    if matches!(song.platform, Platform::Local | Platform::Open) {
        return None;
    }
    let path = storage::cached_cover_path(song);
    if path.exists() {
        if let Ok(b) = fs::read(&path) {
            if b.len() > 256 {
                return Some((b, path));
            }
        }
    }
    let url = song.cover_url.as_ref()?;
    let client = http_client(10);
    let resp = client.get(url).send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().ok()?.to_vec();
    if bytes.len() < 256 {
        return None;
    }
    let _ = fs::write(&path, &bytes);
    Some((bytes, path))
}

pub fn fetch_lyrics(song: &Song) -> Vec<LyricLine> {
    let client = http_client(8);
    match song.platform {
        Platform::Local | Platform::Open | Platform::Kugou | Platform::Migu => Vec::new(),
        Platform::Kuwo => fetch_kuwo_lyrics(&client, &song.id),
        Platform::QQ => fetch_qq_lyrics(&client, &song.id),
        Platform::Netease => fetch_netease_lyrics(&client, &song.id),
    }
}

fn fetch_kuwo_lyrics(client: &Client, rid: &str) -> Vec<LyricLine> {
    let url = format!(
        "https://www.kuwo.cn/openapi/v1/www/lyric/getlyric?musicId={}",
        rid.trim_start_matches("MUSIC_")
    );
    let Ok(resp) = client
        .get(&url)
        .header("Referer", "https://www.kuwo.cn/")
        .send()
    else {
        return Vec::new();
    };
    let Ok(json) = resp.json::<Value>() else {
        return Vec::new();
    };
    let Some(list) = json.pointer("/data/lrclist").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|item| {
            let t = item.get("time").and_then(|v| match v {
                Value::String(s) => s.parse::<f64>().ok(),
                Value::Number(n) => n.as_f64(),
                _ => None,
            })?;
            let text = item
                .get("lineLyric")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            (!text.is_empty()).then_some(LyricLine {
                time_secs: t,
                text,
                translation: item
                    .get("translateLyric")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
            })
        })
        .collect()
}

fn fetch_qq_lyrics(client: &Client, mid: &str) -> Vec<LyricLine> {
    let url = format!(
        "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid={}&format=json&nobase64=1",
        urlencoding::encode(mid)
    );
    let Ok(resp) = client
        .get(&url)
        .header("Referer", "https://y.qq.com/")
        .send()
    else {
        return Vec::new();
    };
    let Ok(json) = resp.json::<Value>() else {
        return Vec::new();
    };
    let raw = json
        .get("lyric")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    bilingual(
        raw,
        json.pointer("/trans")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )
}

fn fetch_netease_lyrics(client: &Client, id: &str) -> Vec<LyricLine> {
    let url = format!(
        "https://music.163.com/api/song/lyric?id={}&lv=1&tv=1",
        urlencoding::encode(id)
    );
    let Ok(resp) = client
        .get(&url)
        .header("Referer", "https://music.163.com/")
        .send()
    else {
        return Vec::new();
    };
    let Ok(json) = resp.json::<Value>() else {
        return Vec::new();
    };
    let raw = json
        .pointer("/lrc/lyric")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    bilingual(
        raw,
        json.pointer("/tlyric/lyric")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    )
}

pub fn parse_lrc(raw: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let mut rest = line.trim();
        let mut times = Vec::new();
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else { break };
            let tag = &rest[1..end];
            if let Some(secs) = parse_lrc_time(tag) {
                times.push(secs);
                rest = &rest[end + 1..];
            } else {
                break;
            }
        }
        let text = rest
            .replace("&apos;", "'")
            .replace("&amp;", "&")
            .trim()
            .to_string();
        if !text.is_empty() && !times.is_empty() {
            for t in times {
                lines.push(LyricLine {
                    time_secs: t,
                    text: text.clone(),
                    translation: String::new(),
                });
            }
        }
    }
    lines.sort_by(|a, b| {
        a.time_secs
            .partial_cmp(&b.time_secs)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    lines
}

fn parse_lrc_time(tag: &str) -> Option<f64> {
    let (m_str, s_str) = tag.split_once(':')?;
    let mins: f64 = m_str.trim().parse().ok()?;
    let secs: f64 = s_str.trim().parse().ok()?;
    Some(mins * 60.0 + secs)
}

fn bilingual(raw: &str, translated: &str) -> Vec<LyricLine> {
    let mut lines = parse_lrc(raw);
    for sub in parse_lrc(translated) {
        let i = lines.partition_point(|l| l.time_secs < sub.time_secs);
        if let Some(line) = lines[i.saturating_sub(1)..(i + 1).min(lines.len())]
            .iter()
            .min_by(|a, b| {
                (a.time_secs - sub.time_secs)
                    .abs()
                    .total_cmp(&(b.time_secs - sub.time_secs).abs())
            })
        {
            if (line.time_secs - sub.time_secs).abs() <= 0.35
                && line.text != sub.text
                && sub.text != "//"
            {
                let index = if i < lines.len() && lines[i].time_secs == line.time_secs {
                    i
                } else {
                    i - 1
                };
                lines[index].translation = sub.text;
            }
        }
    }
    lines
}
#[test]
fn translation_sync() {
    let l = bilingual("[00:01]A\n[00:03]B", "[00:01.05]甲\n[00:06]丙");
    assert_eq!(l[0].translation, "甲");
    assert!(l[1].translation.is_empty());
}
