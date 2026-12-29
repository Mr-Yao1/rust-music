//! Optional personal media servers. Managed by the shared playback scheduler.
//! Never send library credentials to a resolver or follow redirects with credentials.
use super::sources::{self, Problem, Work};
#[cfg(test)]
use super::{atomic, PathBuf};
use super::{score, Client, Platform, Song, MAX};
use reqwest::{blocking::RequestBuilder, redirect::Policy, Url};
use serde_json::Value;
use std::{io::Read, sync::RwLock, time::Duration};

pub const NAMES: [&str; 3] = ["Navidrome", "Jellyfin", "自定义 HTTPS 曲库"];
#[derive(Clone)]
struct Server {
    base: Url,
    key: String,
    index: usize,
}
static SOURCES: RwLock<[Option<Server>; 3]> = RwLock::new([None, None, None]);
const BAD: &str = "请使用 HTTPS 服务器地址和有效的个人访问密钥";
const NETWORK: &str = "服务器连接失败，请检查地址和证书";
const AUTH: &str = "个人曲库认证失败，请检查密钥与权限";
const FORMAT: &str = "无法识别个人曲库响应";
const NOMATCH: &str = "没有匹配的曲目版本";
type Res<T> = Result<T, &'static str>;
fn client() -> Res<Client> {
    Client::builder()
        .user_agent("RustMusic/1")
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(4))
        .timeout(Duration::from_secs(6))
        .build()
        .map_err(|_| NETWORK)
}
impl Server {
    fn new(index: usize, base: &str, key: &str) -> Res<Self> {
        let base = Url::parse(base.trim()).map_err(|_| BAD)?;
        let key = key.trim();
        if index >= NAMES.len()
            || base.scheme() != "https"
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || (index != 2 && key.is_empty())
            || key.len() > 2048
            || !key
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\'))
        {
            return Err(BAD);
        }
        Ok(Self {
            base,
            key: key.into(),
            index,
        })
    }
    fn request(&self, c: &Client, path: &str) -> RequestBuilder {
        let url = format!("{}/{}", self.base.as_str().trim_end_matches('/'), path);
        let req = c.get(url);
        if self.index == 0 {
            req.query(&[
                ("apiKey", self.key.as_str()),
                ("v", "1.16.1"),
                ("c", "RustMusic"),
                ("f", "json"),
            ])
        } else {
            req.header("Authorization",format!("MediaBrowser Client=\"RustMusic\", Device=\"RustMusic\", DeviceId=\"RustMusic\", Version=\"{}\", Token=\"{}\"",env!("CARGO_PKG_VERSION"),self.key))
        }
    }
    fn json(&self, request: RequestBuilder) -> Res<Value> {
        let mut bytes = Vec::new();
        send(request)?
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| NETWORK)?;
        if bytes.len() > 1024 * 1024 {
            return Err(FORMAT);
        }
        let mut v: Value = serde_json::from_slice(&bytes).map_err(|_| FORMAT)?;
        if self.index == 0 {
            let data = v.get_mut("subsonic-response").ok_or(FORMAT)?.take();
            if data["status"] != "ok" {
                return Err(AUTH);
            }
            Ok(data)
        } else {
            Ok(v)
        }
    }
    // The catalog can be an ordinary hosted JSON file. Never send a search query or forward a bearer token across origins.
    fn catalog_request(&self, c: &Client, url: Url) -> Res<RequestBuilder> {
        if url.origin() != self.base.origin()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(BAD);
        }
        let req = c.get(url);
        Ok(if self.key.is_empty() {
            req
        } else {
            req.bearer_auth(&self.key)
        })
    }
    fn catalog(&self, c: &Client) -> Res<Value> {
        let data = self.json(self.catalog_request(c, self.base.clone())?)?;
        let tracks = data
            .get("tracks")
            .and_then(Value::as_array)
            .ok_or("自定义接口须返回 tracks 数组")?;
        if tracks.len() > 5000 {
            return Err("曲库超过 5000 项");
        }
        if !tracks.is_empty() && !tracks.iter().any(|v| self.entry(v).is_some()) {
            return Err("没有有效录音，请检查授权标记、时长及同源音频地址");
        }
        Ok(data)
    }
    fn entry(&self, v: &Value) -> Option<(Song, Url)> {
        if !matches!(v["license"].as_str()?, "cc0" | "pdm")
            && !(v["license"] == "personal" && !self.key.is_empty())
        {
            return None;
        }
        let url = self.base.join(v["url"].as_str()?).ok()?;
        if url.origin() != self.base.origin()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        let title = v["title"].as_str()?.trim();
        let artist = v["artist"].as_str()?.trim();
        let duration = v["duration"].as_u64()?;
        if title.is_empty() || artist.is_empty() || duration == 0 {
            return None;
        }
        Some((
            Song {
                title: title.into(),
                artist: artist.into(),
                album: v["album"].as_str().unwrap_or_default().into(),
                duration_secs: duration,
                platform: Platform::Local,
                id: String::new(),
                kugou: None,
                cover_url: None,
            },
            url,
        ))
    }
    fn pick(&self, data: &Value, s: &Song) -> Res<String> {
        if s.duration_secs == 0 {
            return Err(NOMATCH);
        }
        data["tracks"]
            .as_array()
            .ok_or(FORMAT)?
            .iter()
            .filter_map(|v| {
                let (candidate, url) = self.entry(v)?;
                let rank = score(s, &candidate)?;
                // A catalog may disambiguate similar releases by provider ID.
                // The ID stays local and cannot override license or version checks.
                let mut exact = false;
                if let Some(ids) = v.get("platform_ids") {
                    let ids = ids.as_object()?;
                    let (code, id) = s.catalog_id()?;
                    let other = ids.get(code)?.as_str()?;
                    if other != id && !(code == "kg" && other.eq_ignore_ascii_case(id)) {
                        return None;
                    }
                    exact = true;
                }
                Some(((exact, rank), url.to_string()))
            })
            .max_by_key(|v| v.0)
            .map(|v| v.1)
            .ok_or(NOMATCH)
    }
    fn user(&self, c: &Client) -> Res<String> {
        let v = self.json(self.request(c, "Users/Me"))?;
        v["Id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(String::from)
            .ok_or(AUTH)
    }
    fn ping(&self, c: &Client) -> Res<()> {
        if self.index == 2 {
            return self.catalog(c).map(|_| ());
        }
        if self.index == 0 {
            self.json(self.request(c, "rest/ping.view"))?;
        } else {
            self.user(c)?;
        }
        Ok(())
    }
    fn search(&self, c: &Client, s: &Song) -> Res<String> {
        if self.index == 2 {
            return self.pick(&self.catalog(c)?, s);
        }
        let list = if self.index == 0 {
            let req = self.request(c, "rest/search3.view").query(&[
                ("query", s.title.as_str()),
                ("songCount", "30"),
                ("artistCount", "0"),
                ("albumCount", "0"),
            ]);
            self.json(req)?
                .pointer_mut("/searchResult3/song")
                .ok_or(NOMATCH)?
                .take()
        } else {
            let uid = self.user(c)?;
            let req = self.request(c, "Items").query(&[
                ("userId", uid.as_str()),
                ("recursive", "true"),
                ("includeItemTypes", "Audio"),
                ("searchTerm", &s.title),
                ("limit", "30"),
            ]);
            self.json(req)?.get_mut("Items").ok_or(NOMATCH)?.take()
        };
        select(s, &list, self.index)
    }
    fn fetch(&self, c: &Client, s: &Song, work: Option<&Work>) -> Res<(Vec<u8>, &'static str)> {
        let id = self.search(c, s)?;
        if work.is_some_and(|w| !w.active()) {
            return Err(NETWORK);
        }
        let request = if self.index == 2 {
            self.catalog_request(c, Url::parse(&id).map_err(|_| BAD)?)?
        } else if self.index == 0 {
            self.request(c, "rest/stream.view")
                .query(&[("id", id.as_str()), ("format", "raw")])
        } else {
            self.request(c, &format!("Audio/{id}/stream"))
                .query(&[("static", "true")])
        };
        let response = send(request.timeout(Duration::from_secs(40)))?;
        let size = response.content_length();
        if size.is_some_and(|v| v > MAX) {
            return Err("文件过大");
        }
        let (data, mut permit) =
            super::stream::incoming(response, size, vec![], s.duration_secs, work)
                .map_err(|_| NETWORK)?;
        let result = super::stream::validate(data, s.duration_secs, work).map_err(|e| {
            sources::note(NAMES[self.index], &e);
            "版本时长不符或文件损坏"
        })?;
        if let Some(g) = permit.as_mut() {
            **g = true;
        }
        Ok(result)
    }
}
fn send(req: RequestBuilder) -> Res<reqwest::blocking::Response> {
    let r = req.send().map_err(|_| NETWORK)?;
    match r.status().as_u16() {
        200 => Ok(r),
        401 | 403 => Err(AUTH),
        _ => Err(NETWORK),
    }
}
fn select(target: &Song, list: &Value, index: usize) -> Res<String> {
    list.as_array()
        .ok_or(NOMATCH)?
        .iter()
        .filter_map(|v| {
            let (id, title, artist, album, seconds) = if index == 0 {
                (
                    v["id"].as_str()?,
                    v["title"].as_str()?,
                    v["artist"].as_str()?.to_string(),
                    &v["album"],
                    v["duration"].as_u64()?,
                )
            } else {
                (
                    v["Id"].as_str()?,
                    v["Name"].as_str()?,
                    v["Artists"]
                        .as_array()?
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(","),
                    &v["Album"],
                    v["RunTimeTicks"].as_u64()? / 10_000_000,
                )
            };
            if id.is_empty()
                || seconds == 0
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return None;
            }
            let song = Song {
                platform: Platform::Local,
                id: id.into(),
                title: title.into(),
                artist,
                album: album.as_str().unwrap_or("").into(),
                duration_secs: seconds,
                kugou: None,
                cover_url: None,
            };
            Some((score(target, &song)?, song.id))
        })
        .max_by_key(|v| v.0)
        .map(|v| v.1)
        .ok_or(NOMATCH)
}
#[allow(dead_code)]
pub fn test(index: usize, url: &str, key: &str) -> Res<()> {
    if index >= NAMES.len() {
        return Err(BAD);
    }
    if url.is_empty() && key.is_empty() {
        return Ok(());
    }
    Server::new(index, url, key)?.ping(&client()?)
}
pub fn connect(index: usize, base: &str, key: &str, test: bool) -> Res<()> {
    let value = if base.trim().is_empty() && key.trim().is_empty() {
        None
    } else {
        let server = Server::new(index, base, key)?;
        if test {
            server.ping(&client()?)?;
        }
        Some(server)
    };
    *SOURCES
        .write()
        .map_err(|_| NETWORK)?
        .get_mut(index)
        .ok_or(BAD)? = value;
    sources::reconnect(index);
    Ok(())
}
pub fn address(index: usize) -> String {
    SOURCES
        .read()
        .ok()
        .and_then(|s| s.get(index)?.as_ref().map(|v| v.base.to_string()))
        .unwrap_or_default()
}
fn configured(index: usize) -> Res<Server> {
    SOURCES
        .read()
        .map_err(|_| NETWORK)?
        .get(index)
        .and_then(Clone::clone)
        .ok_or(BAD)
}
pub(super) fn probe(index: usize) -> Res<()> {
    configured(index)?.ping(&client()?)
}
pub(super) fn audio(
    index: usize,
    song: &Song,
    work: &Work,
) -> Result<(Vec<u8>, &'static str), Problem> {
    let server = configured(index).map_err(Problem::failed)?;
    server
        .fetch(&client().map_err(Problem::failed)?, song, Some(work))
        .map_err(|e| match e {
            NOMATCH => Problem::missing(),
            AUTH => Problem(sources::Outcome::Neutral, e.into()),
            _ => Problem::failed(e),
        })
}
#[cfg(test)]
fn try_servers(
    c: &Client,
    servers: &[Option<Server>],
    song: &Song,
    reason: String,
    dir: &std::path::Path,
) -> Result<(PathBuf, String), String> {
    let mut errors = vec![reason];
    for server in servers.iter().flatten() {
        match server.fetch(c, song, None) {
            Ok((bytes, ext)) => {
                let p = dir.join(format!(
                    "{}~library{}.{ext}",
                    song.cache_stem(),
                    server.index
                ));
                atomic(&p, &bytes).map_err(|_| "无法写入播放缓存")?;
                return Ok((p, format!("备用 · {} · {ext}", NAMES[server.index])));
            }
            Err(e) => errors.push(format!("{} · {e}", NAMES[server.index])),
        }
    }
    Err(errors.join(" / "))
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn mock(
        index: usize,
        responses: Vec<(&'static str, u16, Vec<u8>)>,
    ) -> (Server, std::thread::JoinHandle<()>) {
        use std::io::Write;
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = Url::parse(&format!("http://{}/", socket.local_addr().unwrap())).unwrap();
        let t = std::thread::spawn(move || {
            for (expected, code, bytes) in responses {
                let (mut conn, _) = socket.accept().unwrap();
                let mut buf = [0; 4096];
                let n = conn.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(req.starts_with(&format!("GET /{expected}")));
                if index == 0 {
                    assert!(req.contains("apiKey=test0"))
                } else if index == 2 {
                    assert!(req
                        .to_ascii_lowercase()
                        .contains("authorization: bearer test2"));
                    assert!(!req.lines().next().unwrap().contains("test2"))
                } else {
                    assert!(req.contains("Token=\"test1\""));
                    assert!(!req.lines().next().unwrap().contains("test1"))
                }
                if code == 0 {
                    std::thread::sleep(Duration::from_millis(550));
                    continue;
                }
                write!(
                    conn,
                    "HTTP/1.1 {code} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                )
                .unwrap();
                conn.write_all(&bytes).unwrap();
            }
        });
        (
            Server {
                index,
                base,
                key: format!("test{index}"),
            },
            t,
        )
    }
    #[test]
    fn failover_and_exhaustion() {
        let c = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(Duration::from_millis(350))
            .build()
            .unwrap();
        let mut s = target();
        s.duration_secs = 6;
        let tmp = std::env::temp_dir().join(format!("library-test-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        for success in [true, false] {
            let (n, t1) = mock(
                0,
                vec![("rest/search3.view", if success { 0 } else { 504 }, vec![])],
            );
            let mut responses=vec![("Users/Me",200,json!({"Id":"user"}).to_string().into_bytes()),
              ("Items",200,json!({"Items":[{"Id":"ABC","Name":"测试","Artists":["甲"],"Album":if success{"原版"}else{"现场"},"RunTimeTicks":60000000}]}).to_string().into_bytes())];
            if success {
                responses.push(("Audio/ABC/stream", 200, super::super::tests::wav(6)))
            }
            let (j, t2) = mock(1, responses);
            let r = try_servers(&c, &[Some(n), Some(j)], &s, "原来源失败".into(), &tmp);
            if success {
                let (p, label) = r.unwrap();
                assert!(label.contains("Jellyfin"));
                assert_eq!(std::fs::read(&p).unwrap(), super::super::tests::wav(6));
                std::fs::remove_file(p).unwrap()
            } else {
                let msg = r.unwrap_err();
                assert!(
                    msg.contains("Navidrome") && msg.contains(NOMATCH) && !msg.contains("test1")
                )
            }
            t1.join().unwrap();
            t2.join().unwrap();
        }
        let (n,t)=mock(0,vec![("rest/search3.view",200,json!({"subsonic-response":{"status":"ok","searchResult3":{"song":[{"id":"xyz","title":"测试","artist":"甲","duration":6}]}}}).to_string().into_bytes()),("rest/stream.view",200,super::super::tests::wav(6))]);
        let (p, label) = try_servers(&c, &[Some(n), None], &s, "offline".into(), &tmp).unwrap();
        assert!(label.contains("Navidrome"));
        t.join().unwrap();
        std::fs::remove_file(p).unwrap();
        std::fs::remove_dir(tmp).unwrap();
    }
    fn target() -> Song {
        Song {
            platform: Platform::QQ,
            id: "x".into(),
            title: "测试".into(),
            artist: "甲".into(),
            album: "原版".into(),
            duration_secs: 180,
            kugou: None,
            cover_url: None,
        }
    }
    #[test]
    fn reject_incompatible_json_without_panicking() {
        let client = Client::builder().no_proxy().build().unwrap();
        let (n, t) = mock(0, vec![("rest/search3.view", 200, b"[]".to_vec())]);
        assert_eq!(n.search(&client, &target()).unwrap_err(), FORMAT);
        t.join().unwrap();
    }
    #[test]
    fn server_matching() {
        let n = json!([{"id":"bad","title":"测试","artist":"乙","duration":180},{"id":"x","title":"测试","artist":"甲","duration":181}]);
        assert_eq!(select(&target(), &n, 0).unwrap(), "x");
        let mut j = json!([{"Id":"abc","Name":"测试","Artists":["甲"],"RunTimeTicks":1800000000u64,"Album":"原版"}]);
        assert_eq!(select(&target(), &j, 1).unwrap(), "abc");
        j[0]["Album"] = json!("现场");
        assert!(select(&target(), &j, 1).is_err());
        j[0]["Album"] = json!("原版");
        j[0]["Id"] = json!("../invalid");
        assert!(select(&target(), &j, 1).is_err());
    }
    #[test]
    fn custom_catalog_refuses_mismatches_and_credentials_on_other_origins() {
        let c = client().unwrap();
        let private = Server::new(
            2,
            "https://example.invalid/library/list.json",
            "example-key",
        )
        .unwrap();
        let public = Server::new(2, "https://example.invalid/library/list.json", "").unwrap();
        let mut data = json!({"tracks":[{"title":"测试","artist":"甲","duration":180,"license":"personal","url":"track.wav"}]});
        assert_eq!(
            private.pick(&data, &target()).unwrap(),
            "https://example.invalid/library/track.wav"
        );
        assert_eq!(public.pick(&data, &target()).unwrap_err(), NOMATCH);
        data["tracks"][0]["license"] = json!("cc0");
        assert!(public.pick(&data, &target()).is_ok());
        let req = public
            .catalog_request(&c, public.base.clone())
            .unwrap()
            .build()
            .unwrap();
        assert!(!req.headers().contains_key("authorization"));
        let req = private
            .catalog_request(&c, private.base.clone())
            .unwrap()
            .build()
            .unwrap();
        assert!(req.headers().contains_key("authorization"));
        assert!(req.url().query().is_none());
        data["tracks"][0]["duration"] = json!(11);
        assert_eq!(private.pick(&data, &target()).unwrap_err(), NOMATCH);
        data["tracks"][0]["duration"] = json!(180);
        for bad in [
            "//other.invalid/a",
            "https://example.invalid:999/a",
            "http://example.invalid/file",
            "file:///C:/file",
            "https://abc@example.invalid/file",
        ] {
            data["tracks"][0]["url"] = json!(bad);
            assert!(private.pick(&data, &target()).is_err());
            assert!(private
                .catalog_request(&c, private.base.join(bad).unwrap())
                .is_err());
        }
    }

    #[test]
    fn catalog_ids_disambiguate_but_never_override_rights_or_identity() {
        let srv = Server::new(2, "https://example.invalid/library/list.json", "").unwrap();
        let mut s = target();
        for (platform, code, id) in [
            (Platform::Kuwo, "kw", "123"),
            (Platform::Netease, "wy", "567"),
            (Platform::QQ, "tx", "0A0b"),
            (Platform::Kugou, "kg", "AF000000000000000000000000000000"),
            (Platform::Migu, "mg", "0000XYZ"),
        ] {
            s.platform = platform;
            s.id = id.into();
            let mut row = json!({"title":"测试","artist":"甲","duration":180,"license":"cc0","url":"exact.wav"});
            row["platform_ids"] = json!({(code): id});
            let mut no_id = row.clone();
            no_id.as_object_mut().unwrap().remove("platform_ids");
            no_id["url"] = json!("other.wav");
            let pick = |r: &Value| srv.pick(&json!({"tracks":[r]}), &s);
            assert!(srv
                .pick(&json!({"tracks":[row,no_id]}), &s)
                .unwrap()
                .ends_with("/exact.wav"));
            for mismatch in [json!("different"), json!(null), json!(42)] {
                row["platform_ids"][code] = mismatch;
                assert!(pick(&row).is_err());
            }
            row["platform_ids"][code] = json!(id);
            row["artist"] = json!("乙");
            assert!(pick(&row).is_err());
            row["artist"] = json!("甲");
            row["license"] = json!("personal");
            assert!(pick(&row).is_err());
        }
    }
    #[test]
    fn custom_roundtrip_with_silent_local_fixture() {
        let (mut srv,t)=mock(2,vec![
          ("catalog.json",200,json!({"tracks":[{"title":"测试","artist":"甲","duration":6,"url":"sound.wav","license":"personal"}]}).to_string().into_bytes()),
          ("sound.wav",200,super::super::tests::wav(6))]);
        srv.base = srv.base.join("catalog.json").unwrap();
        let mut song = target();
        song.duration_secs = 6;
        let c = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let (bytes, ext) = srv.fetch(&c, &song, None).unwrap();
        assert_eq!(bytes, super::super::tests::wav(6));
        assert_eq!(ext, "wav");
        t.join().unwrap();
    }

    #[test]
    fn five_provider_ids_resolve_authorized_audio_on_loopback() {
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let ids = json!({"kw":"1200","tx":"00ABC","wy":"1201","kg":"0123456789abcdef0123456789abcdef","mg":"0001202"});
        for (platform, code) in [
            (Platform::Kuwo, "kw"),
            (Platform::QQ, "tx"),
            (Platform::Netease, "wy"),
            (Platform::Kugou, "kg"),
            (Platform::Migu, "mg"),
        ] {
            let mut s = target();
            s.duration_secs = 6;
            s.platform = platform;
            s.id = ids[code].as_str().unwrap().to_ascii_uppercase();
            let catalog = json!({"tracks":[{"title":"测试","artist":"甲","duration":6,"url":"test.wav","license":"personal","platform_ids":ids}]});
            let wave = super::super::tests::wav(6);
            let (mut server, worker) = mock(
                2,
                vec![
                    ("test.json", 200, catalog.to_string().into_bytes()),
                    ("test.wav", 200, wave.clone()),
                ],
            );
            server.base = server.base.join("test.json").unwrap();
            let (data, format) = server.fetch(&client, &s, None).unwrap();
            assert_eq!(format, "wav");
            assert_eq!(data, wave);
            worker.join().unwrap();
        }
    }
    #[test]
    fn keys_are_scoped() {
        for url in [
            "http://test.invalid",
            "https://u:p@test.invalid",
            "https://test.invalid/?token=x",
        ] {
            assert!(Server::new(0, url, "k").is_err())
        }
        let c = client().unwrap();
        for i in 0..2 {
            let s = Server::new(i, "https://test.invalid/music/", "sample").unwrap();
            let r = s.request(&c, "demo").build().unwrap();
            assert_eq!(r.url().path(), "/music/demo");
            assert_eq!(r.headers().contains_key("authorization"), i == 1);
            assert_eq!(r.url().as_str().contains("apiKey=sample"), i == 0);
        }
    }
}
