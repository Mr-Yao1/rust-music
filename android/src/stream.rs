//! One foreground stream. Never hand decoders a remote URL, credentials or a partially
//! written cache file. A stream ID identifies a particular attempt, not just a song.
use super::*;
use reqwest::blocking::Response;
use reqwest::header::{ACCEPT_ENCODING, CONTENT_RANGE, ETAG, IF_RANGE, RANGE};
use std::{
    io::{self, Seek, SeekFrom},
    sync::{Arc, Condvar, Mutex},
};
static CURRENT: Mutex<Option<Arc<Pipe>>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(1);
const HEAD: usize = 256 * 1024;
const MAX_LIVE: u64 = 64 * 1024 * 1024;
struct State {
    data: Vec<u8>,
    file: Option<fs::File>,
    aborted: bool,
}
struct Pipe {
    id: u64,
    started: Instant,
    g: u64,
    len: u64,
    ext: &'static str,
    state: Mutex<State>,
    changed: Condvar,
}
impl Pipe {
    fn new(g: u64, len: u64, ext: &'static str, data: &[u8]) -> Self {
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            started: Instant::now(),
            g,
            len,
            ext,
            state: Mutex::new(State {
                data: data.to_vec(),
                file: None,
                aborted: false,
            }),
            changed: Condvar::new(),
        }
    }
    fn append(&self, block: &[u8]) {
        let mut s = self.state.lock().unwrap();
        if !s.aborted {
            s.data.extend_from_slice(block);
            self.changed.notify_all()
        }
    }
    fn abort(&self) {
        let mut s = self.state.lock().unwrap();
        s.aborted = true;
        s.data = Vec::new();
        self.changed.notify_all()
    }
    fn read_at(&self, pos: u64, out: &mut [u8], wait: bool) -> io::Result<usize> {
        if pos >= self.len || out.is_empty() {
            return Ok(0);
        }
        let mut s = self.state.lock().unwrap();
        loop {
            if s.aborted {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            if let Some(f) = s.file.as_mut() {
                f.seek(SeekFrom::Start(pos))?;
                return f.read(out);
            }
            if let Some(mut available) = s.data.get(pos as usize..).filter(|b| !b.is_empty()) {
                return available.read(out);
            }
            if !wait {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let (next, status) = self
                .changed
                .wait_timeout(s, Duration::from_secs(10))
                .unwrap();
            if status.timed_out() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            s = next;
        }
    }
}
pub fn reset() {
    if let Some(p) = CURRENT.lock().unwrap().take() {
        p.abort()
    }
}
pub(super) fn reject(g: u64) {
    let mut current = CURRENT.lock().unwrap();
    if current.as_ref().is_some_and(|p| p.g == g) {
        current.take().unwrap().abort()
    }
}
pub(super) fn commit(g: u64, path: &Path) {
    if let Some(p) = CURRENT.lock().unwrap().as_ref().filter(|p| p.g == g) {
        if let Ok(f) = fs::File::open(path) {
            let mut s = p.state.lock().unwrap();
            s.file = Some(f);
            s.data = Vec::new();
            p.changed.notify_all()
        }
    }
}
pub(super) fn transferring() -> bool {
    CURRENT
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|p| p.state.lock().unwrap().file.is_none())
}
pub(super) fn ready_time(g: u64) -> Option<Instant> {
    CURRENT
        .lock()
        .unwrap()
        .as_ref()
        .filter(|p| p.g == g)
        .map(|p| p.started)
}
pub fn id(g: u64) -> u64 {
    CURRENT
        .lock()
        .unwrap()
        .as_ref()
        .filter(|p| p.g == g)
        .map_or(0, |p| p.id)
}
#[allow(dead_code)]
pub fn info(g: u64) -> serde_json::Value {
    let stream = CURRENT.lock().unwrap();
    match stream.as_ref().filter(|p| p.g == g) {
        Some(p) => serde_json::json!({"id":p.id,"len":p.len,"ext":p.ext}),
        None => serde_json::json!({"id":0}),
    }
}
#[allow(dead_code)]
pub fn read_at(id: u64, pos: u64, out: &mut [u8], wait: bool) -> io::Result<usize> {
    let pipe = CURRENT
        .lock()
        .unwrap()
        .as_ref()
        .filter(|p| p.id == id)
        .cloned()
        .ok_or(io::ErrorKind::NotFound)?;
    pipe.read_at(pos, out, wait)
}
pub struct Reader {
    pipe: Arc<Pipe>,
    pos: u64,
}
pub fn open(id: u64) -> Option<Reader> {
    let pipe = CURRENT
        .lock()
        .unwrap()
        .as_ref()
        .filter(|p| p.id == id)?
        .clone();
    Some(Reader { pipe, pos: 0 })
}
impl Read for Reader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.pipe.read_at(self.pos, out, true)?;
        self.pos += n as u64;
        Ok(n)
    }
}
impl Seek for Reader {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let pos = match from {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.pipe.len.checked_add_signed(n),
            SeekFrom::Current(n) => self.pos.checked_add_signed(n),
        };
        self.pos = pos.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

// Pass the true length to Symphonia when probing a prefix (notably for CBR MP3).
struct Prefix(Cursor<Vec<u8>>, u64);
impl Read for Prefix {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.0.read(b)
    }
}
impl Seek for Prefix {
    fn seek(&mut self, p: SeekFrom) -> io::Result<u64> {
        self.0.seek(p)
    }
}
impl symphonia::core::io::MediaSource for Prefix {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.1)
    }
}
fn probe(b: &[u8], size: u64, expected: u64) -> Option<&'static str> {
    let ext = if b.starts_with(b"fLaC") {
        "flac"
    } else if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WAVE") {
        "wav"
    } else if b.starts_with(b"ID3")
        || b.first() == Some(&255) && b.get(1).is_some_and(|n| n & 0xe0 == 0xe0)
    {
        "mp3"
    } else {
        return None;
    };
    let mss = MediaSourceStream::new(
        Box::new(Prefix(Cursor::new(b.to_vec()), size)),
        Default::default(),
    );
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let mut stream = symphonia::default::get_probe()
        .format(&hint, mss, &Default::default(), &Default::default())
        .ok()?
        .format;
    let t = stream.default_track()?;
    let p = &t.codec_params;
    let duration = p.time_base?.calc_time(p.n_frames?);
    if expected == 0 || (duration.seconds as f64 + duration.frac - expected as f64).abs() > 3.5 {
        return None;
    }
    let mut d = symphonia::default::get_codecs()
        .make(p, &Default::default())
        .ok()?;
    let mut secs = 0.;
    while secs < 0.25 {
        let packet = stream.next_packet().ok()?;
        let frame = d.decode(&packet).ok()?;
        if !(8000..=384000).contains(&frame.spec().rate) || frame.frames() == 0 {
            return None;
        }
        secs += frame.frames() as f64 / frame.spec().rate as f64;
    }
    Some(ext)
}

