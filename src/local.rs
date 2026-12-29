use crate::{
    model::{Platform, Song},
    storage,
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

fn supported(p: &Path) -> bool {
    p.extension().and_then(|x| x.to_str()).is_some_and(|ext| {
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "mp3" | "flac" | "wav" | "m4a" | "ogg"
        )
    })
}
fn track(path: PathBuf) -> Option<Song> {
    if !supported(&path) || !path.is_absolute() || !path.is_file() {
        return None;
    }
    let id = path.to_str()?.to_string();
    let title = path.file_stem()?.to_string_lossy().into_owned();
    let mut song = Song {
        platform: Platform::Local,
        id,
        title,
        artist: "本地音乐".into(),
        album: String::new(),
        duration_secs: 0,
        kugou: None,
        cover_url: None,
    };
    use symphonia::core::{io::MediaSourceStream, meta::StandardTagKey, probe::Hint};
    let stream = MediaSourceStream::new(Box::new(fs::File::open(path).ok()?), Default::default());
    let mut probe = symphonia::default::get_probe()
        .format(
            &Hint::new(),
            stream,
            &Default::default(),
            &Default::default(),
        )
        .ok()?;
    let params = &probe.format.default_track()?.codec_params;
    if let Some((tb, n)) = params.time_base.zip(params.n_frames) {
        song.duration_secs = tb.calc_time(n).seconds;
    }
    let mut tags = |m: &symphonia::core::meta::MetadataRevision| {
        for t in m.tags() {
            let value = t.value.to_string();
            if value.trim().is_empty() {
                continue;
            }
            match t.std_key {
                Some(StandardTagKey::TrackTitle) => song.title = value,
                Some(StandardTagKey::Artist) => song.artist = value,
                Some(StandardTagKey::Album) => song.album = value,
                _ => {}
            }
        }
    };
    if let Some(metadata) = probe.metadata.get() {
        if let Some(meta) = metadata.current() {
            tags(meta)
        }
    }
    if let Some(meta) = probe.format.metadata().current() {
        tags(meta)
    }
    Some(song)
}
pub fn tracks(paths: Vec<PathBuf>) -> Vec<Song> {
    paths.into_iter().filter_map(track).collect()
}

