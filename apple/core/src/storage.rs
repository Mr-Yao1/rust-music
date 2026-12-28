use crate::model::Song;
use std::{
    fs,
    path::{Path, PathBuf},
};
pub fn root() -> PathBuf {
    crate::ROOT.get().expect("initialized").clone()
}
pub fn cache_dir() -> PathBuf {
    root().join("cache")
}
pub fn cover_cache_dir() -> PathBuf {
    root().join("covers")
}
pub fn ensure_dirs() {
    let _ = fs::create_dir_all(cache_dir());
    let _ = fs::create_dir_all(cover_cache_dir());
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