// Peer transfers are out of order on disk. Only the coordinator may publish
// authenticated consecutive pieces, withholding the tail until final inspection.
pub(super) struct PeerPreview(Arc<Pipe>);
impl PeerPreview {
    pub fn start(g: u64, len: u64, seconds: u64, extension: &str, first: &[u8]) -> Option<Self> {
        if g == 0
            || !sources::current(g)
            || len > MAX_LIVE
            || seconds < 5
            || first.len() as u64 >= len
            || !sources::options().0
        {
            return None;
        }
        let ext = probe(first, len, seconds)?;
        if ext != extension {
            return None;
        }
        let p = Arc::new(Pipe::new(g, len, ext, first));
        let mut live = CURRENT.lock().unwrap();
        if !sources::current(g) {
            return None;
        }
        if let Some(old) = live.replace(p.clone()) {
            old.abort()
        }
        Some(Self(p))
    }
    pub fn prefix_of(&self, full: &[u8]) -> bool {
        full.starts_with(&self.0.state.lock().unwrap().data)
    }
    pub fn append(&self, chunk: &[u8]) {
        if sources::current(self.0.g) {
            self.0.append(chunk)
        }
    }
}

// Resolve redirects and collect a small prefix before claiming the one
// decoder/cache writer. A stalled server (including a 200 with no body) must
// not prevent the scheduler from starting another source. The guard returned
// with the bytes stays held through validation and winner selection.
pub(super) type Transfer<'w> = (Vec<u8>, Option<std::sync::MutexGuard<'w, bool>>);
pub(super) fn incoming(
    mut response: Response,
    size: Option<u64>,
    mut prefix: Vec<u8>,
    expected: u64,
    work: Option<&sources::Work>,
) -> Result<Transfer<'_>, Failure> {
    if size.is_some_and(|n| n > MAX || n < prefix.len() as u64) {
        return Err(Failure::Invalid("音频大小异常".into()));
    }
    let target = size.unwrap_or(MAX).min(32 * 1024) as usize;
    let mut block = [0; 8192];
    while prefix.len() < target {
        if work.is_some_and(|w| !w.active()) {
            return Err(Failure::Invalid("已切换歌曲".into()));
        }
        let left = (target - prefix.len()).min(block.len());
        let n = response
            .read(&mut block[..left])
            .map_err(|_| Failure::Transient)?;
        if n == 0 {
            if size.is_some() || prefix.is_empty() {
                return Err(Failure::Transient);
            }
            break;
        }
        prefix.extend_from_slice(&block[..n]);
    }
    let permit = match work {
        Some(w) => Some(
            w.acquire()
                .ok_or_else(|| Failure::Invalid("已切换歌曲".into()))?,
        ),
        None => None,
    };
    if let Some(w) = work {
        w.progress(prefix.len())
    }
    body(response, size, prefix, expected, work).map(|data| (data, permit))
}

