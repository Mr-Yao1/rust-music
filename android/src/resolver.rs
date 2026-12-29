use crate::model::{LyricLine, Platform, Quality, ResolvedAudio, Song};
use crate::search::{http_client, search_kuwo, search_netease};
use crate::storage;
use reqwest::blocking::Client;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const RESOLVE_TIMEOUT: Duration = Duration::from_secs(12);
const FAILURE_WINDOW: Duration = Duration::from_secs(90);
const XINGHAI_HOSTS: [&str; 2] = [
    "https://yy.kxwa.top/lx/api/",
    "https://yy.zddyr.top/lx/api/",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Issue {
    Timeout,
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
        if e.is_timeout() {
            Self::Timeout
        } else if e.is_connect() {
            return Self::connection_cause(&e);
        } else {
            Self::Invalid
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
    let r = request
        .timeout(RESOLVE_TIMEOUT)
        .send()
        .map_err(Issue::network)?;
    match r.status().as_u16() {
        200..=299 => Ok(r),
        401 => Err(Issue::Http(401)),
        403 => {
            sources::note("默认在线解析", "HTTP 403 · 无访问权限");
            Err(Issue::Restricted)
        }
        404 => Err(Issue::Missing),
        n => Err(Issue::Http(n)),
    }
}
fn read_json(request: reqwest::blocking::RequestBuilder) -> Result<Value, Issue> {
    use std::io::Read;
    let mut bytes = Vec::new();
    response(request)?
        .take(256 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Issue::Connect)?;
    if bytes.len() > 256 * 1024 {
        return Err(Issue::Invalid);
    }
    serde_json::from_slice(&bytes).map_err(|_| Issue::Invalid)
}

// Never report credentials, query strings or temporary playback links in errors.
#[derive(Default)]
struct Gateway {
    last_failure: Option<Instant>,
    token: Option<(String, Instant)>,
    cooldown: Option<(Issue, Instant)>,
}
impl Gateway {
    fn blocked(&self, now: Instant) -> Option<Issue> {
        self.cooldown
            .filter(|(_, until)| *until > now)
            .map(|(e, _)| e)
    }
    fn record(&mut self, issue: Option<Issue>, now: Instant) {
        // A late success from a parallel request must not cancel a rate limit.
        if self.blocked(now) == Some(Issue::Http(429)) && issue != Some(Issue::Http(429)) {
            return;
        }
        self.cooldown = None;
        match issue {
            Some(e @ Issue::Http(429)) => {
                self.last_failure = None;
                self.cooldown = Some((e, now + Duration::from_secs(60)));
            }
            Some(e) if e.transient() => {
                if self
                    .last_failure
                    .is_some_and(|t| now.saturating_duration_since(t) < FAILURE_WINDOW)
                {
                    self.last_failure = None;
                    self.cooldown = Some((e, now + Duration::from_secs(20)));
                } else {
                    self.last_failure = Some(now);
                }
            }
            _ => self.last_failure = None,
        }
    }
    fn reachable(&mut self, now: Instant) {
        if self.blocked(now) != Some(Issue::Http(429)) {
            self.cooldown = None;
            self.last_failure = None;
        }
    }
}
// A track can be matched against several catalogs. One transport outage must
// not count as several failures just because these catalogs share a gateway.
struct GatewayPass<'a> {
    speculative: bool,
    failed: [Option<Issue>; XINGHAI_HOSTS.len()],
    active: &'a dyn Fn() -> bool,
}
impl<'a> GatewayPass<'a> {
    fn new(active: &'a dyn Fn() -> bool) -> Self {
        Self {
            speculative: false,
            failed: [None; XINGHAI_HOSTS.len()],
            active,
        }
    }
}
static GATEWAYS: std::sync::LazyLock<[Mutex<Gateway>; 2]> =
    std::sync::LazyLock::new(|| std::array::from_fn(|_| Mutex::new(Gateway::default())));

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
fn resolve_on(
    client: &Client,
    base: &str,
    params: &[(&str, String)],
    state: &Mutex<Gateway>,
) -> Resolution {
    let cached = state
        .lock()
        .is_ok_and(|g| g.token.as_ref().is_some_and(|(_, t)| *t > Instant::now()));
    let mut token = fetch_token(client, base, state)?;
    let request = |token: &str| {
        read_json(
            client
                .get(base)
                .query(params)
                .header("X-Token", token)
                .header("X-Client", "LX-Music-Mobile")
                .header("Accept", "application/json"),
        )
    };
    let initial = request(&token);
    let expired = match &initial {
        Err(Issue::Http(401)) => true,
        Ok(json) => json["code"] == 401 || json["code"] == "401",
        _ => false,
    };
    let json = if cached && expired {
        if let Ok(mut g) = state.lock() {
            g.token = None
        }
        token = fetch_token(client, base, state)?;
        request(&token)?
    } else {
        initial?
    };
    check_code(&json)?;
    if json.get("code").is_none() {
        return Err(Issue::Invalid);
    }
    if json["code"] != 200 && json["code"] != "200" {
        return Err(Issue::Missing);
    }
    let url = json
        .get("url")
        .or_else(|| json.pointer("/data/url"))
        .and_then(Value::as_str)
        .ok_or(Issue::Missing)?;
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(Issue::Invalid);
    }
    let q = json["quality"].as_str().unwrap_or("");
    Ok(ResolvedAudio {
        url: url.to_string(),
        via: if q.is_empty() {
            "高速通道".into()
        } else {
            format!("通道 A · {q}")
        },
        format: json["format"].as_str().unwrap_or("mp3").into(),
    })
}
fn try_hosts(
    states: &[Mutex<Gateway>],
    pass: &mut GatewayPass,
    mut run: impl FnMut(usize, &Mutex<Gateway>) -> Resolution,
) -> Resolution {
    let mut reason = Issue::Missing;
    for (i, state) in states.iter().enumerate() {
        if !(pass.active)() {
            return Err(Issue::Missing);
        }
        let blocked = state
            .lock()
            .ok()
            .and_then(|g| g.blocked(Instant::now()))
            .or(pass.failed[i]);
        let result = if let Some(e) = blocked {
            Err(e)
        } else {
            let result = run(i, state);
            // Do not penalize foreground playback for speculative network failures.
            // A rate limit remains binding even if playback has since changed.
            if pass.speculative && !matches!(result, Err(Issue::Http(429))) {
                return result;
            }
            if !(pass.active)() && !matches!(result, Err(Issue::Http(429))) {
                return Err(Issue::Missing);
            }
            if let Err(e) = &result {
                if e.transient() {
                    pass.failed[i] = Some(*e);
                }
                sources::note(
                    if i == 0 {
                        "默认节点 1"
                    } else {
                        "默认节点 2"
                    },
                    &e.message(),
                );
            }
            if let Ok(mut g) = state.lock() {
                g.record(result.as_ref().err().copied(), Instant::now());
            }
            result
        };
        match result {
            Ok(v) => return Ok(v),
            Err(Issue::Http(401)) => return Err(Issue::Restricted),
            Err(e @ (Issue::Restricted | Issue::Http(429) | Issue::Storage)) => return Err(e),
            Err(e) if e != Issue::Missing => reason = e,
            _ => {}
        }
    }
    Err(reason)
}
fn request_xinghai(
    client: &Client,
    pass: &mut GatewayPass,
    params: &[(&str, String)],
) -> Resolution {
    try_hosts(&*GATEWAYS, pass, |i, state| {
        resolve_on(client, XINGHAI_HOSTS[i], params, state)
    })
}

