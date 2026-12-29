#![allow(dead_code)]
mod export;
mod model;
mod playlist;
mod resolver;
mod search;
mod storage;
mod updates;

use jni::{
    objects::{JClass, JString},
    sys::jstring,
    JNIEnv,
};
use model::{Platform, Playlist, Quality, SearchFilter, Song};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

static ROOT: OnceLock<PathBuf> = OnceLock::new();
static LIBRARY: OnceLock<Mutex<Library>> = OnceLock::new();

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Library {
    #[serde(skip)]
    upcoming: resolver::prewarm::Next,
    local: Vec<Song>,
    favorites: Vec<Song>,
    history: Vec<Song>,
    queue: Vec<Song>,
    playlists: Vec<Playlist>,
    saved: Vec<Playlist>,
    index: usize,
    mode: usize,
    quality: usize,
    download_quality: usize,
    download_format: usize,
    limit: u32,
    dark: bool,
    translate: bool,
    preset: usize,
    #[serde(skip)]
    results: Vec<Song>,
}
impl Library {
    fn path() -> PathBuf {
        storage::root().join("library.json")
    }
    fn load() -> Self {
        fs::read(Self::path())
            .ok()
            .and_then(|d| serde_json::from_slice(&d).ok())
            .unwrap_or(Self {
                translate: true,
                quality: 1,
                ..Default::default()
            })
    }
    fn persist(&self) -> Result<(), String> {
        let temp = Self::path().with_extension("tmp");
        fs::write(&temp, serde_json::to_vec(self).map_err(|_| "格式错误")?)
            .and_then(|_| fs::rename(temp, Self::path()))
            .map_err(|_| "保存失败，请检查存储空间".into())
    }
    fn song(&self) -> Option<&Song> {
        self.queue.get(self.index)
    }
    fn favorite(&self, s: &Song) -> bool {
        self.favorites
            .iter()
            .any(|x| x.platform == s.platform && x.id == s.id)
    }
    fn list(&self, key: &str) -> &[Song] {
        if let Some(id) = key.strip_prefix("pl:") {
            return self
                .playlists
                .iter()
                .find(|p| p.id == id)
                .map_or(&[], |p| &p.songs);
        }
        if let Some(id) = key.strip_prefix("saved:") {
            return self
                .saved
                .iter()
                .find(|p| p.id == id)
                .map_or(&[], |p| &p.songs);
        }
        match key {
            "local" => &self.local,
            "favorites" => &self.favorites,
            "history" => &self.history,
            "queue" => &self.queue,
            "search" => &self.results,
            _ => &[],
        }
    }
    fn step(&mut self, op: &str) {
        let n = self.queue.len();
        if n == 0 {
            return;
        }
        let idx = match op {
            "prev" => (self.index + n - 1) % n,
            "complete" if self.mode == 1 => self.index,
            _ if self.mode == 2 && n > 1 => self.upcoming.shuffled(self.index, n),
            _ => (self.index + 1) % n,
        };
        self.upcoming = Default::default();
        self.index = idx;
    }
    fn overview(&self) -> Value {
        let groups = |v: &[Playlist]| {
            v.iter()
                .map(|p| json!({"id":p.id,"name":p.name,"count":p.songs.len()}))
                .collect::<Vec<_>>()
        };
        json!({"current":self.song(),"fav":self.song().is_some_and(|s|self.favorite(s)),"mode":self.mode,"limit":self.limit,"preset":self.preset,"dark":self.dark,"translate":self.translate,"quality":self.quality,"download_quality":self.download_quality.min(3),"download_format":self.download_format.min(1),"index":self.index,"queue":self.queue.len(),"local":self.local.len(),"favorites":self.favorites.len(),"history":self.history.len(),"playlists":groups(&self.playlists),"saved":groups(&self.saved)})
    }
}

