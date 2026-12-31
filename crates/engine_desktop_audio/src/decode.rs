//! All formats first pass the shared complete-file validator. Compressed PCM
//! uses the same decoder as Wasm; WAV conversion is the native device adapter.
use super::mixer::Pcm;
use engine_assets::audio::{
    AudioInfo, decode_compressed_audio, inspect_audio, is_compressed_audio, visit_compressed_audio,
};

/// The step of 16-bit PCM spanning -1..1.
const UNIT_STEP: f32 = 1. / 32768.;

/// Decode into the storage `AudioInfo::pcm_sample_bytes` charges for.
pub(super) fn decode(bytes: &[u8]) -> Result<(AudioInfo, Pcm), String> {
    if bytes.starts_with(b"fLaC") || is_compressed_audio(bytes) {
        return decode_compressed(bytes);
    }
    let info = inspect_audio(bytes).map_err(|error| error.message)?;
    // Shared inspection has checked every offset, unique fmt/data chunks,
    // encodings, frame alignment, finite floats and the decoded allocation cap.
    let mut offset = 12;
    let mut encoding = 0;
    let mut bits = 0;
    let mut data = &[][..];
    while offset < bytes.len() {
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let chunk = &bytes[offset + 8..offset + 8 + size];
        match &bytes[offset..offset + 4] {
            b"fmt " => {
                encoding = u16::from_le_bytes(chunk[..2].try_into().unwrap());
                bits = u16::from_le_bytes(chunk[14..16].try_into().unwrap());
            }
            b"data" => data = chunk,
            _ => {}
        }
        offset += 8 + size + size % 2;
    }
    let samples = if info.pcm_sample_bytes == 2 {
        // Integer sources of 16 bits or fewer fit i16 exactly.
        let samples = if bits == 8 {
            data.iter().map(|&b| (i16::from(b) - 128) * 256).collect()
        } else {
            data.as_chunks::<2>()
                .0
                .iter()
                .map(|sample| i16::from_le_bytes(*sample))
                .collect()
        };
        Pcm::I16 {
            samples,
            step: UNIT_STEP,
        }
    } else {
        Pcm::F32(
            data.chunks_exact(usize::from(bits / 8))
                .map(|sample| {
                    let value = match (encoding, bits) {
                        (1, 24) => {
                            let signed =
                                i32::from_le_bytes([0, sample[0], sample[1], sample[2]]) >> 8;
                            f64::from(signed) / 8388608.
                        }
                        (1, 32) => {
                            f64::from(i32::from_le_bytes(sample.try_into().unwrap())) / 2147483648.
                        }
                        (3, 32) => f64::from(f32::from_le_bytes(sample.try_into().unwrap())),
                        (3, 64) => f64::from_le_bytes(sample.try_into().unwrap()),
                        _ => unreachable!("shared WAV validation restricts encoding and bit depth"),
                    };
                    // Device PCM is normalized, including finite float WAV values that
                    // exceed its output range. These samples never become game state.
                    value.clamp(-1., 1.) as f32
                })
                .collect(),
        )
    };
    Ok((info, samples))
}

/// A first pass validates the file and finds the step; the second stores the samples.
fn decode_compressed(bytes: &[u8]) -> Result<(AudioInfo, Pcm), String> {
    // A lossy decode may pass full scale. The step then grows so nothing clips; the
    // two divisors match i16's uneven range, so -1.0 keeps the unit step.
    let mut step = UNIT_STEP;
    let info = visit_compressed_audio(bytes, &mut |_, next| {
        for &value in next {
            step = step.max(value / 32767.).max(-value / 32768.);
        }
    })
    .map_err(|error| error.message)?;
    if info.pcm_sample_bytes != 2 {
        let (info, samples) = decode_compressed_audio(bytes).map_err(|error| error.message)?;
        return Ok((info, Pcm::F32(samples)));
    }
    let mut samples = Vec::with_capacity((info.frames * u64::from(info.channels)) as usize);
    visit_compressed_audio(bytes, &mut |_, next| {
        samples.extend(next.iter().map(|&value| (value / step).round() as i16));
    })
    .map_err(|error| error.message)?;
    Ok((info, Pcm::I16 { samples, step }))
}
