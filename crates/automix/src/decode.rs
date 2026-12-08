use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;
use std::process::Command;

use anyhow::{Result, anyhow};
use rubato::{FftFixedIn, Resampler};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;

/// Decode a local file (via symphonia) or HTTP stream (via symphonia/ffmpeg) to interleaved stereo f32 at `target_sr`.
pub fn decode_interleaved(source: &str, target_sr: u32) -> Result<Vec<f32>> {
    if !source.starts_with("http://") && !source.starts_with("https://") {
        let p = Path::new(source);
        if p.exists() {
            if let Ok((pcm, sr)) = decode_symphonia(p) {
                return resample_interleaved(pcm, sr, target_sr);
            }
        }
    } else if cfg!(target_os = "android") {
        if let Ok((pcm, sr)) = decode_http_symphonia(source) {
            return resample_interleaved(pcm, sr, target_sr);
        }
    }
    if let Ok(pcm) = decode_ffmpeg(source, target_sr) {
        return Ok(pcm);
    }
    if source.starts_with("http://") {
        let (pcm, sr) = decode_http_symphonia(source)?;
        return resample_interleaved(pcm, sr, target_sr);
    }
    Err(anyhow!("failed to decode audio source: {source}"))
}

pub(crate) fn decode_embedded(bytes: &'static [u8], ext: &str, target_sr: u32) -> Result<Vec<f32>> {
    let (pcm, sr) = decode_symphonia_source(Box::new(Cursor::new(bytes)), Some(ext))?;
    resample_interleaved(pcm, sr, target_sr)
}

fn decode_http_symphonia(url: &str) -> Result<(Vec<f32>, u32)> {
    let resp = ureq::get(url).call()?;
    let ct = resp.content_type().to_ascii_lowercase();
    let ext = if ct.contains("mp4") || ct.contains("m4a") || ct.contains("aac") {
        Some("m4a")
    } else if ct.contains("mpeg") || ct.contains("mp3") {
        Some("mp3")
    } else if ct.contains("ogg") {
        Some("ogg")
    } else if ct.contains("flac") {
        Some("flac")
    } else if ct.contains("webm") || ct.contains("matroska") {
        Some("webm")
    } else {
        None
    };
    let mut bytes = Vec::new();
    resp.into_reader().read_to_end(&mut bytes)?;
    decode_symphonia_source(Box::new(Cursor::new(bytes)), ext)
}

fn decode_symphonia(path: &Path) -> Result<(Vec<f32>, u32)> {
    let file = File::open(path)?;
    let ext = path.extension().and_then(|e| e.to_str());
    decode_symphonia_source(Box::new(file), ext)
}

fn decode_symphonia_source(source: Box<dyn MediaSource>, ext: Option<&str>) -> Result<(Vec<f32>, u32)> {
    let mss = MediaSourceStream::new(source, Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = ext {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| anyhow!("symphonia probe: {e}"))?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| anyhow!("no audio track"))?;
    let track_id = track.id;
    let audio_params = match track.codec_params.as_ref() {
        Some(CodecParameters::Audio(p)) => p.clone(),
        _ => return Err(anyhow!("unsupported audio codec parameters")),
    };
    let sr = audio_params
        .sample_rate
        .ok_or_else(|| anyhow!("unknown sample rate"))?;
    let mut codecs = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut codecs);
    codecs.register_audio_decoder_at_tier::<symphonia_opus::OpusDecoder>(Tier::Fallback);
    let mut decoder = codecs
        .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
        .map_err(|e| anyhow!("symphonia decoder: {e}"))?;

    let mut out = Vec::new();
    let mut tmp = Vec::new();

    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(_) => break,
        };
        if packet.track_id != track_id {
            continue;
        }
        let Ok(decoded) = decoder.decode(&packet) else {
            continue;
        };
        let ch = decoded.spec().channels().count().max(1);
        tmp.clear();
        decoded.copy_to_vec_interleaved(&mut tmp);
        for frame in tmp.chunks_exact(ch) {
            out.push(frame[0]);
            out.push(if ch > 1 { frame[1] } else { frame[0] });
        }
    }
    if out.is_empty() {
        return Err(anyhow!("empty decoded stream"));
    }
    Ok((out, sr))
}

fn decode_ffmpeg(source: &str, target_sr: u32) -> Result<Vec<f32>> {
    let out = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-i",
            source,
            "-f",
            "f32le",
            "-acodec",
            "pcm_f32le",
            "-ac",
            "2",
            "-ar",
            &target_sr.to_string(),
            "-",
        ])
        .output()?;
    if !out.status.success() || out.stdout.len() < 8 {
        return Err(anyhow!(
            "ffmpeg decode failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let mut pcm = Vec::with_capacity(out.stdout.len() / 4);
    for c in out.stdout.chunks_exact(4) {
        pcm.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
    }
    Ok(pcm)
}

fn resample_interleaved(pcm: Vec<f32>, src_sr: u32, dst_sr: u32) -> Result<Vec<f32>> {
    if src_sr == dst_sr || pcm.is_empty() {
        return Ok(pcm);
    }
    let frames = pcm.len() / 2;
    let mut l = Vec::with_capacity(frames);
    let mut r = Vec::with_capacity(frames);
    for i in 0..frames {
        l.push(pcm[2 * i]);
        r.push(pcm[2 * i + 1]);
    }
    let chunk = 1024usize;
    let mut res = FftFixedIn::<f32>::new(src_sr as usize, dst_sr as usize, chunk, 2, 2)?;
    let mut out = Vec::with_capacity(((frames as f64 * dst_sr as f64 / src_sr as f64) as usize + 1024) * 2);
    let mut pos = 0;
    while pos + chunk <= frames {
        let res_ch = res.process(&[&l[pos..pos + chunk], &r[pos..pos + chunk]], None)?;
        for i in 0..res_ch[0].len() {
            out.push(res_ch[0][i]);
            out.push(res_ch[1][i]);
        }
        pos += chunk;
    }
    if pos < frames {
        let mut rl = l[pos..].to_vec();
        let mut rr = r[pos..].to_vec();
        rl.resize(chunk, 0.0);
        rr.resize(chunk, 0.0);
        let res_ch = res.process(&[&rl[..], &rr[..]], None)?;
        let keep = ((frames - pos) as f64 * dst_sr as f64 / src_sr as f64).ceil() as usize;
        for i in 0..keep.min(res_ch[0].len()) {
            out.push(res_ch[0][i]);
            out.push(res_ch[1][i]);
        }
    }
    Ok(out)
}
