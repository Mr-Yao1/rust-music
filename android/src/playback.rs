// Shared playback policy. Keep the standalone Android and Apple source bundles in sync.
use super::{
    http_client, request_xinghai, resolve_kuwo_anti, search_kuwo, search_netease, storage, Client,
    Issue, Platform, Quality, ResolvedAudio, Song,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use symphonia::core::{errors::Error, io::MediaSourceStream, probe::Hint};

fn normalized(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            '（' => '(',
            '）' => ')',
            '，' => ',',
            _ => c,
        })
        .collect()
}
fn singers(s: &str) -> Vec<String> {
    let mut names: Vec<_> = s
        .split([',', '，', '&', '、', ';', '；', '/'])
        .map(normalized)
        .filter(|n| !n.is_empty())
        .collect();
    names.sort();
    names.dedup();
    names
}
fn score(a: &Song, b: &Song) -> Option<u64> {
    let title = normalized(&a.title);
    let names = singers(&a.artist);
    if title.is_empty()
        || title != normalized(&b.title)
        || names.is_empty()
        || names != singers(&b.artist)
    {
        return None;
    }
    let (x, y) = (normalized(&a.album), normalized(&b.album));
    let album = !x.is_empty() && x == y;
    if !x.is_empty() && !y.is_empty() && !album {
        return None;
    }
    if a.duration_secs == 0 || b.duration_secs == 0 {
        return album.then_some(1);
    }
    let d = a.duration_secs.abs_diff(b.duration_secs);
    if d > 3 {
        return None;
    }
    Some(if album { 10 } else { 5 } - d)
}
fn candidate(song: &Song, dest: Platform) -> Option<Song> {
    if song.platform == dest {
        return Some(song.clone());
    }
    let q = format!("{} {}", song.title, song.artist);
    let songs = match dest {
        Platform::Kuwo => search_kuwo(&q, 10),
        Platform::Netease => search_netease(&q, 10),
        _ => return None,
    };
    songs
        .into_iter()
        .filter_map(|s| Some((score(song, &s)?, s)))
        .max_by_key(|v| v.0)
        .map(|v| v.1)
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
enum Route {
    Primary,
    Secondary,
}
fn resolve(
    client: &Client,
    s: &Song,
    q: Quality,
    r: Route,
    pass: &mut super::GatewayPass,
) -> super::Resolution {
    match (s.platform, r) {
        (Platform::Kuwo, Route::Secondary) => resolve_kuwo_anti(client, &s.id),
        (Platform::Kuwo, Route::Primary) => request_xinghai(
            client,
            pass,
            &[
                ("source", "kw".into()),
                ("name", s.title.clone()),
                ("singer", s.artist.clone()),
                ("songmid", s.id.clone()),
                ("albumName", s.album.clone()),
                ("quality", q.as_str().into()),
            ],
        ),
        (Platform::Netease, Route::Primary) => request_xinghai(
            client,
            pass,
            &[
                ("source", "netease".into()),
                ("songmid", s.id.clone()),
                ("quality", q.as_str().into()),
            ],
        ),
        _ => Err(Issue::Missing),
    }
}
#[derive(Serialize, Deserialize)]
struct Verified {
    source: Song,
    route: Route,
    quality: Quality,
    ext: String,
    digest: Vec<u8>,
}
fn valid_choice(target: &Song, s: &Song) -> bool {
    if !matches!(s.platform, Platform::Kuwo | Platform::Netease) {
        return false;
    }
    if target.platform == s.platform {
        return target.id == s.id
            && target.title == s.title
            && target.artist == s.artist
            && target.album == s.album
            && target.duration_secs == s.duration_secs;
    }
    score(target, s).is_some()
}
fn routes<T>(
    song: &Song,
    preferred: Option<&Verified>,
    mut attempt: impl FnMut(&Song, Route) -> Result<Option<T>, String>,
) -> Result<Option<T>, String> {
    if song.platform == Platform::Local {
        return Ok(None);
    }
    let mut tried = Vec::new();
    let mut run = |s: &Song, r: Route| {
        if tried.contains(&(s.unique_key(), r)) {
            return Ok(None);
        }
        tried.push((s.unique_key(), r));
        attempt(s, r)
    };
    if let Some(v) = preferred {
        if let Some(result) = run(&v.source, v.route)? {
            return Ok(Some(result));
        }
    }
    let order = if song.platform == Platform::Netease {
        [Platform::Netease, Platform::Kuwo]
    } else {
        [Platform::Kuwo, Platform::Netease]
    };
    for dest in order {
        let Some(s) = candidate(song, dest) else {
            continue;
        };
        if let Some(result) = run(&s, Route::Primary)? {
            return Ok(Some(result));
        }
        if dest == Platform::Kuwo {
            if let Some(result) = run(&s, Route::Secondary)? {
                return Ok(Some(result));
            }
        }
    }
    Ok(None)
}
#[allow(dead_code)]
pub(crate) fn resolve_url_for_song(
    client: &Client,
    song: &Song,
    q: Quality,
) -> Option<ResolvedAudio> {
    let mut pass = super::GatewayPass::new(&|| true);
    routes(song, None, |s, r| {
        match resolve(client, s, q, r, &mut pass) {
            Ok(v) => Ok(Some(v)),
            Err(e @ (Issue::Restricted | Issue::Http(429))) => Err(e.message()),
            Err(_) => Ok(None),
        }
    })
    .ok()
    .flatten()
}

const MAX: u64 = 160 * 1024 * 1024;
fn inspect(bytes: Vec<u8>, expected: u64) -> Result<(Vec<u8>, &'static str), String> {
    let pcm = cfg!(target_vendor = "apple") && bytes.starts_with(b"OggS");
    inspect_with_pcm(bytes, expected, pcm)
}
// Apple system players need a PCM container for Vorbis recordings.
fn inspect_with_pcm(
    bytes: Vec<u8>,
    expected: u64,
    pcm: bool,
) -> Result<(Vec<u8>, &'static str), String> {
    let mut wave = Vec::new();
    let mut format = None;
    let ext = match bytes.get(..4) {
        Some(b"fLaC") => "flac",
        Some(b"OggS") => "ogg",
        Some(b"RIFF") if bytes.get(8..12) == Some(b"WAVE") => "wav",
        _ if bytes.get(4..8) == Some(b"ftyp") => "m4a",
        _ if bytes.starts_with(b"ID3")
            || (bytes.first() == Some(&255) && bytes.get(1).is_some_and(|v| v & 0xe0 == 0xe0)) =>
        {
            "mp3"
        }
        _ => return Err("返回内容不是可识别的音频".into()),
    };
    struct Shared(std::sync::Arc<Vec<u8>>);
    impl AsRef<[u8]> for Shared {
        fn as_ref(&self) -> &[u8] {
            &self.0
        }
    }
    let data = std::sync::Arc::new(bytes);
    let mss = MediaSourceStream::new(
        Box::new(Cursor::new(Shared(data.clone()))),
        Default::default(),
    );
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let mut stream = symphonia::default::get_probe()
        .format(&hint, mss, &Default::default(), &Default::default())
        .map_err(|_| "无法识别音频封装")?
        .format;
    let track = stream.default_track().ok_or("缺少音轨")?;
    let id = track.id;
    let params = &track.codec_params;
    let declared = params
        .n_frames
        .zip(params.time_base)
        .map(|(n, t)| t.calc_time(n).seconds);
    let mut decoder = symphonia::default::get_codecs()
        .make(params, &Default::default())
        .map_err(|_| "不支持的音频编码")?;
    let mut seconds = 0.0;
    loop {
        match stream.next_packet() {
            Ok(p) if p.track_id() == id => {
                let frame = decoder.decode(&p).map_err(|_| "音频帧损坏")?;
                let rate = frame.spec().rate;
                if rate == 0 {
                    return Err("采样率无效".into());
                }
                seconds += frame.frames() as f64 / rate as f64;
                if pcm {
                    let channels = frame.spec().channels.count() as u16;
                    if !(1..=2).contains(&channels)
                        || rate > 384000
                        || format.is_some_and(|x| x != (rate, channels))
                    {
                        return Err("不支持的声道数或采样率".into());
                    }
                    if format.is_none() {
                        format = Some((rate, channels));
                        wave.extend_from_slice(b"RIFF....WAVEfmt ");
                        wave.extend_from_slice(&16u32.to_le_bytes());
                        wave.extend_from_slice(&1u16.to_le_bytes());
                        wave.extend_from_slice(&channels.to_le_bytes());
                        wave.extend_from_slice(&rate.to_le_bytes());
                        wave.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
                        wave.extend_from_slice(&(channels * 2).to_le_bytes());
                        wave.extend_from_slice(&16u16.to_le_bytes());
                        wave.extend_from_slice(b"data....");
                    }
                    if wave.len() + frame.frames() * channels as usize * 2 > MAX as usize {
                        return Err("音频转换后超过缓存上限".into());
                    }
                    let mut buffer = symphonia::core::audio::SampleBuffer::<i16>::new(
                        frame.frames() as u64,
                        *frame.spec(),
                    );
                    buffer.copy_interleaved_ref(frame);
                    wave.extend(buffer.samples().iter().flat_map(|v| v.to_le_bytes()));
                }
            }
            Ok(_) => continue,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(_) => return Err("音频数据损坏".into()),
        }
    }
    if seconds < 0.1
        || (expected > 0 && (seconds - expected as f64).abs() > 3.5)
        || ext != "mp3" && declared.is_some_and(|n| n as f64 > seconds + 1.0)
        || (expected == 0 && seconds < 31.0)
    {
        let expected = if expected > 0 {
            format!("，预期 {expected} 秒")
        } else {
            String::new()
        };
        return Err(format!(
            "音频时长不符，收到 {seconds:.2} 秒{expected}，可能为试听片段或传输不完整"
        ));
    }
    drop(stream);
    if pcm {
        let len = wave.len() as u32;
        wave[4..8].copy_from_slice(&(len - 8).to_le_bytes());
        wave[40..44].copy_from_slice(&(len - 44).to_le_bytes());
        return Ok((wave, "wav"));
    }
    Ok((std::sync::Arc::unwrap_or_clone(data), ext))
}

enum Failure {
    Transient,
    Invalid(String),
    Denied,
}
fn receive(client: &Client, a: &ResolvedAudio) -> Result<Vec<u8>, Failure> {
    let response = client.get(&a.url).send().map_err(|_| Failure::Transient)?;
    let status = response.status();
    if matches!(status.as_u16(), 401 | 403 | 429) {
        return Err(Failure::Denied);
    }
    if status.is_server_error() || status.as_u16() == 408 {
        return Err(Failure::Transient);
    }
    if status.as_u16() != 200 {
        return Err(Failure::Invalid(format!("音频响应异常 ({status})")));
    }
    let size = response.content_length();
    if size.is_some_and(|n| n > MAX) {
        return Err(Failure::Invalid("文件超过 160 MB".into()));
    }
    let mut bytes = Vec::new();
    response
        .take(MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::Transient)?;
    if bytes.len() as u64 > MAX {
        return Err(Failure::Invalid("文件超过 160 MB".into()));
    }
    if size.is_some_and(|n| n != bytes.len() as u64) {
        return Err(Failure::Transient);
    }
    Ok(bytes)
}
fn fingerprint(bytes: &[u8]) -> Vec<u8> {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .to_vec()
}
fn stem(song: &Song, q: Quality) -> String {
    format!("{}~{}", song.cache_stem(), q.as_str())
}
static SEQ: AtomicU64 = AtomicU64::new(0);
fn atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!(
        "{}.{}.part",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let result = fs::write(&tmp, bytes).and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
fn retry(
    start: Instant,
    mut run: impl FnMut() -> Result<Vec<u8>, Failure>,
) -> Result<Vec<u8>, Failure> {
    let first = run();
    if matches!(first, Err(Failure::Transient)) && start.elapsed().as_secs() < 30 {
        std::thread::sleep(Duration::from_millis(300));
        return run();
    }
    first
}
static API: std::sync::LazyLock<Client> =
    std::sync::LazyLock::new(|| http_client(super::RESOLVE_TIMEOUT.as_secs()));
fn obtain(
    song: &Song,
    q: Quality,
    preferred: Option<&Verified>,
    work: Option<&sources::Work>,
) -> Result<(Vec<u8>, Verified, String), sources::Problem> {
    use sources::{Outcome, Problem};
    let mut neutral = false;
    let mut mismatch = None;
    let api = API.clone();
    let active = || work.is_none_or(sources::Work::active);
    let mut pass = super::GatewayPass::new(&active);
    let media = http_client(45);
    if let Some(w) = work {
        if let Some(hit) = prewarm::consume(song, q, w, &media)? {
            return Ok(hit);
        }
    }
    let start = Instant::now();
    let mut error = None;
    let mut issue = Issue::Missing;
    let result = routes(song, preferred, |s, r| {
        if work.is_some_and(|w| !w.active()) {
            return Err("已切换歌曲".into());
        }
        if start.elapsed().as_secs() > 75 {
            return Err("播放请求超时，请稍后重试".into());
        }
        let label = if r == Route::Secondary {
            "备用通道 B"
        } else {
            "默认通道 A"
        };
        let a = match resolve(&api, s, q, r, &mut pass) {
            Ok(v) => v,
            Err(e @ (Issue::Restricted | Issue::Http(429) | Issue::Storage)) => {
                neutral = matches!(e, Issue::Restricted | Issue::Storage);
                return Err(e.message());
            }
            Err(e) => {
                sources::note(label, &e.message());
                if e != Issue::Missing {
                    issue = e;
                }
                return Ok(None);
            }
        };
        let mut permit = match work {
            Some(w) => Some(w.acquire().ok_or("已切换歌曲")?),
            None => None,
        };
        let bytes = match retry(start, || receive(&media, &a)) {
            Ok(b) => b,
            Err(Failure::Denied) => {
                neutral = true;
                return Err("播放权限受限或请求过于频繁".into());
            }
            Err(Failure::Transient) => {
                error = Some("音频传输中断".to_string());
                return Ok(None);
            }
            Err(Failure::Invalid(e)) => {
                error = Some(e);
                return Ok(None);
            }
        };
        let expected = if song.duration_secs > 0 {
            song.duration_secs
        } else {
            s.duration_secs
        };
        let (bytes, ext) = match inspect(bytes, expected) {
            Ok(v) => v,
            Err(e) => {
                sources::note(label, &e);
                if e.starts_with("音频时长不符") {
                    mismatch = Some(e)
                } else {
                    error = Some(e)
                }
                return Ok(None);
            }
        };
        if let Some(g) = permit.as_mut() {
            **g = true;
        }
        let mut source = s.clone();
        source.cover_url = None;
        let v = Verified {
            source,
            route: r,
            quality: q,
            ext: ext.into(),
            digest: fingerprint(&bytes),
        };
        Ok(Some((
            bytes,
            v,
            format!(
                "{} · {} · {}",
                s.platform.short(),
                a.via,
                if a.format.eq_ignore_ascii_case(ext) {
                    a.format.as_str()
                } else {
                    ext
                }
            ),
        )))
    })
    .map_err(|e| {
        Problem(
            if neutral {
                Outcome::Neutral
            } else {
                Outcome::Failed
            },
            e,
        )
    })?;
    result.ok_or_else(|| {
        if let Some(reason) = mismatch {
            let message = if issue != Issue::Missing {
                format!("{} / {reason}", issue.message())
            } else {
                reason
            };
            Problem(
                if issue.transient() {
                    Outcome::Failed
                } else {
                    Outcome::Neutral
                },
                message,
            )
        } else if error.is_none() && issue == Issue::Missing {
            Problem::missing()
        } else {
            Problem::failed(error.unwrap_or_else(|| issue.message()))
        }
    })
}
#[allow(dead_code)]
pub fn download_source(song: &Song, q: Quality, path: &Path) -> Result<(), String> {
    let (bytes, _, _) = obtain(song, q, None, None).map_err(|e| e.1)?;
    fs::write(path, bytes).map_err(|_| "空间不足".into())
}
fn lookup(path: &Path, song: &Song, q: Quality) -> Option<Verified> {
    let v: Verified = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    (v.quality == q
        && valid_choice(song, &v.source)
        && matches!(v.ext.as_str(), "flac" | "mp3" | "m4a" | "ogg" | "wav"))
    .then_some(v)
}
fn intact(path: &Path, v: &Verified) -> bool {
    fs::metadata(path).is_ok_and(|m| m.len() <= MAX)
        && fs::read(path).is_ok_and(|b| fingerprint(&b) == v.digest)
}
#[path = "libraries.rs"]
pub(crate) mod libraries;
#[path = "prewarm.rs"]
pub(crate) mod prewarm;
#[path = "public_audio.rs"]
mod public_audio;
#[path = "sources.rs"]
pub(crate) mod sources;

pub(crate) fn local_match(song: &Song, locals: &[Song]) -> Option<PathBuf> {
    locals
        .iter()
        .filter(|s| s.platform == Platform::Local && s.duration_secs > 0)
        .filter_map(|s| {
            let rank = score(song, s)?;
            let path = if let Some(name) = s.id.strip_prefix("local://") {
                if name.starts_with('.') || name.contains(['/', '\\']) || name.is_empty() {
                    return None;
                }
                storage::cache_dir().with_file_name("local").join(name)
            } else {
                PathBuf::from(&s.id)
            };
            if s.id.starts_with("content://") || (path.is_absolute() && path.is_file()) {
                Some((rank, path))
            } else {
                None
            }
        })
        .max_by_key(|v| v.0)
        .map(|v| v.1)
}
fn alternative_cache(
    song: &Song,
    q: Quality,
    dir: &Path,
    records: &Path,
) -> Option<(PathBuf, String)> {
    for alt in [Quality::Flac, Quality::Q320k, Quality::Q128k] {
        if alt == q {
            continue;
        }
        let key = stem(song, alt);
        if let Some(v) = lookup(&records.join(format!("{key}.json")), song, alt) {
            let p = dir.join(format!("{key}.{}", v.ext));
            if intact(&p, &v) {
                return Some((p, format!("备用缓存 · {}", alt.as_str())));
            }
        }
    }
    None
}
#[allow(dead_code)]
pub fn fetch_audio_file(song: &Song, q: Quality) -> Result<(PathBuf, String), String> {
    fetch_with_library(song, q, &[], sources::begin())
}
pub fn fetch_with_library(
    song: &Song,
    q: Quality,
    locals: &[Song],
    generation: u64,
) -> Result<(PathBuf, String), String> {
    if !sources::current(generation) {
        return Err("已切换歌曲".into());
    }
    if song.platform == Platform::Local {
        let p = PathBuf::from(&song.id);
        if p.is_absolute() && p.is_file() {
            return Ok((p, "本地文件".into()));
        }
        return Err("本地音乐已移动或无法访问".into());
    }
    storage::ensure_dirs();
    let dir = storage::cache_dir();
    let records = dir.with_file_name("verified");
    let key = stem(song, q);
    let record = records.join(format!("{key}.json"));
    let preferred = lookup(&record, song, q);
    let (mut plan, manual) = sources::plan(song);
    let preferred_cache = preferred.as_ref().and_then(|v| {
        let path = dir.join(format!("{key}.{}", v.ext));
        intact(&path, v).then(|| (path, format!("本地缓存 · {}", v.source.platform.short())))
    });
    if !manual || plan.first() == Some(&0) {
        if let Some(hit) = preferred_cache.clone() {
            return Ok(hit);
        }
    }
    let backup = preferred_cache
        .or_else(|| local_match(song, locals).map(|p| (p, "备用 · 本地音乐".to_string())))
        .or_else(|| alternative_cache(song, q, &dir, &records));
    if let Some(hit) = &backup {
        if !manual
            && (plan.first() != Some(&0)
                || super::GATEWAYS
                    .iter()
                    .all(|m| m.lock().is_ok_and(|g| g.blocked(Instant::now()).is_some())))
        {
            return Ok(hit.clone());
        }
        // Do not disclose a song to further remote sources when a local copy can take over.
        plan.truncate(1);
    }
    let track = song.clone();
    if song.platform == Platform::QQ && plan.contains(&0) {
        sources::note("默认在线解析", "该曲目需要跨曲库匹配同一录音")
    }
    let result = sources::race(&plan, generation, manual, move |id, work| {
        if id == 0 {
            let (bytes, verified, via) = obtain(&track, q, preferred.as_ref(), Some(work))?;
            let ext = verified.ext.clone();
            Ok((bytes, ext, Some(verified), via))
        } else {
            let (bytes, ext) = if id <= 3 {
                public_audio::audio(id - 1, &track, work)?
            } else {
                libraries::audio(id - 4, &track, work)?
            };
            Ok((
                bytes,
                ext.to_string(),
                None,
                format!("备用 · {} · {ext}", sources::NAMES[id]),
            ))
        }
    });
    if !sources::current(generation) {
        return Err("已切换歌曲".into());
    }
    let (id, (bytes, ext, verified, via)) = match result {
        Ok(hit) => hit,
        Err(reason) => {
            if let Some(hit) = backup {
                return Ok(hit);
            }
            for ext in ["mp3", "flac", "wav", "m4a", "ogg"] {
                let path = dir.join(format!("{}.{ext}", song.cache_stem()));
                if fs::metadata(&path).is_ok_and(|m| m.len() <= MAX)
                    && fs::read(&path).is_ok_and(|b| inspect(b, song.duration_secs).is_ok())
                {
                    return Ok((path, "旧版缓存 · 音质未知".into()));
                }
            }
            return Err(reason);
        }
    };
    let target = if id == 0 {
        dir.join(format!("{key}.{ext}"))
    } else {
        dir.join(format!("{}~source{id}.{ext}", song.cache_stem()))
    };
    atomic(&target, &bytes).map_err(|_| "写入音频缓存失败")?;
    if let Some(v) = verified {
        if fs::create_dir_all(records).is_ok() {
            if let Ok(json) = serde_json::to_vec(&v) {
                let _ = atomic(&record, &json);
            }
        }
    }
    if sources::current(generation) {
        sources::remember(song, id)
    }
    Ok((target, via))
}
#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn song() -> Song {
        Song {
            platform: Platform::Kuwo,
            id: "42".into(),
            artist: "甲,乙".into(),
            title: "样本".into(),
            album: "录音".into(),
            duration_secs: 180,
            cover_url: None,
        }
    }
    #[test]
    fn versions() {
        let a = song();
        let mut b = a.clone();
        b.artist = "乙 & 甲".into();
        b.duration_secs += 2;
        assert!(score(&a, &b).is_some());
        for name in ["样本 (Live)", "样本 (伴奏)", "样本 (翻唱)"] {
            b.title = name.into();
            assert!(score(&a, &b).is_none())
        }
        b = a.clone();
        b.artist = "丙".into();
        assert!(score(&a, &b).is_none());
        b = a.clone();
        b.album = "现场".into();
        assert!(score(&a, &b).is_none());
        b = a.clone();
        b.duration_secs = 30;
        assert!(score(&a, &b).is_none());
        b.album.clear();
        b.duration_secs = 0;
        assert!(score(&a, &b).is_none());
    }
    pub(super) fn wav(seconds: u32) -> Vec<u8> {
        let n = seconds * 16000;
        let mut b =
            b"RIFF....WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data...."
                .to_vec();
        b[4..8].copy_from_slice(&(n + 36).to_le_bytes());
        b[40..44].copy_from_slice(&n.to_le_bytes());
        b.resize(44 + n as usize, 0);
        b
    }
    #[test]
    fn apple_pcm_wave_round_trip() {
        let (bytes, ext) = inspect_with_pcm(wav(6), 6, true).unwrap();
        assert_eq!(ext, "wav");
        assert_eq!(bytes, wav(6));
        assert!(inspect(bytes, 6).is_ok());
    }
    #[test]
    fn local_and_cache_fallback() {
        let mut s = song();
        s.duration_secs = 6;
        let root = std::env::temp_dir().join(format!("rm-fallback-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let q = Quality::Q320k;
        let key = stem(&s, q);
        let path = root.join(format!("{key}.wav"));
        let bytes = wav(6);
        atomic(&path, &bytes).unwrap();
        let mut local = s.clone();
        local.platform = Platform::Local;
        local.id = path.to_string_lossy().into_owned();
        assert_eq!(local_match(&s, &[local.clone()]), Some(path.clone()));
        local.artist = "其他歌手".into();
        assert!(local_match(&s, &[local]).is_none());
        let meta = Verified {
            source: s.clone(),
            route: Route::Primary,
            quality: q,
            ext: "wav".into(),
            digest: fingerprint(&bytes),
        };
        let record = root.join(format!("{key}.json"));
        atomic(&record, &serde_json::to_vec(&meta).unwrap()).unwrap();
        assert!(alternative_cache(&s, q, &root, &root).is_none());
        assert_eq!(
            alternative_cache(&s, Quality::Flac, &root, &root)
                .unwrap()
                .0,
            path
        );
        atomic(&path, b"damaged").unwrap();
        assert!(alternative_cache(&s, Quality::Flac, &root, &root).is_none());
        fs::remove_file(path).unwrap();
        fs::remove_file(record).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn integrity() {
        assert!(inspect(wav(6), 6).is_ok());
        assert!(inspect(wav(30), 180).is_err());
        let msg = inspect(wav(11), 269).unwrap_err();
        assert!(msg.contains("11.00 秒") && msg.contains("269 秒") && msg.contains("试听"));
        assert!(inspect(wav(10)[..48044].to_vec(), 10).is_err());
        assert!(inspect(vec![0; 40000], 180).is_err());
        assert!(inspect(b"ID3invalid".to_vec(), 180).is_err());
    }
    #[test]
    fn cache_and_route() {
        let s = song();
        let q = Quality::Flac;
        assert_ne!(stem(&s, q), stem(&s, Quality::Q128k));
        let path = std::env::temp_dir().join(format!(
            "verified-{}-{}.test",
            std::process::id(),
            env!("CARGO_PKG_NAME")
        ));
        let v = Verified {
            source: s.clone(),
            route: Route::Secondary,
            quality: q,
            ext: "wav".into(),
            digest: fingerprint(b"abc"),
        };
        atomic(&path, &serde_json::to_vec(&v).unwrap()).unwrap();
        let loaded = lookup(&path, &s, q).unwrap();
        assert!(lookup(&path, &s, Quality::Q128k).is_none());
        let mut calls = vec![];
        let result = routes(&s, Some(&loaded), |_, r| {
            calls.push(r);
            Ok((r == Route::Primary).then_some(true))
        })
        .unwrap();
        assert_eq!(result, Some(true));
        assert_eq!(calls, [Route::Secondary, Route::Primary]);
        atomic(&path, b"abc").unwrap();
        assert!(intact(&path, &loaded));
        atomic(&path, b"xyz").unwrap();
        assert!(!intact(&path, &loaded));
        fs::remove_file(path).unwrap();
    }
    #[test]
    fn transient_only() {
        let mut n = 0;
        let r = retry(Instant::now(), || {
            n += 1;
            if n == 1 {
                Err(Failure::Transient)
            } else {
                Ok(vec![1])
            }
        });
        assert!(r.is_ok());
        assert_eq!(n, 2);
        let _ = retry(Instant::now(), || {
            n += 1;
            Err(Failure::Denied)
        });
        assert_eq!(n, 3);
    }
}