// The transfer lock is held by the caller until full validation. Any failure
// revokes this attempt before the lock is released to a fallback.
pub(super) fn body(
    r: impl Read,
    size: Option<u64>,
    data: Vec<u8>,
    expected: u64,
    work: Option<&sources::Work>,
) -> Result<Vec<u8>, Failure> {
    if size.is_some_and(|n| n > MAX) {
        return Err(Failure::Invalid("文件超过 160 MB".into()));
    }
    let active = work.filter(|w| w.generation != 0);
    let enabled = active.is_some() && sources::options().0;
    collect(r, size, data, expected, work, enabled, |p| {
        let mut live = CURRENT.lock().unwrap();
        if !active.is_some_and(sources::Work::active) {
            return false;
        }
        if let Some(old) = live.replace(p) {
            old.abort()
        }
        true
    })
}
fn collect(
    mut r: impl Read,
    size: Option<u64>,
    mut data: Vec<u8>,
    expected: u64,
    active: Option<&sources::Work>,
    enabled: bool,
    mut publish: impl FnMut(Arc<Pipe>) -> bool,
) -> Result<Vec<u8>, Failure> {
    let mut threshold = if let (Some(_), Some(len)) = (active, size.filter(|n| *n <= MAX_LIVE)) {
        if expected >= 5 && enabled {
            (len / expected).clamp(48 * 1024, HEAD as u64) as usize
        } else {
            usize::MAX
        }
    } else {
        usize::MAX
    };
    let mut pipe: Option<Arc<Pipe>> = None;
    let mut buf = [0; 32768];
    loop {
        if active.is_some_and(|w| !w.active()) {
            if let Some(w) = active {
                reject(w.generation)
            }
            return Err(Failure::Invalid("已切换歌曲".into()));
        }
        if data.len() >= threshold && Some(data.len() as u64) != size {
            let len = size.unwrap();
            let w = active.unwrap();
            if let Some(ext) = probe(&data, len, expected) {
                let p = Arc::new(Pipe::new(w.generation, len, ext, &data));
                if !publish(p.clone()) {
                    return Err(Failure::Invalid("已切换歌曲".into()));
                }
                pipe = Some(p);
                sources::note("流式播放", "开头音频和时长校验通过，继续接收");
                threshold = usize::MAX;
            } else {
                threshold = if data.len() < HEAD {
                    (data.len() * 2).min(HEAD)
                } else {
                    usize::MAX
                };
            }
        }
        let n = match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => {
                if let Some(w) = active {
                    reject(w.generation)
                }
                return Err(Failure::Transient);
            }
        };
        if data.len() + n > MAX as usize || size.is_some_and(|len| data.len() + n > len as usize) {
            if let Some(w) = active {
                reject(w.generation)
            }
            return Err(Failure::Invalid("音频大小异常".into()));
        }
        data.extend_from_slice(&buf[..n]);
        if let Some(task) = active {
            task.progress(data.len())
        }
        if let Some(p) = &pipe {
            p.append(&buf[..n])
        }
    }
    if size.is_some_and(|len| data.len() as u64 != len) {
        if let Some(w) = active {
            reject(w.generation)
        }
        return Err(Failure::Transient);
    }
    Ok(data)
}
pub(super) fn validate(
    data: Vec<u8>,
    expected: u64,
    w: Option<&sources::Work>,
) -> Result<(Vec<u8>, &'static str), String> {
    inspect(data, expected).inspect_err(|_| {
        if let Some(w) = w {
            reject(w.generation)
        }
    })
}

