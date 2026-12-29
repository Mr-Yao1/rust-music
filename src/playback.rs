// Shared playback policy. Keep the standalone Android and Apple source bundles in sync.
use super::{
    request_xinghai, resolve_kuwo_anti, storage, Client, Issue, Platform, Quality, ResolvedAudio,
    Song,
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
    s.chars()
        .map(|c| match c {
            '！'..='～' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
            '‘' | '’' => '\'',
            '“' | '”' => '"',
            '‐' | '‑' | '–' | '—' => '-',
            _ => c,
        })
        .flat_map(char::to_lowercase)
        .filter(|c| !c.is_whitespace())
        .collect()
}
fn singers(s: &str) -> Vec<String> {
    let mut names: Vec<_> = s
        .split([',', '，', '&', '、', ';', '；', '/', '／', '＆'])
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
    crate::search::matched_candidate(song, dest, score)
}

fn aggregate_paused() -> bool {
    super::GATEWAYS
        .iter()
        .all(|m| m.lock().is_ok_and(|g| g.blocked(Instant::now()).is_some()))
}
fn catalog_order(song: &Song) -> [Platform; 4] {
    let mut choices = [
        Platform::Kuwo,
        Platform::Netease,
        Platform::QQ,
        Platform::Kugou,
        Platform::Migu,
    ];
    // Prefer an independent backend and an already-matched recording.
    if song.platform == Platform::Kuwo
        || (song.platform != Platform::Netease && public_mesh::prefer_alt_catalog())
    {
        choices.swap(0, 1);
    }
    choices.sort_by_cached_key(|p| {
        (
            *p == song.platform,
            crate::search::cached_candidate(song, *p, score).is_none(),
        )
    });
    [choices[0], choices[1], choices[2], choices[3]]
}

