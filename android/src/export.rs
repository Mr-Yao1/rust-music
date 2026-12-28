use crate::{
    model::{Platform, Quality, Song},
    resolver,
};
use serde_json::Value;
use shine_rs::{Mp3Encoder, Mp3EncoderConfig, StereoMode};
use std::{
    fs::{self, File},
    io::{BufWriter, ErrorKind, Read, Write},
    path::Path,
};
use symphonia::core::{audio::SampleBuffer, errors::Error, io::MediaSourceStream, probe::Hint};

pub fn run(arg: &Value) -> Result<Value, String> {
    let song: Song = serde_json::from_value(arg["song"].clone()).map_err(|_| "无效曲目")?;
    let kbps = arg["kbps"].as_u64().ok_or("缺少音质选项")?;
    if !matches!(kbps, 0 | 128 | 192 | 256 | 320) {
        return Err("不支持的下载音质".into());
    }
    let src = Path::new(arg["source"].as_str().ok_or("缺少音频文件")?);
    let dst = Path::new(arg["target"].as_str().ok_or("缺少输出文件")?);
    let cache = crate::ROOT
        .get()
        .unwrap()
        .parent()
        .ok_or("无效目录")?
        .join("cache");
    if src == dst
        || [src, dst]
            .iter()
            .any(|p| p.parent() != Some(cache.as_path()) || !p.is_file())
    {
        return Err("临时文件不可用".into());
    }
    if song.platform != Platform::Local {
        let q = match kbps {
            0 => Quality::Flac,
            128 => Quality::Q128k,
            _ => Quality::Q320k,
        };
        resolver::download_source(&song, q, src).map_err(|_| "下载失败，请检查网络或音源")?;
    }
    if kbps == 0 {
        let mut header = [0; 4];
        if File::open(src)
            .and_then(|mut f| f.read_exact(&mut header))
            .is_err()
            || &header != b"fLaC"
        {
            return Err("没有可用的 FLAC 原文件，请将下载格式改为 MP3".into());
        }
        probe(src)?;
        fs::copy(src, dst).map_err(|_| "保存失败，请检查空间")?;
    } else {
        encode(src, dst, kbps as u32)?;
    }
    Ok(serde_json::json!({"ok":true}))
}
fn probe(path: &Path) -> Result<Box<dyn symphonia::core::formats::FormatReader>, String> {
    let file = File::open(path).map_err(|_| "无法读取音频")?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    symphonia::default::get_probe()
        .format(
            &Hint::new(),
            stream,
            &Default::default(),
            &Default::default(),
        )
        .map(|p| p.format)
        .map_err(|_| "无法识别音频格式".into())
}
fn encode(src: &Path, dst: &Path, kbps: u32) -> Result<(), String> {
    let mut media = probe(src)?;
    let track = media.default_track().ok_or("没有音轨")?;
    let id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &Default::default())
        .map_err(|_| "不支持的音频编码")?;
    let disk = |_: std::io::Error| "保存失败，请检查空间";
    let mut writer = BufWriter::new(File::create(dst).map_err(disk)?);
    let mut encoder: Option<Mp3Encoder> = None;
    let mut source_rate = 0;
    let mut out_rate = 0;
    let mut phase = 0u64;
    let mut previous = None;
    let mut pcm = Vec::new();
    loop {
        let packet = match media.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(_) => return Err("音频文件不完整".into()),
        };
        if packet.track_id() != id {
            continue;
        }
        let buf = decoder.decode(&packet).map_err(|_| "音频解码失败")?;
        let spec = *buf.spec();
        let channels = spec.channels.count();
        if !(1..=2).contains(&channels) || !(8000..=192000).contains(&spec.rate) {
            return Err("不支持此声道数或采样率".into());
        }
        if buf.frames() == 0 {
            continue;
        }
        if encoder.is_none() {
            source_rate = spec.rate as u64;
            out_rate = match source_rate {
                44100 | 22050 | 11025 | 88200 | 176400 => 44100,
                32000 | 16000 | 8000 => 32000,
                _ => 48000,
            };
            let config = Mp3EncoderConfig::new()
                .channels(2)
                .stereo_mode(StereoMode::Stereo)
                .sample_rate(out_rate as u32)
                .bitrate(kbps);
            encoder = Some(Mp3Encoder::new(config).map_err(|_| "MP3 编码器初始化失败")?);
        }
        // Exact whole-byte frame sizes can round just below the integer in Shine.
        if (144000 * kbps as u64) % out_rate == 0 {
            let h = &mut encoder.as_mut().unwrap().shine_config().mpeg;
            h.whole_slots_per_frame = (144000 * kbps as u64 / out_rate) as i32;
            h.frac_slots_per_frame = 0.;
            h.padding = 0;
        }
        if source_rate != spec.rate as u64 {
            return Err("音频采样率发生变化".into());
        }
        let mut input = SampleBuffer::<i16>::new(buf.frames() as u64, spec);
        input.copy_interleaved_ref(buf);
        pcm.clear();
        for frame in input.samples().chunks_exact(channels) {
            let next = [frame[0], frame[channels - 1]];
            if source_rate == out_rate {
                pcm.extend(next);
                continue;
            }
            let last = previous.replace(next).unwrap_or(next);
            while phase < out_rate {
                for ch in 0..2 {
                    pcm.push(
                        ((last[ch] as i64 * (out_rate - phase) as i64
                            + next[ch] as i64 * phase as i64)
                            / out_rate as i64) as i16,
                    );
                }
                phase += source_rate;
            }
            phase -= out_rate;
        }
        if !pcm.is_empty() {
            for frame in encoder
                .as_mut()
                .unwrap()
                .encode_interleaved(&pcm)
                .map_err(|_| "MP3 编码失败")?
            {
                writer.write_all(&frame).map_err(disk)?;
            }
        }
    }
    let tail = encoder
        .ok_or("音频为空")?
        .finish()
        .map_err(|_| "MP3 封装失败")?;
    writer
        .write_all(&tail)
        .and_then(|_| writer.flush())
        .map_err(disk)?;
    Ok(())
}

#[test]
fn mp3_round_trip() {
    let path = std::env::temp_dir().join(format!("rust-music-{}.wav", std::process::id()));
    let dest = path.with_extension("mp3");
    for rate in [8000u32, 44100, 48000] {
        let n = rate * 2;
        let mut wav = b"RIFF".to_vec();
        wav.extend((n + 36).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1, 0, 1, 0]);
        wav.extend(rate.to_le_bytes());
        wav.extend(n.to_le_bytes());
        wav.extend([2, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(n.to_le_bytes());
        for i in 0..rate {
            wav.extend((((i % 89) as i16 - 44) * 100).to_le_bytes());
        }
        fs::write(&path, wav).unwrap();
        for k in [128u32, 192, 256, 320] {
            encode(&path, &dest, k).unwrap();
            let mut mp3 = probe(&dest).unwrap();
            let params = &mp3.default_track().unwrap().codec_params;
            assert_eq!(params.codec, symphonia::core::codecs::CODEC_TYPE_MP3);
            let mut dec = symphonia::default::get_codecs()
                .make(params, &Default::default())
                .unwrap();
            let mut samples = 0;
            while let Ok(p) = mp3.next_packet() {
                samples += dec.decode(&p).unwrap().frames();
            }
            let hz = if rate == 8000 { 32000 } else { rate };
            assert!((samples as u32).abs_diff(hz) <= 1152);
            assert!((fs::metadata(&dest).unwrap().len() as u32).abs_diff(k * 125) < 1600);
        }
    }
    fs::remove_file(path).unwrap();
    fs::remove_file(dest).unwrap();
}
