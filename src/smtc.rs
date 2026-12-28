use crate::model::Song;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};
use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::Duration;

#[derive(Clone, Debug)]
pub enum SmtcEvent {
    Play,
    Pause,
    Toggle,
    Next,
    Prev,
    Stop,
    SeekBy(f64),
    SetPosition(f64),
}

pub struct SmtcController {
    controls: Option<MediaControls>,
}

impl SmtcController {
    pub fn new(frame: &eframe::Frame, tx: Sender<SmtcEvent>) -> Self {
        let hwnd = frame.window_handle().ok().and_then(|wh| match wh.as_raw() {
            RawWindowHandle::Win32(h) => Some(h.hwnd.get() as *mut std::ffi::c_void),
            _ => None,
        });

        let config = PlatformConfig {
            dbus_name: "rust_music",
            display_name: "Rust Music",
            hwnd,
        };

        let controls = MediaControls::new(config).ok().and_then(|mut mc| {
            let ok = mc
                .attach(move |ev| match ev {
                    MediaControlEvent::Play => {
                        let _ = tx.send(SmtcEvent::Play);
                    }
                    MediaControlEvent::Pause => {
                        let _ = tx.send(SmtcEvent::Pause);
                    }
                    MediaControlEvent::Toggle => {
                        let _ = tx.send(SmtcEvent::Toggle);
                    }
                    MediaControlEvent::Next => {
                        let _ = tx.send(SmtcEvent::Next);
                    }
                    MediaControlEvent::Previous => {
                        let _ = tx.send(SmtcEvent::Prev);
                    }
                    MediaControlEvent::Stop => {
                        let _ = tx.send(SmtcEvent::Stop);
                    }
                    MediaControlEvent::Seek(dir) => {
                        let delta = match dir {
                            SeekDirection::Forward => 10.0,
                            SeekDirection::Backward => -10.0,
                        };
                        let _ = tx.send(SmtcEvent::SeekBy(delta));
                    }
                    MediaControlEvent::SeekBy(dir, dur) => {
                        let delta = match dir {
                            SeekDirection::Forward => dur.as_secs_f64(),
                            SeekDirection::Backward => -dur.as_secs_f64(),
                        };
                        let _ = tx.send(SmtcEvent::SeekBy(delta));
                    }
                    MediaControlEvent::SetPosition(pos) => {
                        let _ = tx.send(SmtcEvent::SetPosition(pos.0.as_secs_f64()));
                    }
                    _ => {}
                })
                .is_ok();
            ok.then_some(mc)
        });

        Self { controls }
    }

    pub fn set_metadata(&mut self, song: &Song, cover_path: Option<&Path>, duration_secs: f64) {
        let Some(mc) = self.controls.as_mut() else {
            return;
        };
        let cover_url = cover_path
            .map(|p| {
                let norm = p.to_string_lossy().replace('\\', "/");
                format!("file:///{norm}")
            })
            .or_else(|| song.cover_url.clone());

        let dur = if duration_secs > 0.0 {
            Some(Duration::from_secs_f64(duration_secs))
        } else if song.duration_secs > 0 {
            Some(Duration::from_secs(song.duration_secs))
        } else {
            None
        };

        let _ = mc.set_metadata(MediaMetadata {
            title: Some(&song.title),
            artist: Some(&song.artist),
            album: (!song.album.is_empty()).then_some(song.album.as_str()),
            cover_url: cover_url.as_deref(),
            duration: dur,
        });
    }

    pub fn set_playback(&mut self, playing: bool, paused: bool, pos_secs: f64) {
        let Some(mc) = self.controls.as_mut() else {
            return;
        };
        let progress = Some(MediaPosition(Duration::from_secs_f64(pos_secs.max(0.0))));
        let state = if playing {
            MediaPlayback::Playing { progress }
        } else if paused {
            MediaPlayback::Paused { progress }
        } else {
            MediaPlayback::Stopped
        };
        let _ = mc.set_playback(state);
    }
}
