//! Public-domain and artist-authorized audio fallback. No account, scripts, application secrets or resolver headers.
use super::public_mesh::{self, Origin};
use super::sources::{Problem, Work};
use super::{score, storage, Client, Duration, Instant, PathBuf, Song, MAX};
use reqwest::{blocking::RequestBuilder, redirect::Policy, Url};
use serde_json::Value;
use std::{
    collections::VecDeque,
    io::Read,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

#[path = "artist_audio.rs"]
mod artist_audio;
#[path = "ccmixter.rs"]
mod ccmixter;
#[path = "jukebox.rs"]
mod jukebox;

#[path = "keynata.rs"]
mod keynata;

pub(super) fn search_open(query: &str, limit: usize, mix: bool, loc: bool, key: bool) -> Vec<Song> {
    if limit == 0 || query.trim().is_empty() {
        return vec![];
    }
    let mut items = if loc {
        jukebox::search(query, limit)
    } else {
        vec![]
    };
    if !mix && !key {
        return items;
    }
    let until = Instant::now() + Duration::from_secs(if items.is_empty() { 4 } else { 2 });
    std::thread::scope(|scope| {
        let remote = mix.then(|| {
            scope.spawn(|| client().and_then(|c| ccmixter::search(&c, query, until, limit).ok()))
        });
        if key {
            match client().and_then(|c| keynata::search(&c, query, until, limit).ok()) {
                Some(other) => items.extend(other),
                None => super::sources::note("Keynata Commons", "开放曲库目录请求失败"),
            }
        }
        if let Some(job) = remote {
            match job.join().ok().flatten() {
                Some(other) => items.extend(other),
                None => super::sources::note("ccMixter", "开放曲库目录请求失败"),
            }
        }
    });
    items
}

fn isolated(url: &Url) -> bool {
    artist_audio::media(url)
        || matches!(
            url.host_str(),
            Some("data.labs.loc.gov" | "ccmixter.org" | "carf-coder.github.io")
        )
}

// This is the only place where an HTTPS catalogue result can become a public
// mesh request. Neither the song nor the URL is sent to a peer.
#[derive(Clone)]
struct Recording {
    url: Url,
    origin: Option<Origin>,
}

fn checksum(file: &Value) -> Option<Vec<u8>> {
    // Do not downgrade a present but malformed SHA-256 value to SHA-1.
    let (hex, len) = match file.get("sha256") {
        Some(v) => (v.as_str()?, 64),
        None => (file["sha1"].as_str()?, 40),
    };
    if hex.len() != len || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    (0..len)
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect()
}

fn origin(file: &Value) -> Option<Origin> {
    let size = file["size"].as_u64().or_else(|| {
        let raw = file["size"].as_str()?;
        if !raw.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        raw.parse().ok()
    })?;
    Origin::new(size, checksum(file)?)
}

// Keep only positive, recently validated catalogue lookups. Hashing an exact
// tuple avoids retaining listeners' search fields or confusing different cuts.
const LOOKUP_TTL: Duration = Duration::from_secs(180);
const MAX_LOOKUPS: usize = 32;
// A definite miss is useful when the same track is retried. Never cache
// transport errors, permission problems, cancellations or expired media.
#[derive(Default)]
struct Misses(VecDeque<(Vec<u8>, Instant)>);
static MISSES: Mutex<Misses> = Mutex::new(Misses(VecDeque::new()));
impl Misses {
    fn contains(&mut self, key: &[u8], now: Instant) -> bool {
        self.0
            .retain(|(_, at)| now.saturating_duration_since(*at) < Duration::from_secs(60));
        self.0.iter().any(|(k, _)| k == key)
    }
    fn add(&mut self, key: Vec<u8>, now: Instant) {
        if self.contains(&key, now) {
            return;
        }
        if self.0.len() >= 128 {
            self.0.pop_front();
        }
        self.0.push_back((key, now));
    }
}
struct Lookup {
    at: Instant,
    key: Vec<u8>,
    recording: Recording,
}
#[derive(Default)]
struct Cache(VecDeque<Lookup>);
static RECENT: Mutex<Cache> = Mutex::new(Cache(VecDeque::new()));
fn key(i: usize, song: &Song, flac_only: bool) -> Vec<u8> {
    super::fingerprint(
        &serde_json::to_vec(&(
            i,
            flac_only,
            song.unique_key(),
            &song.title,
            &song.artist,
            &song.album,
            song.duration_secs,
        ))
        .expect("finite metadata tuple"),
    )
}
impl Cache {
    fn find(&mut self, key: &[u8], now: Instant) -> Option<Recording> {
        self.0
            .retain(|hit| now.saturating_duration_since(hit.at) < LOOKUP_TTL);
        self.0
            .iter()
            .find(|hit| hit.key == key)
            .map(|hit| hit.recording.clone())
    }
    fn update(&mut self, key: Vec<u8>, recording: Option<Recording>, at: Instant) {
        self.0.retain(|hit| hit.key != key);
        if let Some(recording) = recording {
            let u = &recording.url;
            if u.as_str().len() > 4096 || u.query().is_some() || u.fragment().is_some() {
                return;
            }
            if self.0.len() == MAX_LOOKUPS {
                self.0.pop_front();
            }
            self.0.push_back(Lookup { key, at, recording });
        }
    }
}

fn config() -> PathBuf {
    storage::cache_dir().with_file_name("public-audio.json")
}
pub fn settings() -> [bool; 3] {
    match std::fs::read(config()) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or([false; 3]),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => [true; 3],
        Err(_) => [false; 3],
    }
}
fn trusted(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && (matches!(
            host,
            "archive.org"
                | "commons.wikimedia.org"
                | "upload.wikimedia.org"
                | "api.openverse.org"
                | "cdn.freesound.org"
                | "freesound.org"
        ) || artist_audio::media(url)
            || host.ends_with(".archive.org")
            || (host == "carf-coder.github.io"
                && url.path().starts_with("/keynata-commons/release/tracks/"))
            || (host == "ccmixter.org" && url.path().starts_with("/content/"))
            || (host == "data.labs.loc.gov" && url.path().starts_with("/jukebox/audio/")))
}
fn client() -> Option<Client> {
    static HTTP: std::sync::LazyLock<Option<Client>> = std::sync::LazyLock::new(|| {
        Client::builder()
            .user_agent(concat!(
                "RustMusic/",
                env!("CARGO_PKG_VERSION"),
                " (https://github.com/Mr-Yao1/rust-music)"
            ))
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(5))
            .referer(false)
            .redirect(Policy::custom(|a| {
                if a.previous().len() < 4
                    && trusted(a.url())
                    && ((!isolated(a.url()) && !a.previous().iter().any(isolated))
                        || a.previous()
                            .first()
                            .is_some_and(|first| artist_audio::redirect(first, a.url())))
                {
                    a.follow()
                } else {
                    a.stop()
                }
            }))
            .build()
            .ok()
    });
    HTTP.clone()
}
fn json(r: RequestBuilder, until: Instant) -> Option<Value> {
    let remaining = until.checked_duration_since(Instant::now())?;
    // A redirect to an uploaded JSON file must never authorize a transfer.
    let (client, request) = r
        .timeout(remaining.min(Duration::from_secs(5)))
        .build_split();
    let request = request.ok()?;
    let endpoint = request.url().clone();
    let res = client.execute(request).ok()?;
    if !res.status().is_success() || res.url() != &endpoint {
        return None;
    }
    const LIMIT: u64 = 2 * 1024 * 1024;
    let mut data = Vec::new();
    res.take(LIMIT + 1).read_to_end(&mut data).ok()?;
    if data.len() as u64 > LIMIT {
        return None;
    }
    serde_json::from_slice(&data).ok()
}
fn free_license(s: &str) -> bool {
    let Some(link) = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
    else {
        return false;
    };
    let link = link.trim_end_matches('/');
    let link = match link.rsplit_once("/deed.") {
        Some((canonical, locale))
            if !locale.is_empty()
                && locale
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')) =>
        {
            canonical
        }
        _ => link,
    };
    matches!(
        link,
        "creativecommons.org/publicdomain/zero/1.0" | "creativecommons.org/publicdomain/mark/1.0"
    )
}
fn seconds(v: &Value) -> Option<u64> {
    let n = v.as_f64().or_else(|| v.as_str()?.parse().ok())?;
    (n.is_finite() && n >= 1.0).then(|| n.round() as u64)
}
fn same(s: &Song, title: &str, artist: &str, album: &str, duration: u64) -> bool {
    if duration == 0 || s.duration_secs == 0 {
        return false;
    }
    let candidate = Song {
        title: title.into(),
        artist: artist.into(),
        album: album.into(),
        duration_secs: duration,
        kugou: None,
        cover_url: None,
        ..s.clone()
    };
    score(s, &candidate).is_some()
}
fn is_audio(path: &str) -> bool {
    matches!(
        path.rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "mp3" | "wav" | "flac" | "m4a" | "ogg" | "oga"
    )
}
// A directory hint only. The download path also checks the decoded container.
fn allowed_format(path: &str, flac_only: bool) -> bool {
    if flac_only {
        path.rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("flac"))
    } else {
        is_audio(path)
    }
}
fn archive_item(s: &Song, identifier: &str, v: &Value, flac_only: bool) -> Option<Recording> {
    let m = &v["metadata"];
    if m["mediatype"] != "audio"
        || m["identifier"] != identifier
        || !free_license(m["licenseurl"].as_str()?)
        || m.get("access-restricted-item").is_some()
        || m.get("noindex").is_some()
        || v["is_dark"] == true
    {
        return None;
    }
    let files: Vec<_> = v["files"]
        .as_array()?
        .iter()
        .filter(|f| f["source"] == "original" && f["name"].as_str().is_some_and(is_audio))
        .collect();
    for f in &files {
        if f.get("private").is_some()
            || f.get("licenseurl")
                .is_some_and(|l| !free_license(l.as_str().unwrap_or("")))
        {
            continue;
        }
        let Some(length) = seconds(&f["length"]) else {
            continue;
        };
        let title = f["title"].as_str().or_else(|| {
            if files.len() == 1 {
                m["title"].as_str()
            } else {
                None
            }
        });
        let creator = f["artist"].as_str().or_else(|| m["creator"].as_str());
        if !same(
            s,
            title.unwrap_or(""),
            creator.unwrap_or(""),
            f["album"].as_str().unwrap_or(""),
            length,
        ) {
            continue;
        }
        let name = f["name"].as_str()?;
        if name.contains(['/', '\\']) || !allowed_format(name, flac_only) {
            continue;
        }
        let mut u = Url::parse("https://archive.org/download/").ok()?;
        u.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .push(identifier)
            .push(name);
        return Some(Recording {
            url: u,
            origin: origin(f),
        });
    }
    None
}
fn archive(c: &Client, s: &Song, end: Instant, flac_only: bool) -> Result<Option<Recording>, ()> {
    let quote = |t: &str| t.replace(['\\', '"', '\r', '\n'], " ");
    let q = format!(
        "mediatype:audio AND licenseurl:(*publicdomain*) AND title:\"{}\" AND creator:\"{}\"",
        quote(&s.title),
        quote(&s.artist)
    );
    let data = json(
        c.get("https://archive.org/advancedsearch.php").query(&[
            ("q", q.as_str()),
            ("fl[]", "identifier"),
            ("rows", "3"),
            ("output", "json"),
        ]),
        end,
    )
    .ok_or(())?;
    let mut failed = false;
    for row in data
        .pointer("/response/docs")
        .and_then(Value::as_array)
        .ok_or(())?
        .iter()
        .take(3)
    {
        let Some(id) = row["identifier"].as_str() else {
            continue;
        };
        if id.is_empty()
            || id.starts_with('.')
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        {
            continue;
        }
        if let Some(v) = json(c.get(format!("https://archive.org/metadata/{id}")), end) {
            if let Some(url) = archive_item(s, id, &v, flac_only) {
                return Ok(Some(url));
            }
        } else {
            failed = true
        }
    }
    if failed {
        Err(())
    } else {
        Ok(None)
    }
}
fn plain(t: &str) -> String {
    let mut tag = false;
    t.chars()
        .filter(|c| match c {
            '<' => {
                tag = true;
                false
            }
            '>' => {
                tag = false;
                false
            }
            _ => !tag,
        })
        .collect::<String>()
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
}
fn wiki_item(s: &Song, i: &Value, flac_only: bool) -> Option<Recording> {
    let m = &i["extmetadata"];
    let license = m["LicenseShortName"]["value"].as_str()?;
    if i["mediatype"] != "AUDIO"
        || i.get("filehidden").is_some()
        || i.get("filemissing").is_some()
        || !(license == "CC0" && free_license(m["LicenseUrl"]["value"].as_str()?)
            || license == "Public domain" && m["Copyrighted"]["value"] == "False")
    {
        return None;
    }
    if !same(
        s,
        &plain(m["ObjectName"]["value"].as_str()?),
        &plain(m["Artist"]["value"].as_str()?),
        "",
        seconds(&i["duration"])?,
    ) {
        return None;
    }
    let u = Url::parse(i["url"].as_str()?).ok()?;
    (trusted(&u)
        && u.host_str() == Some("upload.wikimedia.org")
        && u.path().starts_with("/wikipedia/commons/")
        && allowed_format(u.path(), flac_only))
    .then(|| Recording {
        url: u,
        origin: origin(i),
    })
}
fn commons(c: &Client, s: &Song, end: Instant, flac_only: bool) -> Result<Option<Recording>, ()> {
    let q = format!("{} filetype:audio", s.title.replace([':', '"', '|'], " "));
    let list = json(
        c.get("https://commons.wikimedia.org/w/rest.php/v1/search/page")
            .query(&[("q", q.as_str()), ("limit", "10")]),
        end,
    )
    .ok_or(())?;
    let titles = list["pages"]
        .as_array()
        .ok_or(())?
        .iter()
        .take(10)
        .filter_map(|v| v["title"].as_str())
        .filter(|t| t.starts_with("File:") && allowed_format(t, flac_only) && !t.contains('|'))
        .collect::<Vec<_>>()
        .join("|");
    if titles.is_empty() {
        return Ok(None);
    }
    let info = json(
        c.get("https://commons.wikimedia.org/w/api.php").query(&[
            ("action", "query"),
            ("format", "json"),
            ("formatversion", "2"),
            ("titles", titles.as_str()),
            ("prop", "imageinfo"),
            ("iiprop", "url|extmetadata|mediatype|size|sha1"),
        ]),
        end,
    )
    .ok_or(())?;
    Ok(info
        .pointer("/query/pages")
        .and_then(Value::as_array)
        .ok_or(())?
        .iter()
        .find_map(|p| wiki_item(s, &p["imageinfo"][0], flac_only)))
}
fn open_item(s: &Song, r: &Value, flac_only: bool) -> Option<Recording> {
    if !matches!(r["license"].as_str()?, "cc0" | "pdm")
        || !free_license(r["license_url"].as_str()?)
        || r["category"] != "music"
        || r["mature"] == true
    {
        return None;
    }
    if !same(
        s,
        r["title"].as_str()?,
        r["creator"].as_str()?,
        "",
        r["duration"].as_u64()?.saturating_add(500) / 1000,
    ) {
        return None;
    }
    let u = Url::parse(r["url"].as_str()?).ok()?;
    (trusted(&u)
        && matches!(
            u.host_str()?,
            "upload.wikimedia.org" | "cdn.freesound.org" | "freesound.org"
        )
        && allowed_format(u.path(), flac_only)
        && !u.path().contains("/previews/"))
    // Openverse indexes a third party's URL, without an authoritative digest.
    .then_some(Recording {
        url: u,
        origin: None,
    })
}
fn openverse(c: &Client, s: &Song, end: Instant, flac_only: bool) -> Result<Option<Recording>, ()> {
    let query = format!("{} {}", s.title, s.artist);
    let info = json(
        c.get("https://api.openverse.org/v1/audio/").query(&[
            ("q", query.as_str()),
            ("category", "music"),
            ("license", "cc0,pdm"),
            ("page_size", "12"),
        ]),
        end,
    )
    .ok_or(())?;
    Ok(info["results"]
        .as_array()
        .ok_or(())?
        .iter()
        .find_map(|r| open_item(s, r, flac_only)))
}
fn audio_status(code: u16) -> Problem {
    use super::sources::Outcome;
    match code {
        401 | 403 => Problem(Outcome::Neutral, format!("文件站拒绝访问（HTTP {code}）")),
        404 | 410 => Problem(Outcome::Neutral, format!("录音文件已不可用（HTTP {code}）")),
        429 => Problem::failed("文件站请求频繁，请稍后重试（HTTP 429）"),
        _ => Problem::failed(format!("音频请求失败（HTTP {code}）")),
    }
}
fn request(c: &Client, url: &Url, until: Instant) -> Result<reqwest::blocking::Response, Problem> {
    if !trusted(url) {
        return Err(Problem::failed("录音地址未通过来源校验"));
    }
    let timeout = until
        .checked_duration_since(Instant::now())
        .ok_or_else(|| Problem::failed("音频请求超时"))?;
    let r = c
        .get(url.clone())
        .timeout(timeout.min(Duration::from_secs(15)))
        .send()
        .map_err(|e| {
            Problem::failed(if e.is_timeout() {
                "音频请求超时"
            } else {
                "无法连接录音文件站"
            })
        })?;
    if r.status().as_u16() != 200 {
        return Err(audio_status(r.status().as_u16()));
    }
    if r.content_length().is_some_and(|n| n > MAX) {
        return Err(Problem::failed("文件超过 160 MB"));
    }
    Ok(r)
}