// Scope the lock and open requests to this installation, including while hidden in the tray.
pub fn launch() -> Option<(Option<fs::File>, Vec<PathBuf>)> {
    let files: Vec<_> = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .filter(|p| supported(p))
        .filter_map(|p| std::path::absolute(p).ok())
        .collect();
    storage::ensure_dirs();
    let dir = storage::app_dir();
    if let Ok(lock) = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("instance.lock"))
    {
        match lock.try_lock() {
            Ok(()) => return Some((Some(lock), files)),
            Err(std::fs::TryLockError::WouldBlock) => {
                let inbox = dir.join("open");
                let _ = fs::create_dir_all(&inbox);
                let tmp = inbox.join(format!("{}.tmp", std::process::id()));
                if let Ok(bytes) = serde_json::to_vec(&files) {
                    if fs::File::create(&tmp)
                        .and_then(|mut f| f.write_all(&bytes))
                        .and_then(|_| fs::rename(&tmp, tmp.with_extension("json")))
                        .is_ok()
                    {
                        return None;
                    }
                }
            }
            _ => {}
        }
    }
    Some((None, files))
}
pub fn pending() -> Option<Vec<PathBuf>> {
    let dir = storage::app_dir().join("open");
    let entries = fs::read_dir(dir).ok()?;
    let mut result = None;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().is_none_or(|x| x != "json")
            || !p
                .file_stem()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.parse::<u32>().is_ok())
        {
            continue;
        }
        if !entry.metadata().is_ok_and(|m| m.len() < 4 * 1024 * 1024) {
            continue;
        }
        if let Ok(data) = fs::read(&p) {
            if let Ok(paths) = serde_json::from_slice::<Vec<PathBuf>>(&data) {
                if fs::remove_file(p).is_ok() {
                    result.get_or_insert_with(Vec::new).extend(paths)
                }
            }
        }
    }
    result
}
#[cfg(windows)]
pub fn pick() -> Result<Vec<PathBuf>, ()> {
    use windows::{
        core::w,
        Win32::{Foundation::*, System::Com::*, UI::Shell::*},
    };
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|_| ())?;
        let result = (|| -> windows::core::Result<_> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(
                dialog.GetOptions()?
                    | FOS_FORCEFILESYSTEM
                    | FOS_ALLOWMULTISELECT
                    | FOS_FILEMUSTEXIST,
            )?;
            dialog.SetFileTypes(&[Common::COMDLG_FILTERSPEC {
                pszName: w!("音乐文件"),
                pszSpec: w!("*.mp3;*.flac;*.wav;*.m4a;*.ogg"),
            }])?;
            if let Err(e) = dialog.Show(HWND::default()) {
                if e.code() == ERROR_CANCELLED.to_hresult() {
                    return Ok(Vec::new());
                }
                return Err(e);
            }
            let items = dialog.GetResults()?;
            let mut paths = Vec::new();
            for i in 0..items.GetCount()? {
                let p = items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
                let path = p.to_string();
                CoTaskMemFree(Some(p.0.cast()));
                if let Ok(s) = path {
                    paths.push(PathBuf::from(s))
                }
            }
            Ok(paths)
        })();
        CoUninitialize();
        result.map_err(|_| ())
    }
}
#[cfg(not(windows))]
pub fn pick() -> Result<Vec<PathBuf>, ()> {
    Err(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;
    #[test]
    fn opens_local_file_without_network() {
        let path = std::env::temp_dir().join(format!("Rust Music 本地 {}.WAV", std::process::id()));
        let mut bytes =
            b"RIFF....WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data...."
                .to_vec();
        bytes[4..8].copy_from_slice(&16036u32.to_le_bytes());
        bytes[40..44].copy_from_slice(&16000u32.to_le_bytes());
        bytes.resize(16044, 0);
        fs::write(&path, &bytes).unwrap();
        let song = track(path.clone()).unwrap();
        assert_eq!(song.duration_secs, 1);
        assert_eq!(song.platform, Platform::Local);
        let (file, _) =
            crate::resolver::fetch_audio_file(&song, crate::model::Quality::Flac).unwrap();
        assert_eq!(file, path);
        let decoder = rodio::Decoder::new(BufReader::new(fs::File::open(file).unwrap())).unwrap();
        assert_eq!(decoder.count(), 8000);
        assert_eq!(bytes, fs::read(&path).unwrap());
        fs::remove_file(path).unwrap();
        assert!(crate::resolver::fetch_audio_file(&song, crate::model::Quality::Flac).is_err());
    }
    #[test]
    fn cores_in_sync() {
        macro_rules! identical {
            ($file:literal) => {
                assert_eq!(
                    include_bytes!($file),
                    include_bytes!(concat!("../android/src/", $file))
                );
                assert_eq!(
                    include_bytes!($file),
                    include_bytes!(concat!("../apple/core/src/", $file))
                );
            };
        }
        identical!("public_mesh.rs");
        identical!("public_mesh/network.rs");
        identical!("public_mesh/wire.rs");
        identical!("public_mesh/transfer.rs");
        identical!("public_mesh/discovery.rs");
        identical!("public_mesh/tests.rs");
        identical!("peer.rs");
        identical!("peer/wire.rs");
        identical!("peer/library.rs");
        identical!("peer/transport.rs");
        identical!("peer/transfer.rs");
        identical!("peer/traffic.rs");
        identical!("peer/swarm.rs");
        identical!("peer/discovery.rs");
        identical!("peer/tests.rs");
        assert_eq!(
            include_bytes!("community.rs"),
            include_bytes!("../android/src/community.rs")
        );
        assert_eq!(
            include_bytes!("community.rs"),
            include_bytes!("../apple/core/src/community.rs")
        );
        assert_eq!(
            include_bytes!("stream.rs"),
            include_bytes!("../android/src/stream.rs")
        );
        assert_eq!(
            include_bytes!("stream.rs"),
            include_bytes!("../apple/core/src/stream.rs")
        );
        assert_eq!(
            include_bytes!("prewarm.rs"),
            include_bytes!("../android/src/prewarm.rs")
        );
        assert_eq!(
            include_bytes!("prewarm.rs"),
            include_bytes!("../apple/core/src/prewarm.rs")
        );
        assert!(
            include_bytes!("search_more.rs").as_slice()
                == include_bytes!("../android/src/search_more.rs").as_slice()
        );
        assert!(
            include_bytes!("search_more.rs").as_slice()
                == include_bytes!("../apple/core/src/search_more.rs").as_slice()
        );
        assert!(
            include_bytes!("keynata.rs").as_slice()
                == include_bytes!("../android/src/keynata.rs").as_slice()
        );
        assert!(
            include_bytes!("keynata.rs").as_slice()
                == include_bytes!("../apple/core/src/keynata.rs").as_slice()
        );
        assert!(
            include_bytes!("jukebox.rs").as_slice()
                == include_bytes!("../android/src/jukebox.rs").as_slice()
        );
        assert!(
            include_bytes!("jukebox.rs").as_slice()
                == include_bytes!("../apple/core/src/jukebox.rs").as_slice()
        );
        assert!(
            include_bytes!("jukebox.tsv").as_slice()
                == include_bytes!("../android/src/jukebox.tsv").as_slice()
        );
        assert!(
            include_bytes!("jukebox.tsv").as_slice()
                == include_bytes!("../apple/core/src/jukebox.tsv").as_slice()
        );
        assert!(
            include_bytes!("ccmixter.rs").as_slice()
                == include_bytes!("../android/src/ccmixter.rs").as_slice()
        );
        assert!(
            include_bytes!("ccmixter.rs").as_slice()
                == include_bytes!("../apple/core/src/ccmixter.rs").as_slice()
        );
        assert!(
            include_bytes!("failures.rs").as_slice()
                == include_bytes!("../android/src/failures.rs").as_slice()
        );
        assert!(
            include_bytes!("failures.rs").as_slice()
                == include_bytes!("../apple/core/src/failures.rs").as_slice()
        );
        assert!(
            include_bytes!("search.rs").as_slice()
                == include_bytes!("../android/src/search.rs").as_slice()
        );
        assert!(
            include_bytes!("search.rs").as_slice()
                == include_bytes!("../apple/core/src/search.rs").as_slice()
        );
        assert_eq!(
            include_bytes!("sources.rs"),
            include_bytes!("../android/src/sources.rs")
        );
        assert_eq!(
            include_bytes!("sources.rs"),
            include_bytes!("../apple/core/src/sources.rs")
        );
        assert_eq!(
            include_bytes!("artist_audio.rs"),
            include_bytes!("../android/src/artist_audio.rs")
        );
        assert_eq!(
            include_bytes!("artist_audio.rs"),
            include_bytes!("../apple/core/src/artist_audio.rs")
        );
        assert_eq!(
            include_bytes!("public_audio.rs"),
            include_bytes!("../android/src/public_audio.rs")
        );
        assert_eq!(
            include_bytes!("public_audio.rs"),
            include_bytes!("../apple/core/src/public_audio.rs")
        );
        assert_eq!(
            include_bytes!("libraries.rs"),
            include_bytes!("../android/src/libraries.rs")
        );
        assert_eq!(
            include_bytes!("libraries.rs"),
            include_bytes!("../apple/core/src/libraries.rs")
        );
        assert_eq!(
            include_bytes!("playback.rs"),
            include_bytes!("../android/src/playback.rs")
        );
        assert_eq!(
            include_bytes!("playback.rs"),
            include_bytes!("../apple/core/src/playback.rs")
        );
    }
}
