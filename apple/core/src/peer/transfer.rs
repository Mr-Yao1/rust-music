//! Approved local transfers only. Use a named task to suppress stale completions.
use super::*;
impl Node {
    pub(super) fn begin_transfer(&self, id: &str) -> Result<(u64, Item, Vec<String>)> {
        self.reserve_transfer(id, None)
    }
    fn reserve_transfer(
        &self,
        id: &str,
        generation: Option<u64>,
    ) -> Result<(u64, Item, Vec<String>)> {
        key(id)?;
        let mut s = self.state.lock().unwrap();
        if !s.online() || !s.cfg.download {
            return Err("请打开设备互联和 P2P 下载");
        }
        if generation.is_some_and(|g| !super::super::sources::current(g)) {
            return Err(OFF);
        }
        if s.progress
            .as_ref()
            .and_then(|p| p.generation)
            .is_some_and(|g| !super::super::sources::current(g))
        {
            s.progress = None;
        }
        if s.progress.is_some() {
            return Err(BUSY);
        }
        if s.cfg.saved.contains_key(id) {
            return Err("已有离线副本");
        }
        if !s.cfg.partials.contains_key(id) && s.cfg.saved.len() + s.cfg.partials.len() >= 512 {
            return Err("已达离线曲库上限，请先清理旧副本");
        }
        let mut peers = Vec::new();
        let mut selected: Option<Item> = None;
        for (k, p) in &s.presence {
            if !s.trusted(k)
                || !p
                    .seen
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(600))
            {
                continue;
            }
            if let Some(item) = p.list.iter().find(|v| v.id == id) {
                if selected.as_ref().is_none_or(|i| i.same_file(item)) {
                    peers.push(k.clone());
                    selected = Some(item.clone())
                }
            }
        }
        let item = selected.ok_or(MISSING)?;
        if !s.cfg.partials.contains_key(id) {
            library::check_space(&s.cfg, item.size)?;
        }
        let task = self.next.fetch_add(1, Ordering::Relaxed);
        s.progress = Some(Progress {
            generation,
            listener: None,
            workers: 0,
            resumed: 0,
            pieces: 0,
            id: id.into(),
            task,
            done: 0,
            total: item.size,
        });
        s.status = format!("接收 {}", item.title);
        Ok((task, item, peers))
    }
    pub(super) fn finish(&self, task: u64, result: &Result<PathBuf>) {
        let mut s = self.state.lock().unwrap();
        if s.progress.as_ref().is_some_and(|p| p.task == task) {
            s.progress = None;
            s.status = match result {
                Ok(_) => "已校验并保存到共享曲库".into(),
                Err(e) => (*e).into(),
            }
        }
    }
    pub(super) fn receive(
        self: &Arc<Self>,
        args: (u64, Item, Vec<String>),
        g: Option<u64>,
    ) -> Result<PathBuf> {
        let (task, item, peers) = args;
        let res = self.download_pieces(task, &item, peers, g);
        if let Some(g) = g {
            match &res {
                Ok(path) => super::super::stream::commit(g, path),
                Err(_) => super::super::stream::reject(g),
            }
        }
        let _ = self.flush_counters();
        self.finish(task, &res);
        res
    }
    pub(super) fn save(self: &Arc<Self>, id: &str) -> Result<()> {
        let args = self.begin_transfer(id)?;
        let task = args.0;
        let node = self.clone();
        if thread::Builder::new()
            .name("peer-download".into())
            .spawn(move || {
                let _ = node.receive(args, None);
            })
            .is_err()
        {
            self.finish(task, &Err(OFF));
            return Err(OFF);
        }
        Ok(())
    }

    // Tapping Play during an explicit save attaches to the same task rather
    // than starting another download. Changing tracks detaches the listener
    // without cancelling the user's save.
    fn existing(&self, id: &str, listener: Option<u64>) -> Result<Option<Item>> {
        let mut joined = None;
        loop {
            if listener.is_some_and(|g| !super::super::sources::current(g)) {
                return Err(OFF);
            }
            let mut s = self.state.lock().unwrap();
            if let Some(item) = s.cfg.saved.get(id) {
                return Ok(Some(item.clone()));
            }
            let active = s
                .progress
                .as_mut()
                .filter(|p| p.id == id && p.generation.is_none_or(super::super::sources::current));
            let Some(p) = active else {
                return if joined.is_some() {
                    Err("传输已暂停或中断，可重新播放或保存")
                } else {
                    Ok(None)
                };
            };
            if joined.is_some_and(|task| task != p.task) {
                return Err(OFF);
            }
            joined = Some(p.task);
            if listener.is_some() {
                p.listener = listener;
            }
            drop(s);
            thread::sleep(Duration::from_millis(70));
        }
    }
    pub(super) fn export(self: &Arc<Self>, id: &str) -> Result<Vec<u8>> {
        key(id)?;
        let saved = self.existing(id, None)?;
        let item = if let Some(item) = saved {
            item
        } else {
            let args = self.begin_transfer(id)?;
            let item = args.1.clone();
            self.receive(args, None)?;
            item
        };
        let bytes = library::bytes(&item.file(&self.dir, false), item.size)?;
        if library::digest(&bytes) != id {
            return Err("离线副本已损坏，请删除后重新保存");
        }
        Ok(bytes)
    }
    pub(super) fn playback(self: &Arc<Self>, id: &str, g: u64) -> Result<(PathBuf, String)> {
        key(id)?;
        let local = self
            .existing(id, Some(g))
            .inspect_err(|_| super::super::stream::reject(g))?;
        if let Some(item) = local {
            let path = item.file(&self.dir, false);
            let data = library::bytes(&path, item.size)
                .inspect_err(|_| super::super::stream::reject(g))?;
            if library::digest(&data) != id {
                super::super::stream::reject(g);
                return Err("离线副本已损坏，请删除后重新保存");
            }
            super::super::stream::commit(g, &path);
            return Ok((path, "共享曲库 · 离线".into()));
        }
        let args = self.reserve_transfer(id, Some(g))?;
        Ok((self.receive(args, Some(g))?, "共享曲库 · 已校验".into()))
    }
}