// Only the race coordinator may publish the verified HTTPS preview.
// Stop promptly if peers finish first and bound even chunked HTTP bodies.
fn racing_body(
    mut r: impl Read,
    size: u64,
    stop: &AtomicBool,
    mut notify: impl FnMut(&[u8]),
) -> Option<Vec<u8>> {
    let mut data = Vec::with_capacity(size as usize);
    let mut buf = [0; 32768];
    while !stop.load(Ordering::Acquire) {
        let n = r.read(&mut buf).ok()?;
        if n == 0 {
            return (data.len() as u64 == size).then_some(data);
        }
        if (data.len() + n) as u64 > size {
            break;
        }
        data.extend_from_slice(&buf[..n]);
        notify(&buf[..n]);
    }
    None
}

fn fetch(
    c: &Client,
    item: &Recording,
    s: &Song,
    until: Instant,
    w: &Work,
) -> Result<(Vec<u8>, &'static str), Problem> {
    if !w.active() {
        return Err(Problem::cancelled());
    }
    let local_index = item.url.host_str() == Some("data.labs.loc.gov");
    let direct = || {
        if !w.active() {
            return Err(Problem::cancelled());
        }
        let r = request(c, &item.url, until)?;
        let size = r.content_length();
        if local_index {
            let expected = jukebox::size(s, &item.url).ok_or_else(Problem::missing)?;
            if size.is_some_and(|n| n != expected) {
                return Err(Problem::failed("录音大小与目录不符"));
            }
            // No duration in the index: buffer, enforce the manifest length,
            // then validate against the requested duration before playing.
            super::stream::body(r, Some(expected), vec![], 0, Some(w))
                .map_err(|_| Problem::failed("音频传输不完整"))
        } else {
            super::stream::body(r, size, vec![], s.duration_secs, Some(w))
                .map_err(|_| Problem::failed("音频传输不完整"))
        }
    };
    let origin = item.origin.as_ref().filter(|_| public_mesh::active());
    let bytes = match origin {
        None => direct(),
        Some(id) => {
            let size = id.size();
            let client = c.clone();
            let url = item.url.clone();
            public_mesh::fetch(
                id,
                w,
                s.duration_secs,
                || direct().ok(),
                move |stop, notify| {
                    if stop.load(Ordering::Acquire) {
                        return None;
                    }
                    let r = request(&client, &url, until).ok()?;
                    if r.content_length().is_some_and(|n| n != size) {
                        return None;
                    }
                    racing_body(r, size, &stop, notify)
                },
            )
            .ok_or_else(|| Problem::failed("音频传输或校验失败"))
        }
    }?;
    if !w.active() {
        return Err(Problem::cancelled());
    }
    // Apple decodes Vorbis to WAV. The public ID always refers to the
    // original Ogg bytes, so only retain those when a mesh seed is possible.
    let original = (cfg!(target_vendor = "apple")
        && origin.is_some_and(|id| id.size() == bytes.len() as u64)
        && bytes.starts_with(b"OggS"))
    .then(|| bytes.clone());
    let result = super::stream::validate(bytes, s.duration_secs, Some(w))
        .map_err(|e| Problem(super::sources::Outcome::Neutral, e))?;
    if !w.active() {
        return Err(Problem::cancelled());
    }
    if let Some(id) = origin {
        public_mesh::seed(id, original.as_deref().unwrap_or(&result.0));
    }
    Ok(result)
}

