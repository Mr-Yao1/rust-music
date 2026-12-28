use crate::model::{SavedData, Song};
use std::fs;
use std::path::{Path, PathBuf};

pub fn app_dir() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    if let Some(dir) = exe_dir {
        // Keep data next to project if running inside target/release or target/debug
        if (dir.ends_with("release") || dir.ends_with("debug"))
            && dir.parent().is_some_and(|p| p.ends_with("target"))
        {
            if let Some(proj) = dir.parent().and_then(|p| p.parent()) {
                return proj.join("data");
            }
        }
        return dir.join("data");
    }
    PathBuf::from("data")
}

pub fn cache_dir() -> PathBuf {
    app_dir().join("cache")
}

pub fn cover_cache_dir() -> PathBuf {
    app_dir().join("covers")
}

fn state_file() -> PathBuf {
    app_dir().join("state.json")
}

pub fn ensure_dirs() {
    let _ = fs::create_dir_all(app_dir());
    let _ = fs::create_dir_all(cache_dir());
    let _ = fs::create_dir_all(cover_cache_dir());
}

pub fn load_state() -> SavedData {
    ensure_dirs();
    let path = state_file();
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(data) = serde_json::from_str::<SavedData>(&raw) {
            return data;
        }
    }
    SavedData::default()
}

pub fn save_for_update(data: &SavedData) -> std::io::Result<()> {
    let path = state_file();
    if path.try_exists()? {
        let old = fs::read(&path)?;
        serde_json::from_slice::<SavedData>(&old)?;
    }
    ensure_dirs();
    let tmp = path.with_extension(format!("update-{}.tmp", std::process::id()));
    let bytes = serde_json::to_vec_pretty(data)?;
    let mut f = fs::File::create_new(&tmp)?;
    use std::io::Write;
    f.write_all(&bytes)?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, path)
}
pub fn save_state(data: &SavedData) {
    ensure_dirs();
    if let Ok(json) = serde_json::to_string_pretty(data) {
        let tmp = state_file().with_extension("json.tmp");
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, state_file());
        }
    }
}

pub fn cached_audio_path(song: &Song) -> Option<PathBuf> {
    let stem = song.cache_stem();
    for ext in ["flac", "mp3", "m4a", "ogg", "wav"] {
        let p = cache_dir().join(format!("{stem}.{ext}"));
        if p.exists() && fs::metadata(&p).map(|m| m.len() > 20_000).unwrap_or(false) {
            return Some(p);
        }
    }
    None
}

pub fn target_audio_cache_path(song: &Song, ext: &str) -> PathBuf {
    ensure_dirs();
    let clean_ext = match ext.to_ascii_lowercase().as_str() {
        "flac" => "flac",
        "m4a" | "aac" => "m4a",
        "ogg" => "ogg",
        "wav" => "wav",
        _ => "mp3",
    };
    cache_dir().join(format!("{}.{}", song.cache_stem(), clean_ext))
}

pub fn cached_cover_path(song: &Song) -> PathBuf {
    ensure_dirs();
    cover_cache_dir().join(format!("{}.img", song.cache_stem()))
}

pub fn list_cached_songs(known: &[Song]) -> Vec<(Song, u64, PathBuf)> {
    let mut out = Vec::new();
    let dir = cache_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() || meta.len() < 20_000 {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if let Some(song) = known.iter().find(|s| s.cache_stem() == stem) {
            out.push((song.clone(), meta.len(), path));
        }
    }
    out
}

pub fn cache_total_bytes() -> u64 {
    let mut total = 0u64;
    for dir in [cache_dir(), cover_cache_dir()] {
        if let Ok(entries) = fs::read_dir(dir) {
            for e in entries.flatten() {
                if let Ok(m) = e.metadata() {
                    if m.is_file() {
                        total += m.len();
                    }
                }
            }
        }
    }
    total
}

pub fn clear_audio_cache() {
    for dir in [cache_dir(), cover_cache_dir()] {
        if let Ok(entries) = fs::read_dir(dir) {
            for e in entries.flatten() {
                let p = e.path();
                if Path::new(&p).is_file() {
                    let _ = fs::remove_file(p);
                }
            }
        }
    }
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

pub fn maintain_cache(gb: u32, current: Option<&Song>) -> u64 {
    if gb == 0 {
        return cache_total_bytes();
    }
    let key = current.map(Song::cache_stem);
    trim_cache(
        [cache_dir(), cover_cache_dir()],
        u64::from(gb) << 30,
        key.as_deref(),
    )
}
fn trim_cache(dirs: [PathBuf; 2], limit: u64, keep: Option<&str>) -> u64 {
    let mut files = Vec::new();
    let mut total = 0;
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            total += meta.len();
            let p = entry.path();
            let Some(stem) = p.file_stem().and_then(|v| v.to_str()) else {
                continue;
            };
            if Some(stem) == keep
                || !["KW_", "QQ_", "WY_"]
                    .iter()
                    .any(|prefix| stem.starts_with(prefix))
                || !matches!(
                    p.extension().and_then(|s| s.to_str()),
                    Some("mp3" | "flac" | "m4a" | "ogg" | "wav" | "img")
                )
            {
                continue;
            }
            files.push((meta.modified().ok(), p, meta.len()));
        }
    }
    if total > limit {
        files.sort_unstable();
        for (_, path, size) in files {
            if total <= limit {
                break;
            }
            if fs::remove_file(path).is_ok() {
                total -= size;
            }
        }
    }
    total
}
#[test]
fn trim_keeps_current_and_partial() {
    let dir = std::env::temp_dir().join(format!("rust_music_test_{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    for f in ["WY_1.mp3", "WY_2.mp3", "WY_3.part", "notes.txt"] {
        fs::write(dir.join(f), [0; 32]).unwrap();
    }
    assert_eq!(
        trim_cache([dir.clone(), dir.join("covers")], 64, Some("WY_1")),
        96
    );
    assert!(!dir.join("WY_2.mp3").exists());
    for f in ["WY_1.mp3", "WY_3.part", "notes.txt"] {
        fs::remove_file(dir.join(f)).unwrap();
    }
    fs::remove_dir(dir).unwrap();
}