// Stagger metadata searches, never the authenticated playback requests.
// A slow first search must not block a usable second match or a track change.
fn cross_lookup<T, const N: usize>(
    order: [Platform; N],
    active: &dyn Fn() -> bool,
    lookup: impl Fn(Platform) -> Option<Song> + Send + Sync + 'static,
    mut use_candidate: impl FnMut(&Song) -> Result<Option<T>, String>,
) -> Result<Option<T>, String> {
    use std::sync::{mpsc, Arc};
    let (tx, rx) = mpsc::channel();
    let lookup = Arc::new(lookup);
    let mut pending = 0;
    let mut todo = order.into_iter();
    let mut next = Instant::now();
    while active() {
        if (pending == 0 || Instant::now() >= next) && todo.len() != 0 {
            let dest = todo.next().unwrap();
            let send = tx.clone();
            let find = lookup.clone();
            if std::thread::Builder::new()
                .name("match-catalog".into())
                .spawn(move || {
                    let hit = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| find(dest)))
                        .unwrap_or_default();
                    let _ = send.send(hit);
                })
                .is_err()
            {
                if let Some(s) = lookup(dest) {
                    if let Some(v) = use_candidate(&s)? {
                        return Ok(Some(v));
                    }
                }
                continue;
            }
            pending += 1;
            next = Instant::now() + Duration::from_millis(400);
        }
        if pending == 0 {
            return Ok(None);
        }
        if let Ok(hit) = rx.recv_timeout(Duration::from_millis(40)) {
            pending -= 1;
            if let Some(s) = hit.filter(|_| active()) {
                if let Some(v) = use_candidate(&s)? {
                    return Ok(Some(v));
                }
            }
        }
    }
    Err("已切换歌曲".into())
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
    pass.sent = false;
    s.catalog_id().ok_or(Issue::Missing)?;
    match (s.platform, r) {
        (Platform::Netease, Route::Primary) => super::xinghai::gd(client, s, q, pass),
        (Platform::Kuwo, Route::Secondary) => resolve_kuwo_anti(client, &s.id),
        (_, Route::Primary) | (Platform::Netease, Route::Secondary) => {
            let params = super::xinghai::params(s, q)?;
            request_xinghai(client, pass, &params)
        }
        _ => Err(Issue::Missing),
    }
}
#[derive(Serialize, Deserialize)]
struct Verified {
    #[serde(default)]
    downloadable: bool,
    source: Song,
    route: Route,
    quality: Quality,
    ext: String,
    digest: Vec<u8>,
}
fn valid_choice(target: &Song, s: &Song) -> bool {
    if s.catalog_id().is_none() || target.catalog_id().is_none() {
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
// The independent lane shares the scheduler's transfer lock and deadline, but
// cannot issue a request to either Xinghai gateway (even for a previous winner).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane {
    Full,
    Aggregate,
    Independent,
}
impl Lane {
    fn for_source(song: &Song, id: usize) -> Self {
        if id == sources::CROSS {
            Self::Independent
        } else if sources::split(song) {
            Self::Aggregate
        } else {
            Self::Full
        }
    }
    fn permits(self, platform: Platform, route: Route, download: bool) -> bool {
        let gd = platform == Platform::Netease && route == Route::Primary;
        let direct = platform == Platform::Kuwo && route == Route::Secondary;
        if download && gd {
            return false;
        }
        match self {
            Self::Full => true,
            Self::Independent => gd || direct,
            Self::Aggregate => !gd && !direct,
        }
    }
}
fn routes<T>(
    song: &Song,
    lane: Lane,
    download: bool,
    preferred: Option<&Verified>,
    active: &dyn Fn() -> bool,
    mut attempt: impl FnMut(&Song, Route) -> Result<Option<T>, String>,
) -> Result<Option<T>, String> {
    if matches!(song.platform, Platform::Local | Platform::Open) {
        return Ok(None);
    }
    let mut tried = Vec::new();
    let mut run = |s: &Song, r: Route| {
        if !lane.permits(s.platform, r, download) || tried.contains(&(s.unique_key(), r)) {
            return Ok(None);
        }
        tried.push((s.unique_key(), r));
        attempt(s, r)
    };
    if !active() {
        return Err("已切换歌曲".into());
    }
    if let Some(v) = preferred.filter(|v| v.source.platform == song.platform) {
        if let Some(result) = run(song, v.route)? {
            return Ok(Some(result));
        }
    }
    // A direct identifier never waits for a title search on another service.
    let mut use_candidate = |s: &Song| {
        if !active() {
            return Err("已切换歌曲".into());
        }
        if let Some(result) = run(s, Route::Primary)? {
            return Ok(Some(result));
        }
        if matches!(s.platform, Platform::Kuwo | Platform::Netease) && active() {
            return run(s, Route::Secondary);
        }
        Ok(None)
    };
    if let Some(result) = use_candidate(song)? {
        return Ok(Some(result));
    }
    if let Some(v) =
        preferred.filter(|v| v.source.platform != song.platform && valid_choice(song, &v.source))
    {
        if let Some(result) = use_candidate(&v.source)? {
            return Ok(Some(result));
        }
    }
    if !active() {
        return Err("已切换歌曲".into());
    }
    if lane == Lane::Independent {
        sources::note(sources::NAMES[sources::CROSS], "独立查找同一录音");
        let target = song.clone();
        let mut order = [Platform::Netease, Platform::Kuwo];
        order.sort_by_key(|&p| crate::search::cached_candidate(song, p, score).is_none());
        return cross_lookup(
            order,
            active,
            move |p| {
                if download && p == Platform::Netease {
                    return None;
                }
                candidate(&target, p)
            },
            use_candidate,
        );
    }
    sources::note("星海在线解析", "原平台未取得可用录音，自动匹配其他来源");
    let order = catalog_order(song);
    let unavailable = aggregate_paused();
    let s = song.clone();
    cross_lookup(
        order,
        active,
        move |dest| {
            if lane == Lane::Aggregate && unavailable {
                return None;
            }
            if unavailable && !matches!(dest, Platform::Kuwo | Platform::Netease) {
                return None;
            }
            candidate(&s, dest)
        },
        use_candidate,
    )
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
        if expected > 0 && seconds <= 60.0 && 2.0 * seconds < expected as f64 {
            return Err(format!(
                "仅收到短片段（{seconds:.2} 秒，预期 {expected} 秒），可能为试听或传输中断"
            ));
        }
        let expected = if expected > 0 {
            format!("，预期 {expected} 秒")
        } else {
            String::new()
        };
        return Err(format!(
            "音频时长不符，收到 {seconds:.2} 秒{expected}，可能是其他版本或传输不完整"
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
fn receive<'w>(
    client: &Client,
    a: &ResolvedAudio,
    expected: u64,
    work: Option<&'w sources::Work>,
) -> Result<stream::Transfer<'w>, Failure> {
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
    stream::incoming(response, size, vec![], expected, work)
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
fn retry<T>(start: Instant, mut run: impl FnMut() -> Result<T, Failure>) -> Result<T, Failure> {
    let first = run();
    if matches!(first, Err(Failure::Transient)) && start.elapsed().as_secs() < 30 {
        std::thread::sleep(Duration::from_millis(300));
        return run();
    }
    first
}
fn online_client(timeout: u64, media: bool) -> Client {
    use reqwest::redirect::Policy;
    let policy = if media {
        Policy::custom(|attempt| {
            if attempt.previous().len() < 5 && super::xinghai::public_media(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        })
    } else {
        Policy::none()
    };
    Client::builder()
        .connect_timeout(if media {
            Duration::from_secs(5)
        } else {
            super::RESOLVE_CONNECT
        })
        .timeout(Duration::from_secs(timeout))
        .redirect(policy)
        .referer(false)
        .user_agent(super::xinghai::CLIENT)
        .build()
        .expect("online client")
}
pub(super) static API: std::sync::LazyLock<Client> =
    std::sync::LazyLock::new(|| online_client(super::RESOLVE_TIMEOUT.as_secs(), false));
static PLAY_MEDIA: std::sync::LazyLock<Client> =
    std::sync::LazyLock::new(|| online_client(45, true));
static DOWNLOAD_MEDIA: std::sync::LazyLock<Client> =
    std::sync::LazyLock::new(|| online_client(180, true));
fn obtain(
    id: usize,
    song: &Song,
    q: Quality,
    preferred: Option<&Verified>,
    work: Option<&sources::Work>,
) -> Result<(Vec<u8>, Verified, String), sources::Problem> {
    let media: &Client = if work.is_some_and(|w| w.generation == 0) {
        &DOWNLOAD_MEDIA
    } else {
        &PLAY_MEDIA
    };
    obtain_with(
        song,
        q,
        Lane::for_source(song, id),
        preferred,
        work,
        media,
        |s, q, r, pass| resolve(&API, s, q, r, pass),
    )
}
fn obtain_with(
    song: &Song,
    q: Quality,
    lane: Lane,
    preferred: Option<&Verified>,
    work: Option<&sources::Work>,
    media: &Client,
    mut solve: impl FnMut(&Song, Quality, Route, &mut super::GatewayPass) -> super::Resolution,
) -> Result<(Vec<u8>, Verified, String), sources::Problem> {
    use sources::{Outcome, Problem};
    let mut neutral = false;
    let mut mismatch = None;
    let active = || work.is_none_or(sources::Work::active);
    let mut pass = super::GatewayPass::new(&active);
    if let Some(w) = work.filter(|w| w.generation != 0 && lane != Lane::Independent) {
        if let Some(hit) = prewarm::consume(song, q, w, media)? {
            return Ok(hit);
        }
    }
    let start = Instant::now();
    let mut error = None;
    let mut issue = Issue::Missing;
    let download = work.is_some_and(|w| w.generation == 0);
    let result = routes(song, lane, download, preferred, &active, |s, r| {
        if work.is_some_and(|w| !w.active()) {
            return Err("已切换歌曲".into());
        }
        if start.elapsed().as_secs() > 75 {
            return Err("播放请求超时，请稍后重试".into());
        }
        let label = match (s.platform, r) {
            (Platform::Kuwo, Route::Secondary) => "备用通道 B",
            (Platform::Netease, Route::Primary) => "GD音乐台(music.gdstudio.xyz)",
            _ => "星海 · 聚合",
        };
        let began = Instant::now();
        let resolved = solve(s, q, r, &mut pass);
        if !active() {
            return Err("已切换歌曲".into());
        }
        if r == Route::Primary && pass.attempted() {
            let outcome = match &resolved {
                Ok(_) => Outcome::Success,
                Err(e) if e.transient() => Outcome::Failed,
                _ => Outcome::Neutral,
            };
            public_mesh::catalog_sample(s.platform, outcome, began);
        }
        let a = match resolved {
            Ok(v) if !v.downloadable && work.is_some_and(|w| w.generation == 0) => {
                sources::note(label, "该来源仅可播放，继续检查其他授权来源");
                error = Some("该来源未授权下载".into());
                return Ok(None);
            }
            Ok(v) => v,
            Err(e @ (Issue::Restricted | Issue::Http(429) | Issue::Storage))
                if lane != Lane::Independent =>
            {
                neutral = matches!(e, Issue::Restricted | Issue::Storage);
                return Err(e.message());
            }
            Err(e) if lane == Lane::Aggregate && e.transient() => {
                // try_hosts has already evaluated the permitted gateways. Do
                // not wait for other catalogues tied to this failing backend.
                sources::note(label, &e.message());
                return Err(e.message());
            }
            Err(e) => {
                sources::note(
                    label,
                    &format!(
                        "{} · {} · {} ms",
                        s.platform.short(),
                        e.message(),
                        began.elapsed().as_millis()
                    ),
                );
                if e != Issue::Missing {
                    issue = e;
                }
                return Ok(None);
            }
        };
        sources::note(
            label,
            &format!(
                "{} · 取得地址 · 本次解析 {} ms · 含匹配共 {} ms",
                s.platform.short(),
                began.elapsed().as_millis(),
                start.elapsed().as_millis()
            ),
        );
        let transfer_start = Instant::now();
        let (bytes, mut permit) = match retry(start, || {
            if !active() {
                return Err(Failure::Invalid("已切换歌曲".into()));
            }
            receive(media, &a, song.duration_secs, work)
        }) {
            Ok(b) => b,
            Err(Failure::Denied) if lane == Lane::Independent => {
                sources::note(label, "该线路拒绝访问，停止本线路请求");
                issue = Issue::Restricted;
                return Ok(None);
            }
            Err(Failure::Denied) => {
                neutral = true;
                return Err("播放权限受限或请求过于频繁".into());
            }
            Err(Failure::Transient) => {
                sources::note(label, "传输中断，继续尝试其他来源");
                error = Some("音频传输中断".to_string());
                return Ok(None);
            }
            Err(Failure::Invalid(e)) => {
                sources::note(label, &e);
                error = Some(e);
                return Ok(None);
            }
        };
        sources::note(
            label,
            &format!("接收完成 · {} ms", transfer_start.elapsed().as_millis()),
        );
        let expected = if song.duration_secs > 0 {
            song.duration_secs
        } else {
            s.duration_secs
        };
        let (bytes, ext) = match stream::validate(bytes, expected, work) {
            Ok(v) => v,
            Err(e) => {
                sources::note(label, &e);
                if e.starts_with("仅收到短片段") || e.starts_with("音频时长不符") {
                    if mismatch.is_none() || e.starts_with("仅收到短片段") {
                        mismatch = Some(e)
                    }
                } else {
                    error = Some(e)
                }
                return Ok(None);
            }
        };
        if work.is_some_and(|w| w.flac_only) && ext != "flac" {
            sources::note(label, "音质不符，继续寻找 FLAC 原文件");
            error = Some("未提供 FLAC 原文件".to_string());
            return Ok(None);
        }
        if let Some(g) = permit.as_mut() {
            **g = true;
        }
        let mut source = s.clone();
        source.cover_url = None;
        let v = Verified {
            downloadable: a.downloadable,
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
            let message = error.unwrap_or_else(|| issue.message());
            if matches!(issue, Issue::Restricted | Issue::Storage) {
                Problem(Outcome::Neutral, message)
            } else {
                Problem::failed(message)
            }
        }
    })
}
fn checked_download(song: &Song, q: Quality) -> Option<Vec<u8>> {
    let dir = storage::cache_dir();
    let key = stem(song, q);
    let record = dir.with_file_name("verified").join(format!("{key}.json"));
    let v = lookup(&record, song, q)?;
    if !v.downloadable
        || !Lane::Full.permits(v.source.platform, v.route, true)
        || (q == Quality::Flac && v.ext != "flac")
    {
        return None;
    }
    let p = dir.join(format!("{key}.{}", v.ext));
    if fs::metadata(&p).ok()?.len() > MAX {
        return None;
    }
    let b = fs::read(p).ok()?;
    if fingerprint(&b) != v.digest {
        return None;
    }
    inspect(b, song.duration_secs)
        .ok()
        .filter(|(_, ext)| q != Quality::Flac || *ext == "flac")
        .map(|(data, _)| data)
}
pub(crate) fn online_download(
    song: &Song,
    q: Quality,
    progress: impl FnMut(u64),
) -> Result<Vec<u8>, String> {
    if song.platform == Platform::Local {
        return Err("本地曲目不使用在线加速".into());
    }
    let (mut plan, manual) = sources::plan(song);
    // No private libraries in the public download scheduler.
    plan.retain(|&i| {
        i == 0 || (i == sources::CROSS && q != Quality::Flac) || sources::public_index(i).is_some()
    });
    let song = song.clone();
    sources::download(&plan, manual, q == Quality::Flac, progress, move |i, w| {
        if i == 0 || i == sources::CROSS {
            if let Some(bytes) = checked_download(&song, q) {
                let mut lock = w.acquire().ok_or_else(sources::Problem::cancelled)?;
                *lock = true;
                sources::note("下载", "使用本机同音质已校验的副本");
                return Ok(bytes);
            }
            obtain(i, &song, q, None, Some(w)).map(|(data, _, _)| data)
        } else {
            public_audio::audio(
                sources::public_index(i).ok_or_else(sources::Problem::missing)?,
                &song,
                w,
            )
            .map(|(data, _)| data)
        }
    })
}
#[allow(dead_code)]
pub fn download_source(song: &Song, q: Quality, path: &Path) -> Result<(), String> {
    let data = online_download(song, q, |_| {})?;
    fs::write(path, data).map_err(|_| "空间不足".into())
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
#[path = "community.rs"]
pub(crate) mod community;
#[path = "libraries.rs"]
pub(crate) mod libraries;
#[path = "peer.rs"]
pub(crate) mod peer;
#[path = "prewarm.rs"]
pub(crate) mod prewarm;
#[path = "public_audio.rs"]
mod public_audio;
#[path = "public_mesh.rs"]
pub(crate) mod public_mesh;
#[path = "sources.rs"]
pub(crate) mod sources;
#[path = "stream.rs"]
pub(crate) mod stream;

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
        if let Some(id) = song.id.strip_prefix("peer://") {
            return peer::playback(id, generation);
        }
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
                || (aggregate_paused()
                    && (song.platform != Platform::Netease
                        || super::xinghai::GD_STATE
                            .lock()
                            .is_ok_and(|g| g.blocked(Instant::now()).is_some()))))
        {
            return Ok(hit.clone());
        }
        // Do not disclose a song to further remote sources when a local copy can take over.
        plan.truncate(1);
    }
    let track = song.clone();
    let result = sources::race(&plan, generation, manual, move |id, work| {
        if id == 0 || id == sources::CROSS {
            let (bytes, verified, via) = obtain(id, &track, q, preferred.as_ref(), Some(work))?;
            let ext = verified.ext.clone();
            Ok((bytes, ext, Some(verified), via))
        } else {
            let (bytes, ext) = if let Some(index) = sources::public_index(id) {
                public_audio::audio(index, &track, work)?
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
            stream::reject(generation);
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
    let target = if verified.is_some() {
        dir.join(format!("{key}.{ext}"))
    } else {
        dir.join(format!("{}~source{id}.{ext}", song.cache_stem()))
    };
    atomic(&target, &bytes).map_err(|_| {
        stream::reject(generation);
        "写入音频缓存失败"
    })?;
    stream::commit(generation, &target);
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
            kugou: None,
            cover_url: None,
        }
    }
    #[test]
    fn slow_catalog_match_does_not_hold_up_other_metadata() {
        use std::sync::{mpsc, Mutex};
        let (tx, rx) = mpsc::channel::<()>();
        let wait = Mutex::new(rx);
        let sample = Instant::now();
        let hit = cross_lookup(
            [Platform::Kuwo, Platform::Netease],
            &|| true,
            move |dest| {
                if dest == Platform::Kuwo {
                    let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(3));
                }
                let mut s = song();
                s.platform = dest;
                Some(s)
            },
            |s| Ok(Some(s.platform)),
        )
        .unwrap();
        let elapsed = sample.elapsed();
        let _ = tx.send(());
        assert_eq!(hit, Some(Platform::Netease));
        assert!(elapsed >= Duration::from_millis(400));
        eprintln!(
            "independent second catalogue matched in {}ms",
            elapsed.as_millis()
        );
    }
    #[test]
    fn fast_match_does_not_search_twice_or_ignore_cancellation() {
        use std::sync::Arc;
        let calls = Arc::new(AtomicU64::new(0));
        for live in [false, true] {
            let count = calls.clone();
            let result = cross_lookup(
                [Platform::Kuwo, Platform::Netease],
                &|| live,
                move |_| {
                    count.fetch_add(1, Ordering::Relaxed);
                    Some(song())
                },
                |_| Ok(Some(true)),
            );
            assert_eq!(result.is_ok(), live);
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1);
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
            downloadable: true,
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
    fn distinguish_preview_and_other_recordings() {
        let preview = inspect(wav(11), 269).unwrap_err();
        assert!(preview.starts_with("仅收到短片段"));
        assert!(preview.contains("11.00") && preview.contains("269"));
        assert!(inspect(wav(35), 43)
            .unwrap_err()
            .starts_with("音频时长不符"));
        assert!(inspect(wav(11), 11).is_ok());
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
            downloadable: true,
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
        let result = routes(&s, Lane::Full, false, Some(&loaded), &|| true, |_, r| {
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
        let _ = retry::<Vec<u8>>(Instant::now(), || {
            n += 1;
            Err(Failure::Denied)
        });
        assert_eq!(n, 3);
    }
}

#[cfg(test)]
#[path = "xinghai_tests.rs"]
pub(crate) mod xinghai_tests;
