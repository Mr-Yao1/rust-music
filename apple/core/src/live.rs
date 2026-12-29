//! The Swift audio worker owns each handle. It is never called on the render thread.
use super::resolver::stream::Reader;
use std::{
    ffi::c_void,
    io::ErrorKind,
    panic::{catch_unwind, AssertUnwindSafe},
};
use symphonia::core::{
    audio::SampleBuffer,
    codecs::Decoder,
    errors::Error,
    formats::FormatReader,
    io::{MediaSource, MediaSourceStream},
};
impl MediaSource for Reader {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        None
    }
}
struct Audio {
    file: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    id: u32,
    rate: u32,
    channels: usize,
    pending: std::vec::IntoIter<f32>,
}
impl Audio {
    fn open(id: u64) -> Option<Self> {
        let reader = super::resolver::stream::open(id)?;
        Self::start(reader)
    }
    fn start(reader: Reader) -> Option<Self> {
        let mss = MediaSourceStream::new(Box::new(reader), Default::default());
        let file = symphonia::default::get_probe()
            .format(
                &Default::default(),
                mss,
                &Default::default(),
                &Default::default(),
            )
            .ok()?
            .format;
        let track = file.default_track()?;
        let params = &track.codec_params;
        let channels = params.channels?.count();
        let rate = params.sample_rate?;
        if !(1..=2).contains(&channels) || !(8000..=192000).contains(&rate) {
            return None;
        }
        let decoder = symphonia::default::get_codecs()
            .make(params, &Default::default())
            .ok()?;
        Some(Self {
            id: track.id,
            decoder,
            rate,
            channels,
            file,
            pending: vec![].into_iter(),
        })
    }
    fn fill(&mut self, out: &mut [f32]) -> i32 {
        let mut i = 0;
        while i < out.len() {
            if let Some(sample) = self.pending.next() {
                out[i] = sample;
                i += 1;
                continue;
            }
            let packet = match self.file.next_packet() {
                Ok(p) if p.track_id() == self.id => p,
                Ok(_) => continue,
                Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
                Err(_) => return -1,
            };
            let Ok(frame) = self.decoder.decode(&packet) else {
                return -1;
            };
            if frame.spec().rate != self.rate
                || frame.spec().channels.count() != self.channels
                || frame.frames() == 0
            {
                return -1;
            }
            let mut block = SampleBuffer::<f32>::new(frame.frames() as u64, *frame.spec());
            block.copy_interleaved_ref(frame);
            self.pending = block.samples().to_vec().into_iter();
        }
        (i / self.channels) as i32
    }
}
#[no_mangle]
pub unsafe extern "C" fn rm_pcm_open(id: u64, rate: *mut u32, channels: *mut u32) -> *mut c_void {
    if rate.is_null() || channels.is_null() {
        return std::ptr::null_mut();
    }
    catch_unwind(|| {
        let Some(audio) = Audio::open(id) else {
            return std::ptr::null_mut();
        };
        *rate = audio.rate;
        *channels = audio.channels as u32;
        Box::into_raw(Box::new(audio)).cast()
    })
    .unwrap_or(std::ptr::null_mut())
}
#[no_mangle]
pub unsafe extern "C" fn rm_pcm_read(handle: *mut c_void, out: *mut f32, frames: u32) -> i32 {
    if handle.is_null() || out.is_null() || frames > 65536 {
        return -1;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let a = &mut *handle.cast::<Audio>();
        a.fill(std::slice::from_raw_parts_mut(
            out,
            frames as usize * a.channels,
        ))
    }))
    .unwrap_or(-1)
}
#[no_mangle]
pub unsafe extern "C" fn rm_pcm_close(handle: *mut c_void) {
    if !handle.is_null() {
        drop(Box::from_raw(handle.cast::<Audio>()))
    }
}

#[test]
fn pcm_feed_reaches_eof_with_correct_frame_count() {
    let mut pipe = Audio::start(super::resolver::stream::silent_reader()).unwrap();
    let mut block = vec![0.; 8192];
    let mut frames = 0;
    loop {
        let n = pipe.fill(&mut block);
        assert!(n >= 0);
        if n == 0 {
            break;
        }
        frames += n;
        assert!(block.iter().all(|v| *v == 0.));
    }
    assert_eq!(frames, 8 * 8000);
}