#[cfg(test)]
mod gateway_tests {
    use super::*;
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
    fn slow_metadata_response_survives_old_five_second_limit() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0; 512];
            stream.read(&mut buf).unwrap();
            std::thread::sleep(Duration::from_millis(6100));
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
        assert_eq!(RESOLVE_TIMEOUT, Duration::from_secs(12));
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
    let resp = response(client.get(&url))?;
    let text = resp.text().map_err(Issue::network)?.trim().to_string();
    if text.starts_with("http://") || text.starts_with("https://") {
        return Ok(ResolvedAudio {
            url: text,
            via: "通道 B".to_string(),
            format: "mp3".to_string(),
        });
    }
    Err(Issue::Missing)
}

#[path = "playback.rs"]
mod playback;
pub use playback::download_source;
pub(crate) use playback::{fetch_with_library, libraries, prewarm, sources};

pub fn fetch_cover_bytes(song: &Song) -> Option<(Vec<u8>, PathBuf)> {
    if song.platform == Platform::Local {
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
    use std::io::Read;
    let mut bytes = Vec::new();
    resp.take(4000001).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 4000000 {
        return None;
    }
    if bytes.len() < 256 {
        return None;
    }
    let _ = fs::write(&path, &bytes);
    Some((bytes, path))
}

pub fn fetch_lyrics(song: &Song) -> Vec<LyricLine> {
    let client = http_client(8);
    match song.platform {
        Platform::Local => Vec::new(),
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
