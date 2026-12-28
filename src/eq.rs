use rodio::{source::SeekError, Source};
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub enabled: bool,
    pub bands: [i8; 10],
    pub preamp: i8,
}
pub type Control = Arc<Mutex<Settings>>;
const HZ: [f64; 10] = [
    31., 63., 125., 250., 500., 1000., 2000., 4000., 8000., 16000.,
];

// Normalized peaking biquad coefficients, with separate delay lines per channel.
#[derive(Clone, Copy, Default)]
struct Peak {
    b0: f64,
    b1: f64,
    b2: f64,
    a2: f64,
}
impl Peak {
    fn new(hz: f64, rate: u32, db: f64) -> Self {
        if hz >= rate as f64 * 0.49 || db == 0. {
            return Self {
                b0: 1.,
                ..Default::default()
            };
        }
        let w = std::f64::consts::TAU * hz / rate as f64;
        let a = 10f64.powf(db / 40.);
        let alpha = w.sin() / (2. * 1.4);
        let norm = 1. + alpha / a;
        Self {
            b0: (1. + alpha * a) / norm,
            b1: -2. * w.cos() / norm,
            b2: (1. - alpha * a) / norm,
            a2: (1. - alpha / a) / norm,
        }
    }
    fn apply(self, x: f64, z: &mut [f64; 2]) -> f64 {
        let y = self.b0 * x + z[0];
        z[0] = self.b1 * (x - y) + z[1];
        z[1] = self.b2 * x - self.a2 * y;
        y
    }
}
pub struct Equalizer<S> {
    input: S,
    control: Control,
    target: Settings,
    filters: [Peak; 10],
    memory: Vec<[[f64; 2]; 10]>,
    channel: usize,
    remaining: usize,
    level: f64,
    gains: [f64; 11],
}
impl<S: Source<Item = f32>> Equalizer<S> {
    pub fn new(input: S, control: Control) -> Self {
        let channels = input.channels() as usize;
        let mut eq = Self {
            input,
            control,
            target: Settings::default(),
            filters: [Peak::default(); 10],
            memory: vec![[[0.; 2]; 10]; channels],
            channel: 0,
            remaining: 0,
            level: 1.,
            gains: [0.; 11],
        };
        eq.refresh(true);
        eq
    }
    fn refresh(&mut self, initial: bool) {
        if let Ok(value) = self.control.try_lock() {
            self.target = *value
        }
        let cfg = if self.target.enabled {
            self.target
        } else {
            Settings::default()
        };
        let rate = self.input.sample_rate();
        for (i, gain) in self.gains.iter_mut().enumerate() {
            let db = (*cfg.bands.get(i).unwrap_or(&cfg.preamp)).clamp(-12, 12) as f64;
            if !initial && *gain == db {
                continue;
            }
            *gain = if initial {
                db
            } else {
                db.clamp(*gain - 0.5, *gain + 0.5)
            };
            if i == 10 {
                self.level = 10f64.powf(*gain / 20.)
            } else {
                self.filters[i] = Peak::new(HZ[i], rate, *gain);
                if *gain == 0. {
                    for mem in &mut self.memory {
                        mem[i] = [0.; 2]
                    }
                }
            }
        }
        self.remaining = 128;
    }
}
impl<S: Source<Item = f32>> Iterator for Equalizer<S> {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        let mut x = self.input.next()? as f64;
        if self.channel == 0 {
            if self.remaining == 0 {
                self.refresh(false)
            }
            self.remaining -= 1;
        }
        let mem = &mut self.memory[self.channel];
        for (f, z) in self.filters.iter().zip(mem) {
            if f.b0 != 1. {
                x = f.apply(x, z)
            }
        }
        self.channel = (self.channel + 1) % self.memory.len();
        Some((x * self.level).clamp(-1., 1.) as f32)
    }
}
impl<S: Source<Item = f32>> Source for Equalizer<S> {
    fn current_frame_len(&self) -> Option<usize> {
        self.input.current_frame_len()
    }
    fn channels(&self) -> u16 {
        self.input.channels()
    }
    fn sample_rate(&self) -> u32 {
        self.input.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.input.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.input.try_seek(pos)?;
        self.memory.fill([[0.; 2]; 10]);
        self.channel = 0;
        Ok(())
    }
}
#[test]
fn live_stereo() {
    let c = Control::default();
    let samples: Vec<f32> = (0..9600)
        .flat_map(|i| [(i as f32 * std::f32::consts::TAU / 48.).sin() * 0.1, 0.])
        .collect();
    let mut eq = Equalizer::new(
        rodio::buffer::SamplesBuffer::new(2, 48000, samples.clone()),
        c.clone(),
    );
    assert_eq!(eq.by_ref().take(4800).collect::<Vec<_>>(), samples[..4800]);
    {
        let mut v = c.lock().unwrap();
        v.enabled = true;
        v.bands[5] = 6;
    }
    let out: Vec<_> = eq.skip(9600).collect();
    assert!(out.iter().skip(1).step_by(2).all(|v| *v == 0.));
    let peak = out.into_iter().fold(0f32, f32::max);
    assert!((peak - 0.2).abs() < 0.005);
}
