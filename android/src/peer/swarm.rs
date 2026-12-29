//! Parallel downloads from explicitly paired devices. Workers own one encrypted
//! channel each. A single coordinator schedules missing pieces, verifies the
//! canonical manifest and writes the resumable private copy.
use super::super::{sources, stream::PeerPreview};
use super::*;
use std::{
    collections::{BTreeSet, VecDeque},
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender},
};

const MISMATCH: &str = "分块清单不一致，已停止使用此节点";
const PAUSED: &str = "连接已中断，重新播放或保存即可续传";

struct Stage {
    file: File,
    path: PathBuf,
    complete: Vec<bool>,
    cursor: usize,
    done: u64,
    ready: usize,
    missing: VecDeque<usize>,
    preview: Option<PeerPreview>,
    live_for: Option<u64>,
}
fn partial(dir: &Path, id: &str) -> PathBuf {
    dir.join("partial").join(format!("{id}.part"))
}
impl Stage {
    fn open(path: PathBuf, item: &Item) -> Result<Self> {
        fs::create_dir_all(path.parent().ok_or(IO)?).map_err(|_| IO)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        match fs::symlink_metadata(&path) {
            Ok(m) if m.is_file() && m.len() <= item.size => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                options.create_new(true);
            }
            _ => return Err("临时副本异常，请先清理未完成的下载"),
        }
        let file = options.open(&path).map_err(|_| IO)?;
        Ok(Self {
            file,
            path,
            complete: vec![false; item.count()],
            cursor: 0,
            done: 0,
            ready: 0,
            missing: VecDeque::new(),
            preview: None,
            live_for: None,
        })
    }
    fn read(&mut self, index: usize, len: usize) -> Result<Vec<u8>> {
        let mut block = vec![0; len];
        self.file
            .seek(SeekFrom::Start((index * library::PIECE) as u64))
            .and_then(|_| self.file.read_exact(&mut block))
            .map_err(|_| IO)?;
        Ok(block)
    }
    // Hole contents and files from interrupted sessions are untrusted. No
    // bitmap or previous byte count can make us skip the digest check.
    fn recover(&mut self, node: &Node, task: u64, m: &Manifest) -> Result<()> {
        let len = self.file.metadata().map_err(|_| IO)?.len() as usize;
        for i in 0..m.item.count() {
            if !node.check_task(task) {
                return Err(OFF);
            }
            let n = m.item.length(i)?;
            if i * library::PIECE + n <= len && m.check_piece(i, &self.read(i, n)?) {
                self.mark(i, n);
            } else {
                self.missing.push_back(i)
            }
        }
        Ok(())
    }
    fn mark(&mut self, index: usize, len: usize) {
        self.complete[index] = true;
        self.done += len as u64;
        self.ready += 1;
    }
    fn write(&mut self, index: usize, data: &[u8]) -> Result<()> {
        self.file
            .seek(SeekFrom::Start((index * library::PIECE) as u64))
            .and_then(|_| self.file.write_all(data))
            .map_err(|_| IO)?;
        self.mark(index, data.len());
        Ok(())
    }
    fn preview(&mut self, m: &Manifest, g: Option<u64>) -> Result<()> {
        let item = &m.item;
        if self.live_for != g {
            self.cursor = 0;
            self.preview = None;
            self.live_for = g;
        }
        let Some(g) = g else { return Ok(()) };
        if item.map.is_empty()
            || self.done == item.size
            || (self.cursor > 0 && self.preview.is_none())
        {
            return Ok(());
        }
        while self.cursor + 1 < item.count() && self.complete[self.cursor] {
            let index = self.cursor;
            self.cursor += 1;
            let block = self.read(index, item.length(index)?)?;
            if !m.check_piece(index, &block) {
                return Err(MISMATCH);
            }
            if index == 0 {
                self.preview = PeerPreview::start(g, item.size, item.seconds, &item.ext, &block);
                if self.preview.is_none() {
                    break;
                }
            } else if let Some(p) = &self.preview {
                p.append(&block)
            }
        }
        Ok(())
    }
}

