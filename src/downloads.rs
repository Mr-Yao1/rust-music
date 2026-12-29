//! Permanent downloads are separate from playback cache and use their own quality.
use crate::{
    model::{Lang, Quality, Song},
    resolver, storage,
};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
};

#[cfg(windows)]
mod shell {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        core::{PCWSTR, PWSTR},
        Win32::{Foundation::*, System::Com::*, UI::Shell::*},
    };

    unsafe fn take_path(p: PWSTR) -> Option<PathBuf> {
        let path = p.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(p.0.cast()));
        path
    }
    pub fn music() -> Option<PathBuf> {
        unsafe { take_path(SHGetKnownFolderPath(&FOLDERID_Music, KF_FLAG_DEFAULT, None).ok()?) }
    }
    pub fn pick(dir: &Path) -> Result<Option<PathBuf>, ()> {
        // Called on a dedicated STA thread. Drop the dialog before CoUninitialize.
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED)
                .ok()
                .map_err(|_| ())?;
            let result = (|| -> windows::core::Result<Option<PathBuf>> {
                let dialog: IFileOpenDialog =
                    CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
                dialog.SetOptions(
                    dialog.GetOptions()?
                        | FOS_PICKFOLDERS
                        | FOS_FORCEFILESYSTEM
                        | FOS_PATHMUSTEXIST,
                )?;
                let start = if dir.is_dir() {
                    Some(dir)
                } else {
                    dir.parent()
                };
                if let Some(path) = start {
                    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
                    if let Ok(item) =
                        SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide.as_ptr()), None)
                    {
                        let _ = dialog.SetFolder(&item);
                    }
                }
                if let Err(e) = dialog.Show(HWND::default()) {
                    if e.code() == ERROR_CANCELLED.to_hresult() {
                        return Ok(None);
                    }
                    return Err(e);
                }
                Ok(take_path(
                    dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?,
                ))
            })();
            CoUninitialize();
            result.map_err(|_| ())
        }
    }
}
#[cfg(windows)]
pub use shell::pick;
#[cfg(not(windows))]
pub fn pick(_: &Path) -> Result<Option<PathBuf>, ()> {
    Err(())
}

pub fn location(custom: &Option<PathBuf>) -> PathBuf {
    static DEFAULT: OnceLock<PathBuf> = OnceLock::new();
    custom.clone().unwrap_or_else(|| {
        DEFAULT
            .get_or_init(|| {
                #[cfg(windows)]
                if let Some(p) = shell::music() {
                    return p.join("Rust Music");
                }
                storage::app_dir().join("Downloads")
            })
            .clone()
    })
}
pub fn prepare(dir: &Path) -> Result<(), ()> {
    if !dir.is_absolute() {
        return Err(());
    }
    fs::create_dir_all(dir).map_err(|_| ())?;
    let path = dir.canonicalize().map_err(|_| ())?;
    for cache in [
        storage::cache_dir(),
        storage::cover_cache_dir(),
        storage::app_dir().join("peers"),
    ] {
        if let Ok(p) = cache.canonicalize() {
            if path.starts_with(&p)
                || path
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&p.to_string_lossy())
            {
                return Err(());
            }
        }
    }
    Ok(())
}
pub fn open(dir: &Path) -> bool {
    prepare(dir).is_ok()
        && std::process::Command::new("explorer.exe")
            .arg(dir)
            .spawn()
            .is_ok()
}
fn clean(raw: &str) -> String {
    let mut s: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .take(48)
        .collect();
    s = s.trim_matches([' ', '.']).to_owned();
    if s.is_empty() {
        "_".into()
    } else {
        s
    }
}

