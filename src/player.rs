use rodio::{Decoder, OutputStream, Sink, Source};
use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

enum AudioCmd {
    PlayFile(PathBuf, f32, u64),
    Early(u64, f32, u64),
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
                let mut live: Option<(u64, Arc<AtomicU64>)> = None;
                let mut validating = false;

                loop {
                    // Drain commands quickly without starving playback updates
                    loop {
                        match rx.try_recv() {
                            Ok(AudioCmd::Early(id, vol, secs)) => {
                                let Some(reader) = crate::resolver::stream::open(id) else {
                                    continue;
                                };
                                let Some(dec) = Progressive::new(reader, Duration::from_secs(secs))
                                else {
                                    continue;
                                };
                                let Ok(sk) = Sink::try_new(&handle) else {
                                    continue;
                                };
                                if let Some(old) = sink.take() {
                                    old.stop()
                                }
                                volume = vol.clamp(0., 1.);
                                duration_secs = secs as f64;
                                live = Some((id, dec.clock.clone()));
                                validating = true;
                                ended_reported = false;
                                sk.set_volume(volume);
                                sk.append(crate::eq::Equalizer::new(dec, control.clone()));
                                sk.play();
                                sink = Some(sk);
                                if let Ok(mut s) = snap_bg.lock() {
                                    *s = AudioSnapshot {
                                        is_playing: true,
                                        duration_secs,
                                        ..Default::default()
                                    }
                                }
                            }
                            Ok(AudioCmd::PlayFile(path, vol, stream)) => {
                                validating = false;
                                if stream != 0
                                    && live.as_ref().is_some_and(|(id, _)| *id == stream)
                                    && sink.as_ref().is_some_and(|s| !s.empty())
                                {
                                    continue;
                                }
                                live = None;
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
                                live = None;
                                validating = false;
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
                        let pos = live.as_ref().map_or_else(
                            || sk.get_pos().as_secs_f64(),
                            |(_, clock)| clock.load(Ordering::Relaxed) as f64 / 1000.,
                        );
                        let paused = sk.is_paused();
                        if let Ok(mut s) = snap_bg.lock() {
                            s.position_secs = pos;
                            s.duration_secs = duration_secs;
                            s.is_paused = paused;
                            s.is_playing = !empty && !paused;
                            if empty && !ended_reported && !validating {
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

    pub fn early(&self, id: u64, vol: f32, secs: u64) {
        let _ = self.tx.send(AudioCmd::Early(id, vol, secs));
    }
    pub fn play_file(&self, path: PathBuf, volume: f32, stream: u64) {
        let _ = self.tx.send(AudioCmd::PlayFile(path, volume, stream));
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

// The audio callback must never wait for the network or a file seek. Decode
// into a small bounded queue, keeping playback time still during underruns.
use std::sync::atomic::{AtomicU64, Ordering};
struct Progressive {
    rx: std::sync::mpsc::Receiver<(u64, Vec<f32>)>,
    seek: Sender<(u64, Duration)>,
    serial: u64,
    rate: u32,
    channels: u16,
    duration: Duration,
    block: std::vec::IntoIter<f32>,
    clock: Arc<AtomicU64>,
    played: u64,
    silence: usize,
}
impl Progressive {
    fn new(reader: crate::resolver::stream::Reader, duration: Duration) -> Option<Self> {
        let mut dec = Decoder::new(BufReader::new(reader)).ok()?;
        let rate = dec.sample_rate();
        let channels = dec.channels();
        let (tx, rx) = std::sync::mpsc::sync_channel(12);
        let (seek, control) = channel::<(u64, Duration)>();
        thread::Builder::new()
            .name("stream-decode".into())
            .spawn(move || {
                let mut serial = 0;
                loop {
                    while let Ok((n, to)) = control.try_recv() {
                        serial = n;
                        if dec.try_seek(to).is_err() {
                            return;
                        }
                    }
                    let data: Vec<_> = dec
                        .by_ref()
                        .take(2048 * channels as usize)
                        .map(|v| v as f32 / 32768.)
                        .collect();
                    if data.is_empty() || tx.send((serial, data)).is_err() {
                        return;
                    }
                }
            })
            .ok()?;
        Some(Self {
            rx,
            seek,
            serial: 0,
            rate,
            channels,
            duration,
            block: vec![].into_iter(),
            clock: Arc::new(AtomicU64::new(0)),
            played: 0,
            silence: 0,
        })
    }
    fn tick(&self) {
        self.clock.store(
            self.played * 1000 / (self.rate as u64 * self.channels as u64),
            Ordering::Relaxed,
        )
    }
}
impl Iterator for Progressive {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        loop {
            if self.silence > 0 {
                self.silence -= 1;
                return Some(0.);
            }
            if let Some(v) = self.block.next() {
                self.played += 1;
                if self.played % 1024 == 0 {
                    self.tick()
                }
                return Some(v);
            }
            match self.rx.try_recv() {
                Ok((n, b)) if n == self.serial => self.block = b.into_iter(),
                Ok(_) => continue,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.silence = 128 * self.channels as usize;
                }
                Err(_) => return None,
            }
        }
    }
}
impl Source for Progressive {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn channels(&self) -> u16 {
        self.channels
    }
    fn total_duration(&self) -> Option<Duration> {
        Some(self.duration)
    }
    fn try_seek(&mut self, to: Duration) -> Result<(), rodio::source::SeekError> {
        let to = to.min(self.duration);
        self.serial += 1;
        self.block = vec![].into_iter();
        self.played = (to.as_secs_f64() * f64::from(self.rate) * f64::from(self.channels)) as u64;
        self.tick();
        self.seek
            .send((self.serial, to))
            .map_err(|_| rodio::source::SeekError::NotSupported {
                underlying_source: "stream",
            })
    }
}

#[test]
fn progressive_decodes_and_seeks_without_output_device() {
    let reader = crate::resolver::stream::silent_reader();
    let mut src = Progressive::new(reader, Duration::from_secs(8)).unwrap();
    assert_eq!((src.channels(), src.sample_rate()), (1, 8000));
    src.try_seek(Duration::from_secs(2)).unwrap();
    let start = std::time::Instant::now();
    while src.clock.load(Ordering::Relaxed) < 2200 {
        assert!(start.elapsed() < Duration::from_secs(3));
        assert_eq!(src.next(), Some(0.));
        if src.silence > 0 {
            thread::yield_now()
        }
    }
}