pub(super) fn audio(i: usize, s: &Song, w: &Work) -> Result<(Vec<u8>, &'static str), Problem> {
    if i >= 8
        || s.platform == super::Platform::Local
        || (s.duration_secs == 0 && i != 4)
        || (s.platform == super::Platform::Open
            && !matches!(
                (i, s.id.split_once('-')),
                (3, Some(("mix", _))) | (4, Some(("loc", _))) | (5, Some(("key", _)))
            ))
        || s.artist.trim().is_empty()
        || s.title.trim().is_empty()
    {
        return Err(Problem::missing());
    }
    if w.flac_only && matches!(i, 4 | 5) && s.platform == super::Platform::Open {
        return Err(Problem(
            super::sources::Outcome::Neutral,
            "该录音只提供 MP3，请调整下载音质".into(),
        ));
    }
    let c = client().ok_or_else(|| Problem::failed("网络初始化失败"))?;
    let searches = [
        archive,
        commons,
        openverse,
        ccmixter::lookup,
        jukebox::lookup,
        keynata::lookup,
    ];
    let download = w.generation == 0;
    let key = key(i, s, w.flac_only);
    let cache_miss = s.platform != super::Platform::Open && i <= 3;
    if cache_miss
        && MISSES
            .lock()
            .is_ok_and(|mut misses| misses.contains(&key, Instant::now()))
    {
        return Err(Problem::missing());
    }
    let mut cached = RECENT
        .lock()
        .ok()
        .and_then(|mut cache| cache.find(&key, Instant::now()));
    while w.active() {
        let hit = cached.is_some();
        let at = Instant::now();
        let item = match cached.take() {
            Some(item) => item,
            // Artist URLs and their permissions are short lived. Resolve each
            // operation afresh, never put them in RECENT or a peer request.
            None if i >= 6 => artist_audio::lookup(
                &c,
                i - 6,
                s,
                at + Duration::from_secs(5),
                download,
                w.flac_only,
            )
            .map_err(|_| Problem::failed("目录请求失败"))?
            .ok_or_else(Problem::missing)?,
            None => searches[i](
                &c,
                s,
                at + Duration::from_secs(if i == 3 && s.platform != super::Platform::Open {
                    3
                } else {
                    7
                }),
                w.flac_only,
            )
            .map_err(|_| Problem::failed("目录请求失败"))?
            .ok_or_else(|| {
                if cache_miss && w.active() {
                    if let Ok(mut misses) = MISSES.lock() {
                        misses.add(key.clone(), Instant::now());
                    }
                }
                if w.flac_only && s.platform == super::Platform::Open {
                    Problem(
                        super::sources::Outcome::Neutral,
                        "未找到匹配的 FLAC 原文件".into(),
                    )
                } else {
                    Problem::missing()
                }
            })?,
        };
        let mut permit = w.acquire().ok_or_else(Problem::cancelled)?;
        let attempt = fetch(&c, &item, s, Instant::now() + Duration::from_secs(16), w);
        if let Ok(result) = attempt {
            if w.flac_only && result.1 != "flac" {
                return Err(Problem(
                    super::sources::Outcome::Neutral,
                    "未提供 FLAC 原文件".into(),
                ));
            }
            *permit = true;
            if !hit && i < 6 {
                if let Ok(mut cache) = RECENT.lock() {
                    cache.update(key, Some(item), at);
                }
            }
            return Ok(result);
        }
        // The HTTPS path may already be playing when the catalogue digest
        // rejects its final bytes. Revoke that preview before another attempt.
        super::stream::reject(w.generation);
        if !w.active() {
            break;
        }
        if !hit || isolated(&item.url) {
            return attempt;
        }
        // A catalogue file may have changed. Release the transfer lock and
        // resolve afresh once rather than keeping the expired URL until TTL.
        if let Ok(mut cache) = RECENT.lock() {
            cache.update(key.clone(), None, at);
        }
    }
    Err(Problem::cancelled())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn track(title: &str, artist: &str, seconds: u64) -> Song {
        Song {
            title: title.into(),
            artist: artist.into(),
            duration_secs: seconds,
            album: String::new(),
            platform: super::super::Platform::QQ,
            id: "test".into(),
            kugou: None,
            cover_url: None,
        }
    }
    const CC0: &str = "https://creativecommons.org/publicdomain/zero/1.0/";
    #[test]
    fn flac_download_skips_non_flac_candidates_before_fetching() {
        let s = track("Test", "Artist", 72);
        let mut item = json!({
            "metadata":{"identifier":"x","mediatype":"audio","creator":"Artist","licenseurl":CC0},
            "files":[
                {"source":"original","title":"Test","name":"first.mp3","length":72},
                {"source":"original","title":"Test","name":"second.FlAc","length":72}
            ]
        });
        let normal = archive_item(&s, "x", &item, false).unwrap();
        let flac = archive_item(&s, "x", &item, true).unwrap();
        assert!(normal.url.path().ends_with("first.mp3"));
        assert!(flac.url.path().ends_with("second.FlAc"));
        item["files"][1]["private"] = json!(true);
        assert!(archive_item(&s, "x", &item, true).is_none());
        let mut cache = Cache::default();
        let now = Instant::now();
        cache.update(key(0, &s, false), Some(normal), now);
        assert!(cache.find(&key(0, &s, true), now).is_none());
        cache.update(key(0, &s, true), Some(flac), now);
        assert!(cache
            .find(&key(0, &s, false), now)
            .unwrap()
            .url
            .path()
            .ends_with("first.mp3"));
    }
    #[test]
    fn checksums_are_strict_and_bound_to_the_exact_public_file() {
        let s = track("Test", "Artist", 72);
        let mut item = json!({
            "metadata": {"identifier":"x","mediatype":"audio","title":"Test","creator":"Artist","licenseurl":CC0},
            "files": [
                {"source":"original","length":"72","title":"Different","name":"other.wav","sha1":"ef".repeat(20),"size":1234567},
                {"source":"original","length":"72","title":"Test","name":"right.wav","size":"1677721"}
            ]
        });
        assert!(archive_item(&s, "x", &item, false)
            .unwrap()
            .origin
            .is_none());
        let f = &mut item["files"][1];
        f["sha1"] = json!("aB".repeat(20));
        assert_eq!(checksum(f).unwrap(), vec![0xab; 20]);
        f["sha256"] = json!("1F".repeat(32));
        assert_eq!(checksum(f).unwrap(), vec![0x1f; 32]);
        for bad in ["ab".repeat(20), "00+F".repeat(16), "é".repeat(32)] {
            f["sha256"] = json!(bad);
            assert!(origin(f).is_none());
        }
        f["sha256"] = json!("cd".repeat(32));
        for bad in [
            json!(0),
            json!(MAX + 1),
            json!("+123"),
            json!(1.25),
            json!(null),
        ] {
            f["size"] = bad;
            assert!(origin(f).is_none());
        }
        f["size"] = json!("1677721");
        let r = archive_item(&s, "x", &item, false).unwrap();
        assert_eq!(r.url.path(), "/download/x/right.wav");
        assert_eq!(r.origin.unwrap().size(), 1677721);
        item["files"][1]["private"] = json!(true);
        assert!(archive_item(&s, "x", &item, false).is_none());
        item["files"][1].as_object_mut().unwrap().remove("private");
        item["files"][1]["licenseurl"] = json!("https://creativecommons.org/licenses/by/4.0/");
        assert!(archive_item(&s, "x", &item, false).is_none());
    }
    #[test]
    fn racing_https_is_exact_length_and_stoppable() {
        let body = super::super::tests::wav(6);
        let n = body.len() as u64;
        let stop = AtomicBool::new(false);
        assert_eq!(racing_body(&body[..], n, &stop, |_| {}).unwrap(), body);
        assert!(racing_body(&body[..], n - 1, &stop, |_| {}).is_none());
        assert!(racing_body(&body[..], n + 1, &stop, |_| {}).is_none());
        struct StopsDuringRead<'a>(&'a AtomicBool);
        impl Read for StopsDuringRead<'_> {
            fn read(&mut self, dst: &mut [u8]) -> std::io::Result<usize> {
                assert!(!self.0.swap(true, Ordering::AcqRel));
                Ok(dst.len())
            }
        }
        assert!(racing_body(StopsDuringRead(&stop), n, &stop, |_| {}).is_none());
        assert!(racing_body(StopsDuringRead(&stop), n, &stop, |_| {}).is_none());
    }
    #[test]
    fn cache_never_mixes_catalogues_cuts_or_signed_urls() {
        let s = track("Test", "Artist", 72);
        let now = Instant::now();
        let mut cache = Cache::default();
        let mut r = Recording {
            url: Url::parse("https://archive.org/download/x/test.wav").unwrap(),
            origin: None,
        };
        cache.update(key(0, &s, false), Some(r.clone()), now);
        assert!(cache.find(&key(0, &s, false), now).is_some());
        assert!(cache.find(&key(1, &s, false), now).is_none());
        let mut other = s.clone();
        other.album = "live".into();
        assert!(cache.find(&key(0, &other, false), now).is_none());
        other = s.clone();
        other.id.push('a');
        assert!(cache.find(&key(0, &other, false), now).is_none());
        other = s.clone();
        other.duration_secs += 1;
        assert!(cache.find(&key(0, &other, false), now).is_none());
        assert!(cache.find(&key(0, &s, false), now + LOOKUP_TTL).is_none());
        for i in 0..=MAX_LOOKUPS {
            other.id = i.to_string();
            cache.update(key(0, &other, false), Some(r.clone()), now);
        }
        assert_eq!(cache.0.len(), MAX_LOOKUPS);
        other.id = "0".into();
        assert!(cache.find(&key(0, &other, false), now).is_none());
        r.url.set_query(Some("token=not-cacheable"));
        cache.update(key(0, &s, false), Some(r), now);
        assert!(cache.find(&key(0, &s, false), now).is_none());
    }
    #[test]
    fn local_or_unknown_catalogues_exit_before_network() {
        let mut s = track("Test", "Artist", 72);
        let work = super::super::sources::tests::work();
        assert!(audio(usize::MAX, &s, &work).is_err());
        s.platform = super::super::Platform::Local;
        assert!(audio(0, &s, &work).is_err());
    }
    #[test]
    fn a_missing_catalogue_entry_expires_and_is_specific_to_source_and_quality() {
        let mut cache = Misses::default();
        let now = Instant::now();
        let s = track("Blue", "Group", 200);
        cache.add(key(0, &s, false), now);
        assert!(cache.contains(&key(0, &s, false), now));
        assert!(!cache.contains(&key(0, &s, true), now));
        assert!(!cache.contains(&key(1, &s, false), now));
        assert!(!cache.contains(&key(0, &s, false), now + Duration::from_secs(60)));
    }
    #[test]
    fn media_permissions_are_not_catalogue_outages() {
        use super::super::sources::Outcome;
        for status in [401, 403, 404, 410] {
            let err = audio_status(status);
            assert!(err.0 == Outcome::Neutral);
            assert!(err.1.contains(&status.to_string()));
        }
        for status in [429, 503] {
            assert!(audio_status(status).0 == Outcome::Failed);
        }
    }
    #[test]
    fn new_catalogues_are_isolated() {
        assert!(search_open("waiting", 10, false, false, false).is_empty());
        assert!(!search_open("waiting", 10, false, true, false).is_empty());
        for name in [
            "https://ccmixter.org/api/x.mp3",
            "https://bad.ccmixter.org/content/x.mp3",
            "https://data.labs.loc.gov/other/x.mp3",
            "http://data.labs.loc.gov/jukebox/audio/x.mp3",
        ] {
            assert!(!trusted(&Url::parse(name).unwrap()));
        }
    }
    #[test]
    fn localized_deeds() {
        assert!(free_license(&format!("{CC0}deed.en")));
        assert!(!free_license(&format!("{CC0}deed.en/bad")));
        assert!(!free_license(
            "https://example.com/publicdomain/zero/1.0/deed.en"
        ));
    }
    #[test]
    fn archive_needs_rights_and_version() {
        let song = track("Test", "Artist", 72);
        let mut item = json!({"metadata":{"identifier":"sample","mediatype":"audio","title":"Test","creator":"Artist","licenseurl":CC0},"files":[{"source":"original","length":"72.2","name":"Track 1.mp3"}]});
        assert_eq!(
            archive_item(&song, "sample", &item, false)
                .unwrap()
                .url
                .as_str(),
            "https://archive.org/download/sample/Track%201.mp3"
        );
        item["files"][0]["artist"] = json!("Other");
        assert!(archive_item(&song, "sample", &item, false).is_none());
        item["files"][0]["artist"] = json!("Artist");
        item["metadata"]["licenseurl"] = json!("https://creativecommons.org/licenses/by/4.0/");
        assert!(archive_item(&song, "sample", &item, false).is_none());
        item["metadata"]["licenseurl"] = json!(CC0);
        item["metadata"]["access-restricted-item"] = json!("true");
        assert!(archive_item(&song, "sample", &item, false).is_none());
    }
    #[test]
    fn wiki_and_openverse_require_exact_audio() {
        let song = track("Test", "Artist", 72);
        let mut info = json!({"mediatype":"AUDIO","duration":72.2,"url":"https://upload.wikimedia.org/wikipedia/commons/0/00/test.ogg","extmetadata":{"LicenseShortName":{"value":"CC0"},"LicenseUrl":{"value":CC0},"ObjectName":{"value":"Test"},"Artist":{"value":"<a>Artist</a>"}}});
        assert!(wiki_item(&song, &info, false).unwrap().origin.is_none());
        assert!(wiki_item(&song, &info, true).is_none());
        info["url"] = json!("https://upload.wikimedia.org/wikipedia/commons/0/00/test.FLAC");
        assert!(wiki_item(&song, &info, true).is_some());
        info["size"] = json!(1234567);
        info["sha1"] = json!("de".repeat(20));
        assert_eq!(
            wiki_item(&song, &info, false)
                .unwrap()
                .origin
                .unwrap()
                .size(),
            1234567
        );
        info["filehidden"] = json!(true);
        assert!(wiki_item(&song, &info, false).is_none());
        info.as_object_mut().unwrap().remove("filehidden");
        info["duration"] = json!(30);
        assert!(wiki_item(&song, &info, false).is_none());
        let mut row = json!({"category":"music","duration":72000,"title":"Test","creator":"Artist","license":"cc0","license_url":CC0,"url":"https://cdn.freesound.org/sounds/1.wav"});
        row["sha1"] = json!("de".repeat(20));
        row["size"] = json!(1234567);
        assert!(open_item(&song, &row, false).unwrap().origin.is_none());
        assert!(open_item(&song, &row, true).is_none());
        row["url"] = json!("https://cdn.freesound.org/sounds/1.flac");
        assert!(open_item(&song, &row, true).is_some());
        row["url"] = json!("https://cdn.freesound.org/previews/12.mp3");
        assert!(open_item(&song, &row, false).is_none());
        row["url"] = json!("https://upload.wikimedia.org.attacker.invalid/1.mp3");
        assert!(open_item(&song, &row, false).is_none());
        assert!(!trusted(&Url::parse("http://archive.org/x.mp3").unwrap()));
    }
    #[test]
    #[ignore = "metadata only, requires Internet Archive"]
    fn archive_live_metadata() {
        let song = track("Cyberpunk Moonlight Sonata", "Joth", 117);
        assert!(archive(
            &client().unwrap(),
            &song,
            Instant::now() + Duration::from_secs(10),
            false
        )
        .unwrap()
        .is_some())
    }
    #[test]
    #[ignore = "metadata only, requires Commons"]
    fn commons_live_metadata() {
        let song = track("Gymnopédie no.3", "Teknopazzo", 156);
        assert!(commons(
            &client().unwrap(),
            &song,
            Instant::now() + Duration::from_secs(10),
            false
        )
        .unwrap()
        .is_some())
    }
}
