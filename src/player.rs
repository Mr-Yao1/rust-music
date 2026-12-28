use rodio::{Decoder, OutputStream, Sink, Source};
use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

enum AudioCmd {
    PlayFile(PathBuf, f32),
    Pause,
    Resume,
    Stop,
    SetVolume(f32),
    Seek(f64),
}

#[derive(Clone, Default)]
pub struct AudioSnapshot {
    pub is_playing: bool,
    pub is_paused: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub finished: bool,
    pub error: Option<String>,
}

pub struct AudioEngine {
    pub eq: crate::eq::Control,
    tx: Sender<AudioCmd>,
    snap: Arc<Mutex<AudioSnapshot>>,
}

impl AudioEngine {
    pub fn new(initial_volume: f32) -> Self {
        let eq = crate::eq::Control::default();
        let control = eq.clone();
        let (tx, rx) = channel::<AudioCmd>();
        let snap = Arc::new(Mutex::new(AudioSnapshot::default()));
        let snap_bg = Arc::clone(&snap);

        thread::Builder::new()
            .name("audio-engine".to_string())
            .spawn(move || {
                let Ok((_stream, handle)) = OutputStream::try_default() else {
                    if let Ok(mut s) = snap_bg.lock() {
                        s.error = Some("无法打开音频输出设备".to_string());
                    }
                    return;
                };
                let mut sink: Option<Sink> = None;
                let mut volume = initial_volume.clamp(0.0, 1.0);
                let _ = volume;
                let mut duration_secs = 0.0;
                let mut ended_reported = false;

                loop {
                    // Drain commands quickly without starving playback updates
                    loop {
                        match rx.try_recv() {
                            Ok(AudioCmd::PlayFile(path, vol)) => {
                                volume = vol.clamp(0.0, 1.0);
                                ended_reported = false;
                                if let Some(old) = sink.take() {
                                    old.stop();
                                }
                                match File::open(&path) {
                                    Ok(file) => match Decoder::new(BufReader::new(file)) {
                                        Ok(decoder) => {
                                            duration_secs = decoder
                                                .total_duration()
                                                .map(|d| d.as_secs_f64())
                                                .unwrap_or(0.0);
                                            match Sink::try_new(&handle) {
                                                Ok(new_sink) => {
                                                    new_sink.set_volume(volume);
                                                    new_sink.append(crate::eq::Equalizer::new(
                                                        decoder.convert_samples::<f32>(),
                                                        control.clone(),
                                                    ));
                                                    new_sink.play();
                                                    sink = Some(new_sink);
                                                    if let Ok(mut s) = snap_bg.lock() {
                                                        s.is_playing = true;
                                                        s.is_paused = false;
                                                        s.position_secs = 0.0;
                                                        s.duration_secs = duration_secs;
                                                        s.finished = false;
                                                        s.error = None;
                                                    }
                                                }
                                                Err(e) => {
                                                    if let Ok(mut s) = snap_bg.lock() {
                                                        s.error =
                                                            Some(format!("创建音轨失败: {e}"));
                                                        s.is_playing = false;
                                                    }
                                                }
                                            }
                                        }
                                        Err(e) => {
                                            if let Ok(mut s) = snap_bg.lock() {
                                                s.error = Some(format!("解码音频失败: {e}"));
                                                s.is_playing = false;
                                            }
                                        }
                                    },
                                    Err(e) => {
                                        if let Ok(mut s) = snap_bg.lock() {
                                            s.error = Some(format!("打开缓存文件失败: {e}"));
                                            s.is_playing = false;
                                        }
                                    }
                                }
                            }
                            Ok(AudioCmd::Pause) => {
                                if let Some(sk) = &sink {
                                    sk.pause();
                                    if let Ok(mut s) = snap_bg.lock() {
                                        s.is_paused = true;
                                        s.is_playing = false;
                                    }
                                }
                            }
                            Ok(AudioCmd::Resume) => {
                                if let Some(sk) = &sink {
                                    sk.play();
                                    if let Ok(mut s) = snap_bg.lock() {
                                        s.is_paused = false;
                                        s.is_playing = true;
                                    }
                                }
                            }
                            Ok(AudioCmd::Stop) => {
                                if let Some(old) = sink.take() {
                                    old.stop();
                                }
                                ended_reported = true;
                                if let Ok(mut s) = snap_bg.lock() {
                                    s.is_playing = false;
                                    s.is_paused = false;
                                    s.position_secs = 0.0;
                                    s.duration_secs = 0.0;
                                    s.finished = false;
                                }
                            }
                            Ok(AudioCmd::SetVolume(v)) => {
                                volume = v.clamp(0.0, 1.0);
                                if let Some(sk) = &sink {
                                    sk.set_volume(volume);
                                }
                            }
                            Ok(AudioCmd::Seek(secs)) => {
                                if let Some(sk) = &sink {
                                    let clamped = secs.max(0.0);
                                    let _ = sk.try_seek(Duration::from_secs_f64(clamped));
                                    if let Ok(mut s) = snap_bg.lock() {
                                        s.position_secs = clamped;
                                    }
                                }
                            }
                            Err(_) => break,
                        }
                    }

                    if let Some(sk) = &sink {
                        let empty = sk.empty();
                        let pos = sk.get_pos().as_secs_f64();
                        let paused = sk.is_paused();
                        if let Ok(mut s) = snap_bg.lock() {
                            s.position_secs = pos;
                            s.duration_secs = duration_secs;
                            s.is_paused = paused;
                            s.is_playing = !empty && !paused;
                            if empty && !ended_reported {
                                ended_reported = true;
                                s.finished = true;
                                s.is_playing = false;
                            }
                        }
                    }

                    thread::sleep(Duration::from_millis(80));
                }
            })
            .expect("spawn audio thread");

        Self { eq, tx, snap }
    }

    pub fn play_file(&self, path: PathBuf, volume: f32) {
        let _ = self.tx.send(AudioCmd::PlayFile(path, volume));
    }

    pub fn pause(&self) {
        let _ = self.tx.send(AudioCmd::Pause);
    }

    pub fn resume(&self) {
        let _ = self.tx.send(AudioCmd::Resume);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(AudioCmd::Stop);
    }

    pub fn set_volume(&self, vol: f32) {
        let _ = self.tx.send(AudioCmd::SetVolume(vol));
    }

    pub fn seek(&self, secs: f64) {
        let _ = self.tx.send(AudioCmd::Seek(secs));
    }

    pub fn snapshot(&self) -> AudioSnapshot {
        self.snap.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn clear_finished(&self) {
        if let Ok(mut s) = self.snap.lock() {
            s.finished = false;
        }
    }
}
