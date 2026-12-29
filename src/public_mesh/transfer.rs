//! Keep no more than one active swarm per client. Other concurrent downloads
//! use their normal source. A stalled public node must not hold the audio lock.
use super::*;
use std::sync::mpsc::RecvTimeoutError;
const ASK: Duration = Duration::from_millis(125);
const STALL: Duration = Duration::from_secs(3);
const PIPE: usize = 4;
enum Event {
    Block {
        peer: u64,
        index: u32,
        ok: bool,
        bytes: Vec<u8>,
    },
    Origin(Option<Vec<u8>>),
    Https(Vec<u8>),
}
pub(super) struct Flight {
    ticket: u64,
    events: SyncSender<Event>,
}
struct Guard<'a> {
    m: &'a Mesh,
    stop: Arc<AtomicBool>,
}
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        *self.m.flight.lock().unwrap() = None;
    }
}
struct Sender {
    tx: SyncSender<wire::Out>,
    pending: BTreeMap<u32, Instant>,
    ready: bool,
}
impl Sender {
    fn request(&mut self, ticket: u64, key: Id, index: u32) -> bool {
        if self
            .tx
            .try_send(wire::Out::Request(ticket, key, index))
            .is_err()
        {
            return false;
        }
        self.pending.insert(index, Instant::now());
        true
    }
    fn fill(&mut self, queue: &mut VecDeque<u32>, ticket: u64, key: Id) -> bool {
        if self.pending.values().any(|t| t.elapsed() > STALL) {
            return false;
        }
        while self.ready && self.pending.len() < PIPE {
            let Some(i) = queue.pop_front() else { break };
            if !self.request(ticket, key, i) {
                queue.push_front(i);
                return false;
            }
        }
        true
    }
}
impl Mesh {
    pub(super) fn reply(
        &self,
        peer: u64,
        ticket: u64,
        index: u32,
        ok: bool,
        bytes: &[u8],
    ) -> Result<()> {
        if !bytes.is_empty() {
            self.traffic
                .down
                .fetch_add(bytes.len() as u64, Ordering::Relaxed);
        }
        let f = self.flight.lock().unwrap();
        let Some(f) = f.as_ref().filter(|f| f.ticket == ticket) else {
            return Ok(());
        };
        f.events
            .try_send(Event::Block {
                peer,
                index,
                ok,
                bytes: bytes.to_owned(),
            })
            .map_err(|_| ())
    }
    pub(super) fn fetch(
        &self,
        origin: &Origin,
        job: &Work,
        seconds: u64,
        direct: impl FnOnce() -> Option<Vec<u8>>,
        race: impl FnOnce(Arc<AtomicBool>, &mut dyn FnMut(&[u8])) -> Option<Vec<u8>> + Send + 'static,
    ) -> Option<Vec<u8>> {
        if !job.active() {
            return None;
        }
        let original = || direct().filter(|data| origin.matches(data));
        if !self.active() {
            return original();
        }
        let local = self.seeds.lock().unwrap().get(&origin.id);
        if let Some(data) = local {
            if origin.matches(&data) {
                sources::note("公共加速", "命中本机已核验的公开录音");
                return Some(data.to_vec());
            }
        }
        let mut peers: BTreeMap<u64, Sender> = self
            .links
            .lock()
            .unwrap()
            .iter()
            .map(|(id, l)| {
                (
                    *id,
                    Sender {
                        tx: l.tx.clone(),
                        pending: BTreeMap::new(),
                        ready: false,
                    },
                )
            })
            .collect();
        if peers.is_empty() {
            return original();
        }
        let (tx, rx) = mpsc::sync_channel(48);
        let ticket = self.next.fetch_add(1, Ordering::Relaxed);
        {
            let mut flight = self.flight.lock().unwrap();
            if flight.is_some() {
                drop(flight);
                return original();
            }
            *flight = Some(Flight {
                ticket,
                events: tx.clone(),
            })
        }
        let guard = Guard {
            m: self,
            stop: Arc::new(AtomicBool::new(false)),
        };
        let start = Instant::now();
        peers.retain(|_, s| s.request(ticket, origin.id, PROBE));
        // If nobody can help, keep the existing progressive HTTPS playback.
        while !peers.is_empty() && start.elapsed() < ASK && job.active() && self.active() {
            match rx.recv_timeout(ASK.saturating_sub(start.elapsed())) {
                Ok(Event::Block {
                    peer,
                    index: PROBE,
                    ok,
                    ..
                }) => {
                    if !ok {
                        peers.remove(&peer);
                        continue;
                    }
                    if let Some(s) = peers.get_mut(&peer) {
                        s.pending.remove(&PROBE);
                        s.ready = true;
                        break;
                    }
                }
                Ok(_) => (),
                Err(_) => break,
            }
        }
        if !job.active() {
            return None;
        }
        if !self.active() || !peers.values().any(|s| s.ready) {
            drop(guard);
            return original();
        }
        let total = origin.size() as usize;
        let mut queue: VecDeque<_> = (0..total.div_ceil(PART) as u32).collect();
        let mut outstanding = queue.len();
        let mut result = vec![0; total];
        let mut done = 0;
        let mut head = Vec::new();
        let mut preview: Option<super::super::stream::PeerPreview> = None;
        let g = job.generation;
        let stream = g != 0 && seconds >= 5 && sources::options().0;
        let mut http_done = 0;
        let mut used = std::collections::BTreeSet::new();
        let mut race = Some(race);
        let mut waiting = false;
        let mut bad = false;
        // Race the origin once a remote confirms availability. For an empty
        // directory result there is no second origin request. Keep this worker
        // independent of a blocking HTTPS connect, which may finish much later.
        let mut launch = Instant::now() + Duration::from_millis(160);
        while job.active() && start.elapsed() < Duration::from_secs(90) {
            if !self.active() {
                peers.clear()
            }
            if race.is_some() && (Instant::now() >= launch || peers.is_empty()) {
                let fallback = race.take().unwrap();
                let stop = guard.stop.clone();
                let sender = tx.clone();
                waiting = thread::Builder::new()
                    .name("public-origin".into())
                    .spawn(move || {
                        let bytes = fallback(stop.clone(), &mut |chunk| {
                            if !stop.load(Ordering::Acquire) {
                                let _ = sender.send(Event::Https(chunk.to_vec()));
                            }
                        });
                        if !stop.load(Ordering::Acquire) {
                            let _ = sender.send(Event::Origin(bytes));
                        }
                    })
                    .is_ok();
                if !waiting {
                    drop(guard);
                    return original();
                }
            }
            if peers.is_empty() && !waiting {
                break;
            }
            peers.retain(|_, s| {
                if s.fill(&mut queue, ticket, origin.id) {
                    return true;
                }
                queue.extend(s.pending.keys().copied().filter(|i| *i != PROBE));
                false
            });
            match rx.recv_timeout(Duration::from_millis(20)) {
                Err(RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
                Ok(Event::Https(bytes)) => {
                    http_done += bytes.len();
                    job.progress(http_done.max(done));
                    if stream && http_done < total && job.active() {
                        if let Some(p) = &preview {
                            p.append(&bytes)
                        } else if head.len() < 256 * 1024 {
                            let prev = head.len();
                            head.extend_from_slice(&bytes);
                            if head.len() / (64 * 1024) > prev / (64 * 1024) {
                                let ext = if head.starts_with(b"fLaC") {
                                    "flac"
                                } else if head.starts_with(b"RIFF") {
                                    "wav"
                                } else {
                                    "mp3"
                                };
                                preview = super::super::stream::PeerPreview::start(
                                    g,
                                    origin.size(),
                                    seconds,
                                    ext,
                                    &head,
                                );
                            }
                        }
                    }
                }
                Ok(Event::Origin(data)) => {
                    waiting = false;
                    if let Some(b) = data.filter(|b| origin.matches(b)) {
                        sources::note("公共加速", "原站先完成校验");
                        return Some(b);
                    }
                    if preview.take().is_some() {
                        super::super::stream::reject(g)
                    }
                }
                Ok(Event::Block {
                    peer,
                    index,
                    ok,
                    bytes,
                }) => {
                    let Some(s) = peers.get_mut(&peer) else {
                        continue;
                    };
                    if s.pending.remove(&index).is_none() {
                        continue;
                    }
                    if index == PROBE {
                        if ok {
                            s.ready = true
                        } else {
                            peers.remove(&peer);
                        }
                        continue;
                    }
                    // A block is accepted only for its outstanding request and
                    // exact length. No peer bytes reach a decoder until the
                    // complete object has passed the independent catalog digest.
                    let begin = index as usize * PART;
                    let end = (begin + PART).min(total);
                    if !ok || bytes.len() != end - begin {
                        queue.push_front(index);
                        queue.extend(s.pending.keys().copied());
                        peers.remove(&peer);
                        launch = Instant::now();
                        continue;
                    }
                    result[begin..end].copy_from_slice(&bytes);
                    used.insert(peer);
                    done += bytes.len();
                    job.progress(http_done.max(done));
                    outstanding -= 1;
                    if outstanding == 0 {
                        if self.active() && job.active() && origin.matches(&result) {
                            sources::note(
                                "公共加速",
                                &format!(
                                    "{} 个节点 · 完整校验通过 · {} ms",
                                    used.len(),
                                    start.elapsed().as_millis()
                                ),
                            );
                            if preview.as_ref().is_some_and(|p| !p.prefix_of(&result)) {
                                super::super::stream::reject(g)
                            }
                            return Some(result);
                        }
                        bad = true;
                        peers.clear();
                        result = Vec::new();
                        sources::note("公共加速", "分块校验失败，已丢弃并改用原站")
                    }
                }
            }
        }
        if !bad && job.active() {
            sources::note("公共加速", "公共节点和原站未能完成传输")
        }
        None
    }
}