fn call(op: &str, arg: &Value) -> Result<Value, String> {
    let key = arg["key"].as_str().unwrap_or_default();
    let idx = arg["i"].as_u64().unwrap_or_default() as usize;
    if op == "init" {
        if key.is_empty() {
            return Err("缺少存储路径".into());
        }
        ROOT.get_or_init(|| PathBuf::from(key));
        storage::ensure_dirs();
    }
    if ROOT.get().is_none() {
        return Err("尚未初始化".into());
    }
    let abi = match std::env::consts::ARCH {
        "aarch64" => "arm64-v8a",
        "arm" => "armeabi-v7a",
        "x86_64" => "x86_64",
        _ => "unknown",
    };
    if op == "device_abi" {
        return Ok(json!({"abi":abi}));
    }
    if op == "check_update" {
        return updates::check(abi, idx as u64);
    }
    if op == "official_url" {
        let song: Song = serde_json::from_value(arg.clone()).map_err(|_| "无效曲目")?;
        return Ok(json!({"url":song.official_url().ok_or("这首曲目没有可用的原平台页面")?}));
    }
    if op == "source_begin" {
        return Ok(json!({"request":resolver::sources::begin()}));
    }
    if op == "peer" {
        return resolver::peer::command(arg);
    }
    if op == "stream" {
        return Ok(resolver::stream::info(arg["request"].as_u64().unwrap_or(0)));
    }
    if op == "sources" {
        return resolver::sources::command(arg);
    }
    if op == "library_address" {
        return Ok(json!({"url":resolver::libraries::address(idx)}));
    }
    if op == "library_restore" || op == "library_test" {
        let url = arg["url"].as_str().unwrap_or("");
        if op == "library_test" {
            resolver::libraries::test(idx, url, key)?;
        } else {
            resolver::libraries::connect(idx, url, key, false)?;
        }
        return Ok(json!({"ok":true}));
    }
    let db = LIBRARY.get_or_init(|| Mutex::new(Library::load()));
    let lock = || db.lock().unwrap_or_else(|e| e.into_inner());
    match op {
        "export" => return export::run(arg),
        "search" => {
            let filter = [
                SearchFilter::All,
                SearchFilter::Kuwo,
                SearchFilter::QQ,
                SearchFilter::Netease,
                SearchFilter::Open,
                SearchFilter::Kugou,
                SearchFilter::Migu,
            ]
            .get(idx)
            .copied()
            .ok_or("无效搜索范围")?;
            let result = search::search_all(key, filter, 25);
            let count = result.len();
            lock().results = result;
            return Ok(json!({"count":count}));
        }
        "import" => {
            let p = playlist::import_playlist(key, None, |_, _| {})?;
            let mut l = lock();
            l.playlists.retain(|v| v.id != p.id);
            let id = p.id.clone();
            l.playlists.insert(0, p);
            l.persist()?;
            return Ok(json!({"id":id}));
        }
        "audio" | "lyrics" | "art" => {
            let song: Song = serde_json::from_value(arg.clone()).map_err(|_| "无效曲目")?;
            if song.platform == Platform::Local && !song.id.starts_with("peer://") {
                return if op == "audio" && song.id.starts_with("content://") {
                    Ok(json!({"uri":song.id}))
                } else {
                    Ok(json!({}))
                };
            }
            if song.platform == Platform::Local && op != "audio" {
                return Ok(json!({}));
            }
            if op == "lyrics" {
                let lines=resolver::fetch_lyrics(&song).into_iter().map(|l|json!({"ms":(l.time_secs*1000.)as i64,"text":l.text,"sub":l.translation})).collect::<Vec<_>>();
                return Ok(json!({"lines":lines}));
            }
            if op == "art" {
                let path = resolver::fetch_cover_bytes(&song).map(|v| v.1);
                return Ok(json!({"path":path}));
            }
            let quality = [Quality::Q128k, Quality::Q320k, Quality::Flac][lock().quality.min(2)];
            let local = if arg["skipLocal"] == true {
                vec![]
            } else {
                lock().local.clone()
            };
            let request = arg["request"].as_u64().ok_or("无效播放请求")?;
            let (path, via) = resolver::fetch_with_library(&song, quality, &local, request)?;
            let limit = lock().limit;
            storage::maintain_cache(limit, Some(&song));
            return Ok(json!({"uri":path,"via":via,"stream":resolver::stream::id(request)}));
        }
        "cache" => return Ok(json!({"size":storage::format_bytes(storage::cache_total_bytes())})),
        "clear" => {
            storage::clear_audio_cache();
            return Ok(json!({}));
        }
        _ => {}
    }
    let mut l = lock();
    match op {
        "init" | "state" => return Ok(l.overview()),
        "warm" => {
            if l.mode != 1 {
                let q = [Quality::Q128k, Quality::Q320k, Quality::Flac][l.quality.min(2)];
                let list = &mut *l;
                list.upcoming.tick(
                    &list.queue,
                    list.index,
                    list.mode == 2,
                    q,
                    arg["pos"].as_f64().unwrap_or(0.0),
                    arg["total"].as_f64().unwrap_or(0.0),
                );
            }
            return Ok(json!({}));
        }
        "list" => return Ok(json!({"songs":l.list(key)})),
        "local" => {
            for item in arg["items"].as_array().ok_or("没有可导入的文件")? {
                let Some(uri) = item["uri"].as_str().filter(|v| v.starts_with("content://")) else {
                    continue;
                };
                if l.local.iter().any(|s| s.id == uri) {
                    continue;
                }
                l.local.push(Song {
                    platform: Platform::Local,
                    id: uri.into(),
                    title: item["title"].as_str().unwrap_or("本地音乐").into(),
                    artist: item["artist"].as_str().unwrap_or("本地音乐").into(),
                    album: item["album"].as_str().unwrap_or_default().into(),
                    kugou: None,
                    cover_url: None,
                    duration_secs: item["duration"].as_u64().unwrap_or(0) / 1000,
                });
            }
        }
        "peer_play" => {
            let peers = resolver::peer::listing();
            let index = peers
                .iter()
                .position(|s| s.id == key)
                .ok_or("共享曲目已不可用")?;
            l.queue = peers;
            l.upcoming = Default::default();
            l.index = index;
        }
        "play" => {
            if idx >= l.list(key).len() {
                return Err("请先选择歌曲".into());
            }
            if key != "queue" {
                l.queue = l.list(key).to_vec();
            }
            l.upcoming = Default::default();
            l.index = idx;
        }
        "next" | "prev" | "complete" => l.step(op),
        "started" => {
            if let Some(song) = l.song().cloned() {
                l.history.retain(|s| s.unique_key() != song.unique_key());
                l.history.insert(0, song);
                l.history.truncate(100);
            }
        }
        "heart" => {
            if let Some(s) = l.song().cloned() {
                if l.favorite(&s) {
                    l.favorites.retain(|v| v.unique_key() != s.unique_key());
                } else {
                    l.favorites.insert(0, s);
                }
            }
        }
        "collect" => {
            let p = l
                .playlists
                .iter()
                .find(|p| p.id == key)
                .cloned()
                .ok_or("未找到歌单")?;
            if !l.saved.iter().any(|s| s.id == key) {
                l.saved.insert(0, p);
            }
        }
        "remove" => {
            if let Some(id) = key.strip_prefix("pl:") {
                l.playlists.retain(|p| p.id != id)
            } else if let Some(id) = key.strip_prefix("saved:") {
                l.saved.retain(|p| p.id != id)
            } else if key == "local" && idx < l.local.len() {
                l.local.remove(idx);
            }
        }
        "mode" => {
            l.mode = (l.mode + 1) % 3;
            l.upcoming = Default::default();
            resolver::prewarm::cancel();
        }
        "dark" => l.dark = !l.dark,
        "translate" => l.translate = !l.translate,
        "download_format" => l.download_format = idx.min(1),
        "download_quality" => l.download_quality = idx.min(3),
        "quality" => {
            l.quality = idx.min(2);
            resolver::prewarm::cancel();
        }
        "limit" => {
            l.limit = idx.min(1024) as u32;
            storage::maintain_cache(l.limit, l.song());
        }
        "preset" => l.preset = idx.min(6),
        _ => return Err("未知操作".into()),
    }
    l.persist()?;
    Ok(l.overview())
}

