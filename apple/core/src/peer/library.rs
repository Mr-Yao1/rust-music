//! Explicit shares are immutable copies in private storage. Never export a native
//! path, a playlist, cached HTTP data, directory contents or the login profile.
use super::super::{inspect, Platform, Song};
use super::*;
use std::io::Read;
use symphonia::core::{io::MediaSourceStream, probe::Hint};
pub(super) const PIECE: usize = 256 * 1024;
const INVALID: &str = "仅支持完整、可解码且不超过 160 MiB 的 MP3、FLAC、WAV 或 M4A";
pub(super) fn digest(data: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, data).as_ref())
}
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Item {
    pub id: String,
    pub title: String,
    pub size: u64,
    pub seconds: u64,
    pub ext: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub map: String,
}
impl Item {
    pub fn valid(&self) -> bool {
        key(&self.id).is_ok()
            && (self.map.is_empty() || key(&self.map).is_ok())
            && !self.title.is_empty()
            && self.title == label(&self.title, 108)
            && matches!(self.ext.as_str(), "mp3" | "wav" | "flac" | "m4a")
            && (1..=MAX_FILE).contains(&self.size)
            && (1..=24 * 3600).contains(&self.seconds)
    }
    pub fn same_file(&self, i: &Self) -> bool {
        self.id == i.id
            && (self.map.is_empty() || i.map.is_empty() || self.map == i.map)
            && self.ext == i.ext
            && self.size == i.size
            && self.seconds == i.seconds
    }
    pub fn song(&self) -> Song {
        Song {
            platform: Platform::Local,
            id: format!("peer://{}", self.id),
            title: self.title.clone(),
            artist: "共享曲库".into(),
            album: String::new(),
            duration_secs: self.seconds,
            kugou: None,
            cover_url: None,
        }
    }
    pub fn file(&self, dir: &Path, share: bool) -> PathBuf {
        dir.join(if share { "published" } else { "received" })
            .join(format!("{}.{}", self.id, self.ext))
    }
    pub fn count(&self) -> usize {
        (self.size as usize).div_ceil(PIECE)
    }
    pub fn length(&self, index: usize) -> Result<usize> {
        if index >= self.count() {
            return Err(BAD);
        }
        Ok((self.size as usize - index * PIECE).min(PIECE))
    }
    pub fn validate(&self, bytes: Vec<u8>) -> Result<Vec<u8>> {
        if bytes.len() as u64 != self.size || digest(&bytes) != self.id {
            return Err("共享文件校验失败");
        }
        let (data, ext) = inspect(bytes, self.seconds).map_err(|_| INVALID)?;
        if ext != self.ext {
            return Err(INVALID);
        }
        Ok(data)
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    pub item: Item,
    pub hashes: Vec<String>,
}
impl Manifest {
    pub fn valid(&self, item: &Item) -> bool {
        self.item.same_file(item)
            && item.valid()
            && self.item.valid()
            && (item.map.is_empty() || digest(self.hashes.concat().as_bytes()) == item.map)
            && self.hashes.len() == item.count()
            && self.hashes.iter().all(|h| key(h).is_ok())
    }
    pub fn check_piece(&self, index: usize, data: &[u8]) -> bool {
        self.item.length(index) == Ok(data.len()) && self.hashes.get(index) == Some(&digest(data))
    }
}
pub(super) fn bytes(path: &Path, size: u64) -> Result<Vec<u8>> {
    if size > MAX_FILE || !fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == size)
    {
        return Err(MISSING);
    }
    let mut data = Vec::with_capacity(size as usize);
    fs::File::open(path)
        .map_err(|_| MISSING)?
        .take(size + 1)
        .read_to_end(&mut data)
        .map_err(|_| MISSING)?;
    if data.len() as u64 != size {
        return Err(MISSING);
    }
    Ok(data)
}
fn store(path: &Path, data: &[u8]) -> Result<()> {
    fs::create_dir_all(path.parent().ok_or(IO)?).map_err(|_| IO)?;
    atomic(path, data).map_err(|_| IO)
}
impl Node {
    pub(super) fn publish(&self, path: &Path, display: &str) -> Result<()> {
        {
            let s = self.state.lock().unwrap();
            if !s.cfg.enabled || !s.cfg.upload {
                return Err("先启用设备互联与授权文件上传");
            }
        }
        if !path.is_absolute() || path.to_string_lossy().starts_with("\\\\") {
            return Err(INVALID);
        }
        let size = fs::symlink_metadata(path).map_err(|_| INVALID)?.len();
        if !(1..=MAX_FILE).contains(&size) {
            return Err(INVALID);
        }
        let canon = fs::canonicalize(path).map_err(|_| INVALID)?;
        if let Some(base) = self.dir.parent() {
            for blocked in ["cache", "covers", "peers"] {
                if fs::canonicalize(base.join(blocked)).is_ok_and(|d| canon.starts_with(d)) {
                    return Err("不能转发播放缓存或其他设备的副本");
                }
            }
        }
        let text = if display.trim().is_empty() {
            path.file_stem().and_then(|s| s.to_str()).unwrap_or("")
        } else {
            display
        };
        let title = label(text, 108);
        let data = bytes(path, size)?;
        if data.starts_with(b"OggS") {
            return Err(INVALID);
        }
        let stream = MediaSourceStream::new(
            Box::new(fs::File::open(path).map_err(|_| INVALID)?),
            Default::default(),
        );
        let probe = symphonia::default::get_probe()
            .format(
                &Hint::new(),
                stream,
                &Default::default(),
                &Default::default(),
            )
            .map_err(|_| INVALID)?;
        let p = &probe.format.default_track().ok_or(INVALID)?.codec_params;
        let seconds = p
            .time_base
            .zip(p.n_frames)
            .map(|(t, n)| t.calc_time(n).seconds.max(1))
            .ok_or(INVALID)?;
        drop(probe);
        let (data, ext) = inspect(data, seconds).map_err(|_| INVALID)?;
        let hashes: Vec<String> = data.chunks(PIECE).map(digest).collect();
        let item = Item {
            map: digest(hashes.concat().as_bytes()),
            id: digest(&data),
            title,
            seconds,
            ext: ext.into(),
            size,
        };
        if !item.valid() {
            return Err(INVALID);
        }
        let manifest = Manifest {
            item: item.clone(),
            hashes,
        };
        let _files = self.files.lock().unwrap();
        {
            let s = self.state.lock().unwrap();
            if !s.cfg.enabled || !s.cfg.upload {
                return Err(OFF);
            }
            if s.cfg.shared.contains_key(&item.id) {
                return Err("这个文件已经在共享列表中");
            }
            if s.cfg.shared.len() >= MAX_ITEMS {
                return Err("已达 80 首共享上限，请先移除部分副本");
            }
            check_space(&s.cfg, size)?;
        }
        let target = item.file(&self.dir, true);
        let meta = target.with_extension("json");
        store(&meta, &serde_json::to_vec(&manifest).map_err(|_| IO)?)?;
        let result = store(&target, &data).and_then(|_| {
            self.edit(|c| {
                if !c.upload || !c.enabled {
                    return Err(OFF);
                }
                c.shared.insert(item.id.clone(), item);
                Ok(())
            })
        });
        if result.is_err() {
            let _ = fs::remove_file(&target);
            let _ = fs::remove_file(&meta);
        }
        result?;
        self.notice("已加入共享列表，仅已配对设备可以读取");
        Ok(())
    }
    pub(super) fn manifest(&self, id: &str) -> Result<Manifest> {
        let item = self
            .state
            .lock()
            .unwrap()
            .cfg
            .shared
            .get(id)
            .cloned()
            .ok_or(MISSING)?;
        let data = bytes_limited(&item.file(&self.dir, true).with_extension("json"), 64000)?;
        let m: Manifest = serde_json::from_slice(&data).map_err(|_| MISSING)?;
        if !m.valid(&item) {
            return Err(MISSING);
        }
        Ok(m)
    }
    pub(super) fn remove_file(&self, id: &str, share: bool) -> Result<()> {
        key(id)?;
        let _files = self.files.lock().unwrap();
        let mut path = None;
        self.edit(|c| {
            let list = if share { &mut c.shared } else { &mut c.saved };
            let item = list.remove(id).ok_or(MISSING)?;
            path = Some(item.file(&self.dir, share));
            Ok(())
        })?;
        if let Some(file) = path {
            if share {
                let _ = fs::remove_file(file.with_extension("json"));
            }
            if let Err(e) = fs::remove_file(&file) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return Err("已移出列表，副本仍在使用中");
                }
            }
        }
        self.notice(if share {
            "已停止共享，原文件未改动"
        } else {
            "已移除离线副本"
        });
        Ok(())
    }
}
pub(super) fn usage(cfg: &Config) -> u64 {
    cfg.shared
        .values()
        .chain(cfg.saved.values())
        .chain(cfg.partials.values())
        .map(|t| t.size)
        .sum::<u64>()
}
pub(super) fn check_space(cfg: &Config, extra: u64) -> Result<()> {
    let used = usage(cfg);
    if cfg.quota != 0 && used + extra > (u64::from(cfg.quota) << 30) {
        return Err("共享空间不足，请先移除副本或提高限额");
    }
    Ok(())
}
pub(super) fn bytes_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let len = fs::symlink_metadata(path).map_err(|_| MISSING)?.len();
    if len > limit {
        return Err(BAD);
    }
    bytes(path, len)
}
