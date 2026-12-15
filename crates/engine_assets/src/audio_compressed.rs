//! Strict, bounded MP3/AAC-LC ADTS framing before shared Rust decoding.
//! File framing supplies allocation limits before decoder-owned buffers exist.
use super::{AudioInfo, MAX_AUDIO_BYTES, check_audio_bounds, info, invalid, invalid_owned};
use crate::Diagnostic;
use std::io::Cursor;
use symphonia::core::{
    audio::SampleBuffer,
    codecs::DecoderOptions,
    errors::Error,
    formats::FormatOptions,
    io::MediaSourceStream,
    meta::{Limit, MetadataOptions},
    probe::Hint,
};
#[path = "audio_opus.rs"]
mod opus;

#[cold]
#[inline(never)]
fn symphonia_err(error: Error) -> Diagnostic {
    invalid_owned(error.to_string())
}

pub(super) fn matches(bytes: &[u8]) -> bool {
    bytes.starts_with(b"ID3")
        || bytes.starts_with(b"OggS")
        || (bytes.len() > 1 && bytes[0] == 255 && bytes[1] & 0xe0 == 0xe0)
}
pub(super) fn visit(bytes: &[u8], mut out: Option<&mut Vec<f32>>) -> Result<AudioInfo, Diagnostic> {
    if bytes.len() > MAX_AUDIO_BYTES {
        return Err(invalid("Encoded audio exceeds32MiB"));
    }
    if bytes.starts_with(b"OggS") {
        return opus::visit(bytes, out);
    }
    let expected = framing(bytes)?;
    if let Some(dst) = out.as_deref_mut() {
        dst.reserve((expected.frames * u64::from(expected.channels)) as usize);
    }
    let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes.to_vec())), Default::default());
    let metadata = MetadataOptions {
        limit_metadata_bytes: Limit::Maximum(1024 * 1024),
        limit_visual_bytes: Limit::Maximum(0),
    };
    let result = symphonia::default::get_probe()
        .format(
            &Hint::new(),
            stream,
            &FormatOptions {
                enable_gapless: true,
                ..Default::default()
            },
            &metadata,
        )
        .map_err(symphonia_err)?;
    let mut format = result.format;
    if format.tracks().len() != 1 {
        return Err(invalid("Compressed audio requires exactly one track"));
    }
    let track = format
        .default_track()
        .ok_or_else(|| invalid("Missing audio track"))?;
    let parameters = &track.codec_params;
    if parameters.sample_rate != Some(expected.sample_rate)
        || parameters
            .channels
            .is_some_and(|c| c.count() != expected.channels as usize)
    {
        return Err(invalid(
            "Decoder metadata disagrees with bounded frame headers",
        ));
    }
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(parameters, &DecoderOptions { verify: true })
        .map_err(symphonia_err)?;
    let mut frames = 0;
    let mut sample_buf: Option<(usize, SampleBuffer<f32>)> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(symphonia_err(e)),
        };
        if packet.track_id() != track_id || packet.data.len() > 65536 {
            return Err(invalid("Unexpected audio track or oversized packet"));
        }
        let decoded = decoder.decode(&packet).map_err(symphonia_err)?;
        if decoded.spec().rate != expected.sample_rate
            || decoded.spec().channels.count() != expected.channels as usize
            || decoded.capacity() > 4096
        {
            return Err(invalid(
                "Decoded audio format changed or frame capacity exceeded",
            ));
        }
        frames += decoded.frames() as u64;
        if frames > expected.frames {
            return Err(invalid("Decoded audio exceeds bounded frame count"));
        }
        let needed_cap = decoded.capacity();
        let buffer = match &mut sample_buf {
            Some((cap, buf)) if *cap >= needed_cap => buf,
            slot => {
                *slot = Some((
                    needed_cap,
                    SampleBuffer::<f32>::new(needed_cap as u64, *decoded.spec()),
                ));
                &mut slot.as_mut().unwrap().1
            }
        };
        buffer.copy_interleaved_ref(decoded);
        let decoded_samples = buffer.samples();
        if decoded_samples.iter().any(|value| !value.is_finite()) {
            return Err(invalid("Nonfinite decoded audio sample"));
        }
        if let Some(dst) = out.as_deref_mut() {
            dst.extend_from_slice(decoded_samples);
        }
    }
    if decoder.finalize().verify_ok == Some(false) {
        return Err(invalid("Compressed audio integrity verification failed"));
    }
    // MP3 gapless metadata removes encoder priming/padding; ADTS keeps complete frames.
    if expected.codec == "aac" && frames != expected.frames {
        return Err(invalid("AAC decoded frame count mismatch"));
    }
    info(
        &expected.codec,
        expected.sample_rate,
        expected.channels,
        frames,
    )
}
fn framing(bytes: &[u8]) -> Result<AudioInfo, Diagnostic> {
    let mut offset = 0;
    if bytes.starts_with(b"ID3") {
        if bytes.len() < 10
            || bytes[3] < 2
            || bytes[3] > 4
            || bytes[6..10].iter().any(|b| b & 128 != 0)
        {
            return Err(invalid("Invalid ID3 header"));
        }
        let length = bytes[6..10]
            .iter()
            .fold(0usize, |n, b| (n << 7) | usize::from(*b));
        offset = 10
            + length
            + if bytes[3] == 4 && bytes[5] & 16 != 0 {
                10
            } else {
                0
            };
        if offset > bytes.len() || offset > 1024 * 1024 {
            return Err(invalid("ID3 metadata exceeds complete1MiB bound"));
        }
    }
    let mut end = bytes.len();
    if end >= 128 && &bytes[end - 128..end - 125] == b"TAG" {
        end -= 128;
    }
    let mut result = None;
    let mut frames = 0u64;
    while offset < end {
        let b = &bytes[offset..end];
        if b.len() < 7 || b[0] != 255 || b[1] & 0xe0 != 0xe0 {
            return Err(invalid(
                "Incomplete or discontinuous compressed audio frames",
            ));
        }
        let (codec, rate, channels, samples, length) = if b[1] & 0xf6 == 0xf0 {
            // AAC-LC, MPEG4/2 ADTS, one raw data block. CRC-protected ADTS is
            // rejected because this pinned decoder does not verify its CRC.
            let rates = [
                96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000,
                7350,
            ];
            let rate = *rates
                .get(((b[2] >> 2) & 15) as usize)
                .ok_or_else(|| invalid("Invalid AAC rate"))?;
            let channels = u32::from(((b[2] & 1) << 2) | (b[3] >> 6));
            let length =
                ((usize::from(b[3] & 3)) << 11) | (usize::from(b[4]) << 3) | usize::from(b[5] >> 5);
            if b[1] & 1 == 0 || b[2] >> 6 != 1 || b[6] & 3 != 0 || length < 7 {
                return Err(invalid(
                    "AAC requires unprotected LC ADTS with one raw block",
                ));
            }
            ("aac", rate, channels, 1024, length)
        } else {
            let version = (b[1] >> 3) & 3;
            if version == 1 || (b[1] >> 1) & 3 != 1 {
                return Err(invalid("Only MPEG LayerIII MP3 is supported"));
            }
            let rates = [44100, 48000, 32000];
            let r = (b[2] >> 2) & 3;
            if r == 3 {
                return Err(invalid("Invalid MP3 rate"));
            }
            let rate = rates[r as usize]
                / if version == 3 {
                    1
                } else if version == 2 {
                    2
                } else {
                    4
                };
            let high = [
                0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
            ];
            let low = [
                0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
            ];
            let kbps = if version == 3 { high } else { low }[(b[2] >> 4) as usize];
            if kbps == 0 {
                return Err(invalid("MP3 free/reserved bitrate is unsupported"));
            }
            let samples = if version == 3 { 1152 } else { 576 };
            let length = ((if version == 3 { 144000 } else { 72000 }) * kbps / rate
                + u32::from((b[2] >> 1) & 1)) as usize;
            (
                "mp3",
                rate,
                if b[3] >> 6 == 3 { 1 } else { 2 },
                samples,
                length,
            )
        };
        if length > b.len() || length == 0 {
            return Err(invalid("Truncated compressed audio frame"));
        }
        if let Some((c, r, ch)) = result
            && (codec, rate, channels) != (c, r, ch)
        {
            return Err(invalid("Compressed stream changes codec/rate/channels"));
        }
        result = Some((codec, rate, channels));
        frames += samples;
        check_audio_bounds(rate, channels, frames)?; // Check allocation budget on every frame without allocating AudioInfo.
        offset += length;
    }
    let (codec, rate, channels) = result.ok_or_else(|| invalid("No audio frames"))?;
    info(codec, rate, channels, frames)
}