fn format_of(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"fLaC") {
        Some("flac")
    } else if b.starts_with(b"OggS") {
        Some("ogg")
    } else if b.get(4..8) == Some(b"ftyp") {
        Some("m4a")
    } else if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WAVE") {
        Some("wav")
    } else if b.starts_with(b"ID3") {
        Some("mp3")
    } else if b.len() > 1 && b[0] == 255 && b[1] & 0xf6 == 0xf0 {
        Some("aac")
    } else if b.len() > 1 && b[0] == 255 && b[1] & 0xe6 == 0xe2 {
        Some("mp3")
    } else {
        None
    }
}
fn save(
    mut source: impl Read,
    expected: Option<u64>,
    dir: &Path,
    song: &Song,
    q: Quality,
    lang: Lang,
    mut progress: impl FnMut(u64),
) -> Result<PathBuf, String> {
    let tr = |zh, en| crate::i18n::t(lang, zh, en).to_string();
    let bad = || tr("音源未提供完整音频", "Invalid or incomplete audio");
    let disk = || {
        tr(
            "无法写入，请检查目录权限和剩余空间",
            "Check folder permissions and free space",
        )
    };
    let mut head = [0u8; 12];
    source.read_exact(&mut head).map_err(|_| bad())?;
    let ext = format_of(&head).ok_or_else(bad)?;
    if q == Quality::Flac && ext != "flac" {
        return Err(tr(
            "当前音源没有 FLAC，请选择其他音质",
            "FLAC unavailable. Choose another quality.",
        ));
    }
    let base = format!("{} - {}", clean(&song.artist), clean(&song.title));
    let tmp = dir.join(format!(
        ".rustmusic-{}-{}.part",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let mut file = File::create_new(&tmp).map_err(|_| disk())?;
    let result = (|| {
        file.write_all(&head).map_err(|_| disk())?;
        let mut buf = [0; 65536];
        let mut n = 12u64;
        let mut last = 0;
        loop {
            let got = source.read(&mut buf).map_err(|_| bad())?;
            if got == 0 {
                break;
            }
            file.write_all(&buf[..got]).map_err(|_| disk())?;
            n += got as u64;
            if n - last >= 512 * 1024 {
                progress(n);
                last = n;
            }
        }
        if (n < 30000 && !song.id.starts_with("peer://")) || expected.is_some_and(|v| v != n) {
            return Err(bad());
        }
        file.sync_all().map_err(|_| disk())?;
        Ok(())
    })();
    drop(file);
    let result = result.and_then(|_| {
        for i in 0..1000 {
            let suffix = if i == 0 {
                String::new()
            } else {
                format!(" ({i})")
            };
            let path = dir.join(format!("{base}{suffix}.{ext}"));
            // Windows MoveFileW does not replace an existing destination.
            #[cfg(windows)]
            let moved = unsafe {
                use std::os::windows::ffi::OsStrExt;
                let wide = |p: &Path| {
                    p.as_os_str()
                        .encode_wide()
                        .chain(Some(0))
                        .collect::<Vec<u16>>()
                };
                #[link(name = "kernel32")]
                extern "system" {
                    fn MoveFileW(from: *const u16, to: *const u16) -> i32;
                }
                MoveFileW(wide(&tmp).as_ptr(), wide(&path).as_ptr()) != 0
            };
            #[cfg(not(windows))]
            let moved = fs::hard_link(&tmp, &path).is_ok();
            if moved {
                return Ok(path);
            }
            if !path.exists() {
                return Err(disk());
            }
        }
        Err(disk())
    });
    if result.is_err() || cfg!(not(windows)) {
        let _ = fs::remove_file(tmp);
    }
    result
}
pub fn download(
    song: &Song,
    quality: Quality,
    dir: &Path,
    lang: Lang,
    progress: impl FnMut(u64),
) -> Result<PathBuf, String> {
    let tr = |zh, en| crate::i18n::t(lang, zh, en).to_string();
    prepare(dir).map_err(|_| {
        tr(
            "下载目录不可用，请在设置中更换",
            "Select another download folder",
        )
    })?;
    if song.platform == crate::model::Platform::Local {
        let id = song
            .id
            .strip_prefix("peer://")
            .ok_or_else(|| tr("请使用原始本地文件", "Use the original file"))?;
        let data = resolver::peer::export(id)?;
        return save(
            &data[..],
            Some(data.len() as u64),
            dir,
            song,
            Quality::Q320k,
            lang,
            progress,
        );
    }
    let data = resolver::online_download(song, quality, progress)?;
    save(
        &data[..],
        Some(data.len() as u64),
        dir,
        song,
        quality,
        lang,
        |_| {},
    )
}

#[test]
fn independent_downloads() {
    let song = Song {
        platform: crate::model::Platform::Netease,
        id: "1".into(),
        title: "a:b?".into(),
        artist: "c/d".into(),
        album: String::new(),
        duration_secs: 2,
        kugou: None,
        cover_url: None,
    };
    let dir = std::env::temp_dir().join(format!("rust-download-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let mut bytes = vec![0u8; 32044];
    bytes[..12].copy_from_slice(b"RIFF    WAVE");
    let run = |n, q| save(bytes.as_slice(), Some(n), &dir, &song, q, Lang::Zh, |_| {});
    assert!(run(33000, Quality::Q320k).is_err());
    assert!(run(32044, Quality::Flac).is_err());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    let a = run(32044, Quality::Q320k).unwrap();
    let b = run(32044, Quality::Q128k).unwrap();
    assert!(a.ends_with("c_d - a_b_.wav"));
    assert_ne!(a, b);
    assert_eq!(fs::read(&a).unwrap(), bytes);
    assert_eq!(format_of(b"<html>error</html>"), None);
    fs::remove_file(a).unwrap();
    fs::remove_file(b).unwrap();
    fs::remove_dir(dir).unwrap();
}

#[test]
fn five_resolver_transfers_decode_and_save_on_windows() {
    use rodio::Source;
    let dir = std::env::temp_dir().join(format!(
        "rustmusic-signal-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    crate::resolver::verify_five_transfers(|song, download, data| {
        let bytes = if download {
            let path = save(
                data,
                Some(data.len() as u64),
                &dir,
                song,
                Quality::Q320k,
                Lang::Zh,
                |_| {},
            )
            .unwrap();
            let stored = fs::read(&path).unwrap();
            fs::remove_file(path).unwrap();
            assert_eq!(stored, data);
            stored
        } else {
            data.to_vec()
        };
        let decoder = rodio::Decoder::new(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(decoder.channels(), 1);
        assert_eq!(decoder.sample_rate(), 8000);
        let samples: Vec<_> = decoder.collect();
        assert_eq!(samples.len(), 48000);
        assert!(samples.iter().any(|v| *v > 100));
        eprintln!(
            "{:?} {} verified {} samples, {} bytes",
            song.platform,
            if download { "save" } else { "decode" },
            samples.len(),
            data.len()
        );
    });
    fs::remove_dir(dir).unwrap();
}
