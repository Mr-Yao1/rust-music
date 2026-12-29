//! One speculative metadata request at a time. Never fetch media, hold a
//! transfer permit, or persist signed URLs in the background.
use super::*;
use std::sync::{LazyLock, Mutex};

const TTL: Duration = Duration::from_secs(90);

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
                && (!late || refreshed || now.duration_since(start) < Duration::from_secs(55))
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
        if song.platform == Platform::Local
            || song.id.is_empty()
            || song.unique_key() == queue[i].unique_key()
        {
            return;
        }
        submit(song.clone(), q, epoch);
    }
}
static REVISION: AtomicU64 = AtomicU64::new(0);
struct Entry {
    song: Song,
    quality: Quality,
    source: Song,
    audio: ResolvedAudio,
    at: Instant,
}
impl Entry {
    fn matches(&self, s: &Song, q: Quality, now: Instant) -> bool {
        self.quality == q
            && self.song == *s
            && now.duration_since(self.at) < TTL
            && valid_choice(s, &self.source)
    }
}
struct Job {
    song: Song,
    q: Quality,
    ticket: u64,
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
fn submit(song: Song, q: Quality, epoch: u64) {
    let mut slot = SLOT.lock().unwrap();
    if epoch != REVISION.load(Ordering::Acquire) {
        return;
    }
    slot.invalidate(true);
    slot.pending = Some(Job {
        song,
        q,
        ticket: slot.ticket,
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
    if !active() || !sources::warming() || sources::plan(song).0.first() != Some(&0) {
        return None;
    }
    let key = stem(song, q);
    let dir = storage::cache_dir();
    let record = dir.with_file_name("verified").join(format!("{key}.json"));
    let source = if let Some(v) = lookup(&record, song, q) {
        if v.route != Route::Primary || dir.join(format!("{key}.{}", v.ext)).is_file() {
            return None;
        }
        v.source
    } else {
        if !active() {
            return None;
        }
        candidate(
            song,
            if song.platform == Platform::Netease {
                Platform::Netease
            } else {
                Platform::Kuwo
            },
        )?
    };
    if !active() || !valid_choice(song, &source) {
        return None;
    }
    let mut pass = super::super::GatewayPass::new(active);
    pass.speculative = true;
    let audio = resolve(&API, &source, q, Route::Primary, &mut pass).ok()?;
    Some(Entry {
        song: song.clone(),
        quality: q,
        source,
        audio,
        at: Instant::now(),
    })
}

pub(super) fn consume(
    song: &Song,
    q: Quality,
    work: &sources::Work,
    media: &Client,
) -> Result<Option<(Vec<u8>, Verified, String)>, sources::Problem> {
    use sources::{Outcome, Problem};
    if !work.active() {
        return Err(Problem::cancelled());
    }
    let entry = SLOT.lock().unwrap().ready.take();
    let Some(e) = entry.filter(|e| e.matches(song, q, Instant::now())) else {
        return Ok(None);
    };
    let mut permit = work.acquire().ok_or_else(Problem::cancelled)?;
    let expected = if song.duration_secs == 0 {
        e.source.duration_secs
    } else {
        song.duration_secs
    };
    match receive(media, &e.audio).and_then(|b| inspect(b, expected).map_err(Failure::Invalid)) {
        Ok((bytes, ext)) => {
            *permit = true;
            let mut source = e.source;
            source.cover_url = None;
            let via = format!("{} · {} · {ext}", source.platform.short(), e.audio.via);
            let v = Verified {
                source,
                route: Route::Primary,
                quality: q,
                ext: ext.into(),
                digest: fingerprint(&bytes),
            };
            sources::note("下一首预热", "已复用解析结果，音频校验通过");
            Ok(Some((bytes, v, via)))
        }
        Err(Failure::Denied) => Err(Problem(
            Outcome::Neutral,
            "播放权限受限或请求过于频繁".into(),
        )),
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
            at,
            audio: ResolvedAudio {
                url: "http://127.0.0.1/unused".into(),
                via: "test".into(),
                format: "wav".into(),
            },
        }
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
            let result = consume(&song, q, &work, &client);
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
            assert!(matches!(consume(&song, q, &work, &client), Ok(None)));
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
        assert!(e.matches(&s, e.quality, now));
        assert!(!e.matches(&s, e.quality, now + TTL));
        assert!(!e.matches(&s, Quality::Q128k, now));
        s.duration_secs += 1;
        assert!(!e.matches(&s, e.quality, now));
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
