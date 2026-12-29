//! One speculative job. Optional short range requests only near the end of playback.
use super::*;
use std::sync::{LazyLock, Mutex};

const TTL: Duration = Duration::from_secs(90);

type Preferences = (Option<usize>, Option<usize>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Preparation {
    First,
    AddressOnly,
}

// Only the scheduler may start playback. A public catalogue ahead of the default
// resolver can miss, so prepare an address, never audio, for that fallback.
fn preparation(
    plan: &[usize],
    manual: bool,
    (pin, last): Preferences,
    local_copy: bool,
) -> Option<Preparation> {
    let index = plan.iter().position(|&id| id == 0)?;
    if pin.is_some_and(|id| id != 0) {
        return None;
    }
    if index == 0 {
        return Some(Preparation::First);
    }
    if manual
        || pin.is_some()
        || local_copy
        || last.is_some_and(|id| plan[..index].contains(&id))
        || plan[..index].iter().any(|&id| matches!(id, 4..=6))
    {
        return None;
    }
    Some(Preparation::AddressOnly)
}

fn queued_copy(song: &Song, queue: &[Song]) -> bool {
    queue.iter().any(|s| {
        s.platform == Platform::Local
            && s.duration_secs > 0
            && (song.duration_secs == 0 || song.duration_secs.abs_diff(s.duration_secs) <= 3)
            && score(song, s).is_some()
    })
}

#[derive(Default)]
pub struct Next {
    shuffle: Option<usize>,
    attempt: Option<(Quality, u64, Instant, bool)>,
}
impl Next {
    pub fn shuffled(&mut self, i: usize, len: usize) -> usize {
        if len < 2 {
            return 0;
        }
        if let Some(j) = self.shuffle.filter(|&j| j < len && j != i) {
            return j;
        }
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos() as usize;
        let j = (i + 1 + n % (len - 1)) % len;
        self.shuffle = Some(j);
        j
    }
    fn due(&mut self, q: Quality, epoch: u64, pos: u64, total: u64, now: Instant) -> bool {
        let left = total.saturating_sub(pos);
        if pos < 2 || (total > 0 && left < 3) {
            return false;
        }
        let late = total > 0 && left <= 30;
        if let Some((old, rev, start, refreshed)) = self.attempt {
            if old == q
                && rev == epoch
                && (!late || refreshed || now.duration_since(start) < Duration::from_secs(5))
            {
                return false;
            }
        }
        self.attempt = Some((q, epoch, now, late));
        true
    }
    pub fn tick(
        &mut self,
        queue: &[Song],
        i: usize,
        shuffle: bool,
        q: Quality,
        pos: u64,
        total: u64,
    ) {
        let len = queue.len();
        if len < 2 || i >= len {
            return;
        }
        let epoch = REVISION.load(Ordering::Acquire);
        if !self.due(q, epoch, pos, total, Instant::now()) || !sources::warming() {
            return;
        }
        let next = if shuffle {
            self.shuffled(i, len)
        } else {
            (i + 1) % len
        };
        let song = &queue[next];
        // Direct-only catalogues and local files must never reach the gateway.
        if !matches!(
            song.platform,
            Platform::Kuwo | Platform::Netease | Platform::QQ | Platform::Kugou | Platform::Migu
        ) || song.id.is_empty()
            || song.unique_key() == queue[i].unique_key()
        {
            return;
        }
        submit(
            song.clone(),
            q,
            epoch,
            total > 0 && total.saturating_sub(pos) <= 30,
            queued_copy(song, queue),
        );
    }
}
static REVISION: AtomicU64 = AtomicU64::new(0);
struct Entry {
    song: Song,
    quality: Quality,
    preferences: Preferences,
    source: Song,
    audio: ResolvedAudio,
    head: Option<stream::Head>,
    at: Instant,
}
impl Entry {
    fn matches(&self, s: &Song, q: Quality, now: Instant, preferences: Preferences) -> bool {
        self.preferences == preferences
            && self.quality == q
            && self.song == *s
            && now.duration_since(self.at) < TTL
            && valid_choice(s, &self.source)
    }
}
struct Job {
    song: Song,
    q: Quality,
    ticket: u64,
    late: bool,
    local_copy: bool,
}
#[derive(Default)]
struct Slot {
    running: bool,
    ticket: u64,
    pending: Option<Job>,
    ready: Option<Entry>,
}
impl Slot {
    fn invalidate(&mut self, discard: bool) {
        self.ticket = self.ticket.wrapping_add(1);
        self.pending = None;
        if discard {
            self.ready = None
        }
    }
    fn finish(&mut self, ticket: u64, result: Option<Entry>) {
        if self.ticket == ticket {
            self.ready = result;
        }
    }
}
static SLOT: LazyLock<Mutex<Slot>> = LazyLock::new(Default::default);
pub fn cancel() {
    let mut slot = SLOT.lock().unwrap();
    REVISION.fetch_add(1, Ordering::Release);
    slot.invalidate(true);
}
pub(super) fn foreground() {
    SLOT.lock().unwrap().invalidate(false)
}
fn submit(song: Song, q: Quality, epoch: u64, late: bool, local_copy: bool) {
    let mut slot = SLOT.lock().unwrap();
    if epoch != REVISION.load(Ordering::Acquire) {
        return;
    }
    slot.invalidate(!late);
    slot.pending = Some(Job {
        song,
        q,
        ticket: slot.ticket,
        late,
        local_copy,
    });
    if slot.running {
        return;
    }
    slot.running = true;
    if std::thread::Builder::new()
        .name("next-metadata".into())
        .spawn(worker)
        .is_err()
    {
        slot.running = false;
        slot.pending = None;
    }
}
fn worker() {
    loop {
        let job = {
            let mut slot = SLOT.lock().unwrap();
            let Some(job) = slot.pending.take() else {
                slot.running = false;
                return;
            };
            job
        };
        let active = || SLOT.lock().unwrap().ticket == job.ticket;
        let result = prepare(&job, &active);
        SLOT.lock().unwrap().finish(job.ticket, result);
    }
}
fn prepare(job: &Job, active: &dyn Fn() -> bool) -> Option<Entry> {
    let song = &job.song;
    let q = job.q;
    if !active() || !sources::warming() {
        return None;
    }
    let preferences = sources::preferences(song);
    let (plan, manual) = sources::plan(song);
    let mode = preparation(&plan, manual, preferences, job.local_copy)?;
    let key = stem(song, q);
    let dir = storage::cache_dir();
    let records = dir.with_file_name("verified");
    let record = records.join(format!("{key}.json"));
    let verified = lookup(&record, song, q);
    if let Some(v) = &verified {
        if v.route != Route::Primary || dir.join(format!("{key}.{}", v.ext)).is_file() {
            return None;
        }
    }
    if mode == Preparation::AddressOnly && alternative_cache(song, q, &dir, &records).is_some() {
        return None;
    }
    let cached = if job.late {
        let slot = SLOT.lock().ok()?;
        slot.ready
            .as_ref()
            .filter(|e| {
                e.matches(song, q, Instant::now(), preferences)
                    && e.at.elapsed() < Duration::from_secs(55)
            })
            .map(|e| (e.audio.clone(), e.at, e.source.clone()))
    } else {
        None
    };
    if !active() {
        return None;
    }
    let (audio, at, source) = if let Some(hit) = cached {
        hit
    } else {
        let source = if let Some(v) = verified {
            v.source
        } else {
            song.clone()
        };
        if !active() || !valid_choice(song, &source) {
            return None;
        }
        let mut pass = super::super::GatewayPass::new(active);
        pass.speculative = true;
        let audio = resolve(&API, &source, q, Route::Primary, &mut pass).ok()?;
        (audio, Instant::now(), source)
    };
    let head = if mode == Preparation::First
        && job.late
        && active()
        && sources::options().1
        && !stream::transferring()
        && sources::plan(song).0.first() == Some(&0)
    {
        match stream::prefetch(&API, &audio.url, active) {
            Ok(head) => head,
            Err(Failure::Denied) => return None,
            Err(_) => None,
        }
    } else {
        None
    };
    Some(Entry {
        head,
        song: song.clone(),
        quality: q,
        preferences,
        source,
        audio,
        at,
    })
}

pub(super) fn consume(
    song: &Song,
    q: Quality,
    work: &sources::Work,
    media: &Client,
) -> Result<Option<(Vec<u8>, Verified, String)>, sources::Problem> {
    consume_with(song, q, work, media, || sources::preferences(song))
}

// Explicit source changes invalidate the slot. Check the song's winner too,
// but let the scheduler demote a failed catalogue without losing the address.
fn consume_with(
    song: &Song,
    q: Quality,
    work: &sources::Work,
    media: &Client,
    preferences: impl FnOnce() -> Preferences,
) -> Result<Option<(Vec<u8>, Verified, String)>, sources::Problem> {
    use sources::{Outcome, Problem};
    if !work.active() {
        return Err(Problem::cancelled());
    }
    let entry = SLOT.lock().unwrap().ready.take();
    let Some(e) = entry.filter(|e| e.matches(song, q, Instant::now(), preferences())) else {
        return Ok(None);
    };
    let expected = if song.duration_secs == 0 {
        e.source.duration_secs
    } else {
        song.duration_secs
    };
    let data = match e.head {
        Some(head) => stream::continue_from(media, &e.audio, head, expected, work),
        None => receive(media, &e.audio, expected, Some(work)),
    };
    match data.and_then(|(b, permit)| {
        stream::validate(b, expected, Some(work))
            .map(|r| (r, permit))
            .map_err(Failure::Invalid)
    }) {
        Ok(((bytes, ext), Some(mut permit))) => {
            *permit = true;
            let mut source = e.source;
            source.cover_url = None;
            let via = format!("{} · {} · {ext}", source.platform.short(), e.audio.via);
            let v = Verified {
                downloadable: e.audio.downloadable,
                source,
                route: Route::Primary,
                quality: q,
                ext: ext.into(),
                digest: fingerprint(&bytes),
            };
            sources::note("下一首预热", "已复用解析结果，音频校验通过");
            Ok(Some((bytes, v, via)))
        }
        Ok((_, None)) => Err(Problem::cancelled()),
        Err(Failure::Denied) => Err(Problem(
            Outcome::Neutral,
            "播放权限受限或请求过于频繁".into(),
        )),
        Err(_) if !work.active() => Err(Problem::cancelled()),
        Err(_) => {
            sources::note("下一首预热", "预热结果不可用，重新解析");
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(at: Instant) -> Entry {
        let song = super::super::tests::song();
        Entry {
            source: song.clone(),
            song,
            quality: Quality::Q320k,
            preferences: (None, None),
            at,
            head: None,
            audio: ResolvedAudio {
                downloadable: true,
                url: "http://127.0.0.1/unused".into(),
                via: "test".into(),
                format: "wav".into(),
            },
        }
    }
    #[test]
    fn public_catalogues_ahead_allow_only_an_address() {
        for plan in [&[1, 0, 2, 3, 4, 5, 6][..], &[8, 7, 3, 2, 1, 0]] {
            assert_eq!(
                preparation(plan, false, (None, None), false),
                Some(Preparation::AddressOnly)
            );
            assert_eq!(preparation(plan, true, (Some(1), None), false), None);
            assert_eq!(preparation(plan, false, (None, Some(1)), false), None);
            assert_eq!(preparation(plan, false, (None, None), true), None);
        }
        for plan in [&[][..], &[1, 2, 3], &[4, 1, 0], &[1, 5, 0], &[6, 0]] {
            assert_eq!(preparation(plan, false, (None, None), false), None);
        }
    }
    #[test]
    fn explicit_default_keeps_buffering_but_an_unavailable_pin_stays_private() {
        let plan = &[0, 1, 3];
        assert_eq!(
            preparation(plan, true, (Some(0), Some(1)), false),
            Some(Preparation::First)
        );
        assert_eq!(
            preparation(plan, false, (None, Some(0)), false),
            Some(Preparation::First)
        );
        assert_eq!(preparation(plan, false, (Some(2), None), false), None);
    }
    #[test]
    fn local_copy_requires_the_same_recording() {
        let song = super::super::tests::song();
        let mut local = song.clone();
        assert!(!queued_copy(&song, std::slice::from_ref(&local)));
        local.platform = Platform::Local;
        assert!(queued_copy(&song, std::slice::from_ref(&local)));
        local.duration_secs += 10;
        assert!(!queued_copy(&song, std::slice::from_ref(&local)));
        local.duration_secs = song.duration_secs;
        local.title.push_str(" (Live)");
        assert!(!queued_copy(&song, &[local]));
    }
    #[test]
    fn warm_only_twice_and_only_while_progressing() {
        let mut p = Next::default();
        let now = Instant::now();
        let q = Quality::Q320k;
        assert!(!p.due(q, 1, 1, 210, now));
        assert!(p.due(q, 1, 2, 210, now));
        assert!(!p.due(q, 1, 90, 210, now + Duration::from_secs(88)));
        assert!(p.due(q, 1, 180, 210, now + Duration::from_secs(178)));
        assert!(!p.due(q, 1, 200, 210, now + Duration::from_secs(300)));
        assert!(p.due(q, 2, 201, 210, now + Duration::from_secs(301)));
    }
    #[test]
    fn foreground_consumes_once_and_validates_before_committing() {
        use std::io::{Read, Write};
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        for status in [200, 404, 403] {
            let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let mut e = entry(Instant::now());
            e.audio.url = format!("http://{}/silent.wav", socket.local_addr().unwrap());
            e.song.duration_secs = 6;
            e.source.duration_secs = 6;
            let song = e.song.clone();
            let q = e.quality;
            SLOT.lock().unwrap().ready = Some(e);
            let server = std::thread::spawn(move || {
                let (mut stream, _) = socket.accept().unwrap();
                let mut buf = [0; 1024];
                let count = stream.read(&mut buf).unwrap();
                assert!(buf[..count].starts_with(b"GET /silent.wav "));
                let data = if status == 200 {
                    super::super::tests::wav(6)
                } else {
                    vec![]
                };
                write!(
                    stream,
                    "HTTP/1.1 {status} test\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    data.len()
                )
                .unwrap();
                stream.write_all(&data).unwrap();
            });
            let work = sources::tests::work();
            let result = consume_with(&song, q, &work, &client, || (None, None));
            match status {
                200 => {
                    let Ok(Some((data, verified, _))) = result else {
                        panic!("ready address not consumed")
                    };
                    assert_eq!(verified.digest, fingerprint(&data));
                    assert!(work.acquire().is_none());
                }
                404 => {
                    assert!(matches!(result, Ok(None)));
                    assert!(work.acquire().is_some());
                }
                _ => assert!(matches!(
                    result,
                    Err(sources::Problem(sources::Outcome::Neutral, _))
                )),
            }
            assert!(matches!(
                consume_with(&song, q, &work, &client, || (None, None)),
                Ok(None)
            ));
            server.join().unwrap();
        }
    }
    #[test]
    fn shuffle_uses_same_choice() {
        for i in 0..48 {
            let mut p = Next::default();
            let first = p.shuffled(i, 48);
            assert_ne!(first, i);
            assert_eq!(first, p.shuffled(i, 48));
        }
    }
    #[test]
    fn expired_or_changed_metadata_is_rejected() {
        let now = Instant::now();
        let e = entry(now);
        let mut s = e.song.clone();
        assert!(e.matches(&s, e.quality, now, e.preferences));
        assert!(!e.matches(&s, e.quality, now, (None, Some(1))));
        assert!(!e.matches(&s, e.quality, now, (Some(0), None)));
        assert!(!e.matches(&s, e.quality, now + TTL, e.preferences));
        assert!(!e.matches(&s, Quality::Q128k, now, e.preferences));
        s.duration_secs += 1;
        assert!(!e.matches(&s, e.quality, now, e.preferences));
    }
    #[test]
    fn late_results_cannot_replace_current_selection() {
        let mut slot = Slot::default();
        slot.invalidate(false);
        slot.finish(0, Some(entry(Instant::now())));
        assert!(slot.ready.is_none());
        slot.finish(1, Some(entry(Instant::now())));
        slot.invalidate(false);
        assert!(slot.ready.is_some());
        slot.invalidate(true);
        assert!(slot.ready.is_none());
    }
}