#[no_mangle]
pub extern "system" fn Java_music_rust_beta_Core_invoke(
    mut env: JNIEnv,
    _: JClass,
    req: JString,
) -> jstring {
    let text: String = match env.get_string(&req) {
        Ok(s) => s.into(),
        Err(_) => return std::ptr::null_mut(),
    };
    let value = std::panic::catch_unwind(|| {
        let input: Value = serde_json::from_str(&text).map_err(|_| "请求格式错误")?;
        call(input["op"].as_str().unwrap_or(""), &input["arg"])
    })
    .unwrap_or_else(|_| Err("处理失败，请重试".into()))
    .unwrap_or_else(|e| json!({"error":e}));
    env.new_string(value.to_string())
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}
#[test]
fn open_catalogue_bridge() {
    let root = std::env::temp_dir().join(format!("rustmusic-android-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let call = |op: &str, arg: Value| call(op, &arg).unwrap();
    call("init", json!({"key":root}));
    let rows = call("sources", json!({}));
    let items = rows["rows"].as_array().unwrap();
    assert_eq!(items.len(), resolver::sources::COUNT);
    for (i, name) in [
        (7, "ccMixter"),
        (8, "National Jukebox"),
        (9, "Keynata Commons"),
        (10, "跨平台匹配 · 酷我 / GD"),
        (11, "Audius"),
        (12, "hearthis.at"),
    ] {
        assert_eq!(items[i]["name"], name);
        assert_eq!(items[i]["connected"], true);
    }
    for i in [7, 9, 10, 11, 12] {
        assert_eq!(
            call("sources", json!({"action":"disable","i":i}))["rows"][i as usize]["enabled"],
            false
        );
    }
    let found = call("search", json!({"key":"waiting smith","i":4}));
    assert!(found["count"].as_u64().unwrap() > 0);
    assert!(LIBRARY
        .get()
        .unwrap()
        .lock()
        .unwrap()
        .results
        .iter()
        .any(|s| s.platform == Platform::Open && s.id == "loc-33811"));
    for i in [7, 9, 10, 11, 12] {
        call("sources", json!({"action":"enable","i":i}));
    }
    let prefs = root.join("sources-v2.json");
    let result: Value = serde_json::from_slice(&fs::read(&prefs).unwrap()).unwrap();
    assert_eq!(
        result["enabled"].as_array().unwrap().len(),
        resolver::sources::COUNT
    );
    assert!(!root.join("sources.json").exists());
    fs::remove_file(prefs).unwrap();
    fs::remove_dir(root.join("cache")).unwrap();
    fs::remove_dir(root.join("covers")).unwrap();
    fs::remove_dir(root).unwrap();
}

#[test]
fn playback_modes() {
    let song = Song {
        platform: Platform::Local,
        id: "content://a".into(),
        title: "test".into(),
        artist: String::new(),
        album: String::new(),
        duration_secs: 0,
        kugou: None,
        cover_url: None,
    };
    let mut l = Library {
        queue: vec![song.clone(), song],
        ..Default::default()
    };
    l.step("prev");
    assert_eq!(l.index, 1);
    l.step("next");
    assert_eq!(l.index, 0);
    l.mode = 1;
    l.step("complete");
    assert_eq!(l.index, 0);
    l.mode = 2;
    l.step("next");
    assert_eq!(l.index, 1);
}

#[no_mangle]
pub extern "system" fn Java_music_rust_beta_Core_readStream(
    env: JNIEnv,
    _: JClass,
    id: i64,
    offset: i64,
    dest: jni::objects::JByteArray,
    start: i32,
    len: i32,
) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if id <= 0 || offset < 0 || len < 0 || start < 0 {
            return -1;
        }
        if len == 0 {
            return 0;
        }
        let mut bytes = vec![0u8; len.min(65536) as usize];
        match resolver::stream::read_at(id as u64, offset as u64, &mut bytes, true) {
            Ok(n) if n > 0 => {
                let signed: Vec<i8> = bytes[..n].iter().map(|&b| b as i8).collect();
                if env.set_byte_array_region(&dest, start, &signed).is_ok() {
                    n as i32
                } else {
                    -1
                }
            }
            Ok(_) => -1,
            Err(_) => -2,
        }
    }))
    .unwrap_or(-2)
}
