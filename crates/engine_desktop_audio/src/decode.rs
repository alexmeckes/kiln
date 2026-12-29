//! All formats first pass the shared complete-file validator. Compressed PCM
//! uses the same decoder as Wasm; WAV conversion is the native device adapter.
use engine_assets::audio::{AudioInfo, decode_compressed_audio, inspect_audio};

pub(super) fn decode(bytes: &[u8]) -> Result<(AudioInfo, Vec<f32>), String> {
    let info = inspect_audio(bytes).map_err(|error| error.message)?;
    if info.codec != "wav" {
        let (info, mut samples) = decode_compressed_audio(bytes).map_err(|error| error.message)?;
        // Packet-by-packet decoding grows the buffer by doubling. The clip is kept
        // for as long as it is loaded and charged by its length, so drop the excess.
        samples.shrink_to_fit();
        return Ok((info, samples));
    }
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
    let samples = data
        .chunks_exact(usize::from(bits / 8))
        .map(|sample| {
            let value = match (encoding, bits) {
                (1, 8) => (f64::from(sample[0]) - 128.) / 128.,
                (1, 16) => f64::from(i16::from_le_bytes(sample.try_into().unwrap())) / 32768.,
                (1, 24) => {
                    let signed = i32::from_le_bytes([0, sample[0], sample[1], sample[2]]) >> 8;
                    f64::from(signed) / 8388608.
                }
                (1, 32) => f64::from(i32::from_le_bytes(sample.try_into().unwrap())) / 2147483648.,
                (3, 32) => f64::from(f32::from_le_bytes(sample.try_into().unwrap())),
                (3, 64) => f64::from_le_bytes(sample.try_into().unwrap()),
                _ => unreachable!("shared WAV validation restricts encoding and bit depth"),
            };
            // Device PCM is normalized, including finite float WAV values that
            // exceed its output range. These samples never become game state.
            value.clamp(-1., 1.) as f32
        })
        .collect();
    Ok((info, samples))
}