// Only splice ranges for the same representation, confirmed by a strong ETag.
pub(super) struct Head {
    bytes: Vec<u8>,
    etag: reqwest::header::HeaderValue,
    total: u64,
}
fn range(r: &Response) -> Option<(u64, u64, u64)> {
    let (span, total) = r
        .headers()
        .get(CONTENT_RANGE)?
        .to_str()
        .ok()?
        .strip_prefix("bytes ")?
        .split_once('/')?;
    let (a, b) = span.split_once('-')?;
    Some((a.parse().ok()?, b.parse().ok()?, total.parse().ok()?))
}
pub(super) fn prefetch(
    c: &Client,
    url: &str,
    active: &dyn Fn() -> bool,
) -> Result<Option<Head>, Failure> {
    let r = c
        .get(url)
        .header(RANGE, format!("bytes=0-{}", HEAD - 1))
        .header(ACCEPT_ENCODING, "identity")
        .timeout(Duration::from_secs(7))
        .send()
        .map_err(|_| Failure::Transient)?;
    if matches!(r.status().as_u16(), 401 | 403 | 429) {
        return Err(Failure::Denied);
    }
    if r.status().as_u16() != 206 {
        return Ok(None);
    }
    let Some((0, end, total)) = range(&r) else {
        return Ok(None);
    };
    let Some(etag) = r
        .headers()
        .get(ETAG)
        .filter(|v| v.as_bytes().starts_with(b"\"") && v.as_bytes().ends_with(b"\""))
        .cloned()
    else {
        return Ok(None);
    };
    if end != HEAD as u64 - 1 || total <= HEAD as u64 || total > MAX {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(HEAD);
    if r.content_length().is_some_and(|n| n != HEAD as u64) {
        return Ok(None);
    }
    let mut r = r.take(HEAD as u64);
    let mut buf = [0; 16384];
    while active() && bytes.len() < HEAD {
        let n = r.read(&mut buf).map_err(|_| Failure::Transient)?;
        if n == 0 {
            return Ok(None);
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    Ok((bytes.len() == HEAD).then_some(Head { bytes, etag, total }))
}
pub(super) fn continue_from<'w>(
    c: &Client,
    a: &ResolvedAudio,
    head: Head,
    expected: u64,
    w: &'w sources::Work,
) -> Result<Transfer<'w>, Failure> {
    let response = c
        .get(&a.url)
        .header(RANGE, format!("bytes={}-", head.bytes.len()))
        .header(IF_RANGE, head.etag.clone())
        .header(ACCEPT_ENCODING, "identity")
        .send()
        .map_err(|_| Failure::Transient)?;
    match response.status().as_u16() {
        401 | 403 | 429 => Err(Failure::Denied),
        206 if range(&response) == Some((head.bytes.len() as u64, head.total - 1, head.total))
            && response.headers().get(ETAG) == Some(&head.etag) =>
        {
            sources::note("提前缓冲", "已复用下一首文件开头");
            incoming(response, Some(head.total), head.bytes, expected, Some(w))
        }
        200 => {
            let size = response.content_length();
            incoming(response, size, vec![], expected, Some(w))
        }
        _ => Err(Failure::Transient),
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::wav;
    use super::*;
    use std::{io::Write, net::TcpListener, sync::mpsc, thread};
    fn local() -> Client {
        Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(4))
            .build()
            .unwrap()
    }
    #[test]
    fn first_frames_before_last_byte_and_seek() {
        let payload = wav(24);
        let size = payload.len() as u64;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/fixture.wav", listener.local_addr().unwrap());
        let (go, wait) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut request = [0; 2048];
            assert!(conn.read(&mut request).unwrap() > 0);
            write!(
                conn,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {size}\r\n\r\n"
            )
            .unwrap();
            conn.write_all(&payload[..131072]).unwrap();
            conn.flush().unwrap();
            wait.recv_timeout(Duration::from_secs(3))
                .expect("reader waited for the complete file");
            conn.write_all(&payload[131072..]).unwrap();
        });
        let (publish, receive) = mpsc::channel();
        let start = Instant::now();
        let consumer = thread::spawn(move || {
            let r = local().get(url).send().unwrap();
            let work = sources::tests::work();
            let b = collect(r, Some(size), vec![], 24, Some(&work), true, |p| {
                publish.send(p).is_ok()
            })
            .ok()
            .unwrap();
            assert!(inspect(b, 24).is_ok())
        });
        let pipe = receive.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(pipe.state.lock().unwrap().data.len() < size as usize);
        let mut reader = Reader {
            pipe: pipe.clone(),
            pos: 0,
        };
        let mut header = [0; 12];
        reader.read_exact(&mut header).unwrap();
        assert_eq!(&header[..4], b"RIFF");
        assert_eq!(
            pipe.read_at(size - 1, &mut [0; 1], false)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        let early = start.elapsed();
        thread::sleep(Duration::from_millis(220));
        go.send(()).unwrap();
        reader.seek(SeekFrom::End(-8)).unwrap();
        let mut tail = [1; 8];
        reader.read_exact(&mut tail).unwrap();
        assert_eq!(tail, [0; 8]);
        assert_eq!(reader.read(&mut tail).unwrap(), 0);
        server.join().unwrap();
        consumer.join().unwrap();
        eprintln!(
            "silent WAV header readable at {}ms, EOF and verified at {}ms",
            early.as_millis(),
            start.elapsed().as_millis()
        );
    }
    #[test]
    fn abort_wakes_blocked_reader() {
        let pipe = Arc::new(Pipe::new(7, 1024, "wav", b"RIFF"));
        let clone = pipe.clone();
        let t = thread::spawn(move || clone.read_at(100, &mut [0; 1], true));
        pipe.abort();
        assert_eq!(
            t.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::ConnectionAborted
        );
        assert_eq!(
            pipe.read_at(0, &mut [0; 1], false).unwrap_err().kind(),
            io::ErrorKind::ConnectionAborted
        )
    }
    #[test]
    fn rejects_preview_unknown_time_and_short_transfer() {
        let data = wav(16);
        assert_eq!(probe(&data[..65536], data.len() as u64, 270), None);
        assert_eq!(probe(&data[..65536], data.len() as u64, 0), None);
        assert_eq!(probe(b"{\"status\":\"denied\"}", 900000, 30), None);
        let work = sources::tests::work();
        assert!(matches!(
            collect(
                &data[..1000],
                Some(data.len() as u64),
                vec![],
                16,
                Some(&work),
                true,
                |_| panic!()
            ),
            Err(Failure::Transient)
        ));
        assert!(collect(&data[..], None, vec![], 16, Some(&work), true, |_| panic!()).is_ok());
        assert!(collect(
            &data[..],
            Some(data.len() as u64),
            vec![],
            16,
            Some(&work),
            false,
            |_| panic!()
        )
        .is_ok());
    }
    fn range_server(mode: u8) -> (ResolvedAudio, thread::JoinHandle<()>) {
        let data = wav(20);
        let total = data.len();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/silent.wav", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for part in 0..2 {
                let (mut conn, _) = listener.accept().unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut bytes = [0; 4096];
                let mut count = 0;
                while !bytes[..count].ends_with(b"\r\n\r\n") {
                    let n = conn.read(&mut bytes[count..]).unwrap();
                    assert!(n > 0);
                    count += n;
                }
                let request = String::from_utf8_lossy(&bytes[..count]).to_ascii_lowercase();
                if part == 0 {
                    assert!(request.contains("range: bytes=0-262143"));
                    write!(conn,"HTTP/1.1 206 OK\r\nContent-Range: bytes 0-262143/{total}\r\nContent-Length: {HEAD}\r\nETag: \"test-a\"\r\nConnection: close\r\n\r\n").unwrap();
                    conn.write_all(&data[..HEAD]).unwrap();
                } else {
                    assert!(request.contains("range: bytes=262144-"));
                    assert!(request.contains("if-range: \"test-a\""));
                    if mode == 2 {
                        write!(
                            conn,
                            "HTTP/1.1 403 Denied\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                        .unwrap();
                    } else {
                        let tag = if mode == 0 { "test-a" } else { "test-b" };
                        write!(conn,"HTTP/1.1 206 OK\r\nContent-Range: bytes {HEAD}-{}/{total}\r\nContent-Length: {}\r\nETag: \"{tag}\"\r\nConnection: close\r\n\r\n",total-1,total-HEAD).unwrap();
                        let _ = conn.write_all(&data[HEAD..]);
                    }
                }
            }
        });
        (
            ResolvedAudio {
                downloadable: true,
                url,
                via: "test".into(),
                format: "wav".into(),
            },
            server,
        )
    }
    #[test]
    fn range_reuse_requires_matching_object() {
        let client = local();
        for mode in 0..3 {
            let (audio, server) = range_server(mode);
            let head = prefetch(&client, &audio.url, &|| true)
                .ok()
                .flatten()
                .unwrap();
            let work = sources::tests::work();
            let resumed = continue_from(&client, &audio, head, 20, &work);
            match mode {
                0 => assert_eq!(resumed.ok().unwrap().0, wav(20)),
                1 => assert!(matches!(resumed, Err(Failure::Transient))),
                _ => assert!(matches!(resumed, Err(Failure::Denied))),
            }
            server.join().unwrap();
        }
    }
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn silent_reader() -> Reader {
    let data = super::tests::wav(8);
    Reader {
        pipe: Arc::new(Pipe::new(0, data.len() as u64, "wav", &data)),
        pos: 0,
    }
}

#[test]
fn recognizes_constant_bitrate_silence_without_xing() {
    // MPEG-1 Layer III 128 kbit/s at 32 kHz, no reservoir or nonzero samples.
    let mut frame = [0u8; 576];
    frame[..4].copy_from_slice(&[0xff, 0xfb, 0x98, 0x04]);
    let data = frame.repeat(167);
    assert_eq!(probe(&data[..65536], data.len() as u64, 6), Some("mp3"));
    assert_eq!(probe(&data[..65536], data.len() as u64, 60), None);
    assert!(inspect(data, 6).is_ok());
}
#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn check_mp3_fixture(data: &[u8], duration: u64) {
    assert_eq!(
        probe(&data[..65536], data.len() as u64, duration),
        Some("mp3")
    );
    assert_eq!(
        probe(&data[..65536], data.len() as u64, duration + 30),
        None
    );
    assert!(inspect(data.to_vec(), duration).is_ok());
}