enum Event {
    Connected(String, Result<(Manifest, SyncSender<usize>)>),
    Piece(String, usize, Result<Vec<u8>>),
}
struct Worker {
    ask: SyncSender<usize>,
    reading: Option<usize>,
}
struct Pool {
    candidates: VecDeque<String>,
    joining: BTreeSet<String>,
    workers: BTreeMap<String, Worker>,
    ceiling: usize,
    send: Sender<Event>,
    events: mpsc::Receiver<Event>,
    last_error: &'static str,
}
impl Pool {
    fn new(peers: Vec<String>, ceiling: usize) -> Self {
        let (send, events) = mpsc::channel();
        Self {
            candidates: peers.into(),
            ceiling,
            joining: BTreeSet::new(),
            workers: BTreeMap::new(),
            send,
            events,
            last_error: PAUSED,
        }
    }
    fn fill(&mut self, node: &Arc<Node>, item: &Item, task: u64) {
        while self.workers.len() + self.joining.len() < self.ceiling {
            let Some(peer) = self.candidates.pop_front() else {
                break;
            };
            let tx = self.send.clone();
            let node = node.clone();
            let item = item.clone();
            let name = peer.clone();
            let started = thread::Builder::new()
                .name("peer-piece".into())
                .spawn(move || {
                    let run = || -> Result<()> {
                        if !node.check_task(task) {
                            return Err(OFF);
                        }
                        let (mut link, manifest) = node.open_file(&name, &item)?;
                        let (ask, rx) = mpsc::sync_channel(1);
                        if tx
                            .send(Event::Connected(name.clone(), Ok((manifest.clone(), ask))))
                            .is_err()
                        {
                            return Ok(());
                        }
                        while node.check_task(task) {
                            match rx.recv_timeout(Duration::from_millis(300)) {
                                Ok(index) => {
                                    let data = link.read_piece(&node, &manifest, index, task);
                                    let failed = data.is_err();
                                    if tx.send(Event::Piece(name.clone(), index, data)).is_err()
                                        || failed
                                    {
                                        break;
                                    }
                                }
                                Err(RecvTimeoutError::Timeout) => continue,
                                Err(RecvTimeoutError::Disconnected) => break,
                            }
                        }
                        link.close();
                        Ok(())
                    };
                    if let Err(err) = run() {
                        let _ = tx.send(Event::Connected(name, Err(err)));
                    }
                });
            if started.is_ok() {
                self.joining.insert(peer);
            } else {
                self.last_error = OFF
            }
        }
    }
    fn dispatch(&mut self, stage: &mut Stage) {
        // One outstanding request per worker bounds unconsumed data to a
        // single piece per connection, even when the disk is slow.
        self.workers.retain(|_, w| {
            if w.reading.is_none() {
                if let Some(i) = stage.missing.pop_front() {
                    if w.ask.try_send(i).is_err() {
                        stage.missing.push_front(i);
                        return false;
                    }
                    w.reading = Some(i);
                }
            }
            true
        });
    }
}
impl Node {
    fn stage(&self, task: u64, item: &Item, m: &Manifest) -> Result<Stage> {
        let _files = self.files.lock().unwrap();
        if !self.check_task(task) {
            return Err(OFF);
        }
        self.edit_checked(|s, c| {
            if s.progress.as_ref().is_none_or(|p| p.task != task) || !s.online() || !c.download {
                return Err(OFF);
            }
            c.partials.remove(&item.id);
            library::check_space(c, item.size)?;
            c.partials.insert(item.id.clone(), item.clone());
            Ok(())
        })?;
        let mut stage = Stage::open(partial(&self.dir, &item.id), item)?;
        stage.recover(self, task, m)?;
        if let Some(p) = self
            .state
            .lock()
            .unwrap()
            .progress
            .as_mut()
            .filter(|p| p.task == task)
        {
            p.resumed = stage.done
        }
        Ok(stage)
    }
    fn finalize(&self, task: u64, item: &Item, stage: Stage) -> Result<PathBuf> {
        let Stage { file, path, .. } = stage;
        file.sync_all().map_err(|_| IO)?;
        drop(file);
        if !self.check_task(task) {
            return Err(OFF);
        }
        // Discard the buffer before updating storage. The same file is renamed
        // on the same volume only after whole-file and full decoder checks.
        drop(item.validate(library::bytes(&path, item.size)?)?);
        let _files = self.files.lock().unwrap();
        if !self.check_task(task) {
            return Err(OFF);
        }
        let target = item.file(&self.dir, false);
        fs::create_dir_all(target.parent().ok_or(IO)?).map_err(|_| IO)?;
        fs::rename(&path, &target).map_err(|_| IO)?;
        if let Err(e) = self.edit_checked(|s, c| {
            if !s.online() || !c.download || s.progress.as_ref().is_none_or(|p| p.task != task) {
                return Err(OFF);
            }
            c.partials.remove(&item.id);
            c.saved.insert(item.id.clone(), item.clone());
            Ok(())
        }) {
            let _ = fs::rename(&target, &path);
            return Err(e);
        }
        Ok(target)
    }
    pub(super) fn clear_incomplete(&self) -> Result<()> {
        let _files = self.files.lock().unwrap();
        let ids = {
            let s = self.state.lock().unwrap();
            if s.progress.is_some() {
                return Err(BUSY);
            }
            s.cfg.partials.keys().cloned().collect::<Vec<_>>()
        };
        let mut cleared = Vec::new();
        for id in &ids {
            if fs::remove_file(partial(&self.dir, id)).is_ok()
                || !partial(&self.dir, id).try_exists().unwrap_or(true)
            {
                cleared.push(id);
            }
        }
        self.edit(|c| {
            for id in &cleared {
                c.partials.remove(*id);
            }
            Ok(())
        })?;
        if cleared.len() != ids.len() {
            return Err("部分副本仍在使用中，请稍后再试");
        }
        self.notice("未完成的下载已清理");
        Ok(())
    }
    pub(super) fn download_pieces(
        self: &Arc<Self>,
        task: u64,
        item: &Item,
        peers: Vec<String>,
        g: Option<u64>,
    ) -> Result<PathBuf> {
        let limit = self.state.lock().unwrap().cfg.connections.min(item.count());
        let mut pool = Pool::new(peers, limit);
        let mut session: Option<(Stage, Manifest, Instant)> = None;
        loop {
            if !self.check_task(task) || g.is_some_and(|g| !sources::current(g)) {
                return Err(OFF);
            }
            pool.fill(self, item, task);
            if let Some((stage, manifest, start)) = session.as_mut() {
                let generation = g.or_else(|| {
                    self.state
                        .lock()
                        .unwrap()
                        .progress
                        .as_ref()
                        .filter(|p| p.task == task)
                        .and_then(|p| p.listener)
                        .filter(|g| sources::current(*g))
                });
                stage.preview(manifest, generation)?;
                if let Some(p) = self
                    .state
                    .lock()
                    .unwrap()
                    .progress
                    .as_mut()
                    .filter(|p| p.task == task)
                {
                    p.done = stage.done;
                    p.pieces = stage.ready;
                    p.workers = pool.workers.len();
                }
                if stage.ready == item.count() {
                    drop(pool);
                    return self.finalize(task, item, session.take().unwrap().0);
                }
                // A short grace period lets a second local peer help with the
                // first batch. Never wait for a slow peer before starting audio.
                if pool.joining.is_empty() || start.elapsed() >= Duration::from_millis(75) {
                    pool.dispatch(stage);
                }
            }
            if pool.workers.is_empty() && pool.joining.is_empty() {
                if !pool.candidates.is_empty() {
                    continue;
                }
                return Err(pool.last_error);
            }
            match pool.events.recv_timeout(Duration::from_millis(40)) {
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(PAUSED),
                Ok(Event::Connected(peer, r)) => {
                    pool.joining.remove(&peer);
                    let (m, ask) = match r {
                        Ok(value) => value,
                        Err(e) => {
                            pool.last_error = e;
                            continue;
                        }
                    };
                    if let Some((_, canonical, _)) = &session {
                        if canonical.hashes != m.hashes {
                            pool.last_error = MISMATCH;
                            continue;
                        }
                    } else {
                        let stage = self.stage(task, item, &m)?;
                        session = Some((stage, m, Instant::now()));
                    }
                    pool.workers.insert(peer, Worker { ask, reading: None });
                }
                Ok(Event::Piece(peer, index, result)) => {
                    let Some(w) = pool.workers.get_mut(&peer) else {
                        continue;
                    };
                    if w.reading.take() != Some(index) {
                        return Err(BAD);
                    }
                    let (stage, m, _) = session.as_mut().ok_or(BAD)?;
                    let result = result.and_then(|v| {
                        if m.check_piece(index, &v) {
                            Ok(v)
                        } else {
                            Err(MISMATCH)
                        }
                    });
                    match result {
                        Ok(data) => {
                            let _files = self.files.lock().unwrap();
                            if !self.check_task(task) {
                                return Err(OFF);
                            }
                            if self.allow_receive(&peer, 0, task).is_err() {
                                stage.missing.push_front(index);
                                pool.workers.remove(&peer);
                                continue;
                            }
                            stage.write(index, &data)?;
                        }
                        Err(e) => {
                            stage.missing.push_front(index);
                            pool.workers.remove(&peer);
                            pool.last_error = e;
                        }
                    }
                }
            }
        }
    }
}
