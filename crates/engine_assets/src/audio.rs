//! Immutable audio files and bounded independently decodable stream segments.
//! Device completion never determines simulation duration. Stream positions are
//! integer source frames; each segment is a complete WAV or FLAC file.
#[cfg(feature = "compressed-audio")]
#[path = "audio_compressed.rs"]
mod compressed;
use crate::Diagnostic;
use serde::{Deserialize, Serialize};
#[cfg(feature = "compressed-audio")]
use std::io::Cursor;

pub const MAX_AUDIO_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_STREAM_BYTES: usize = 64 * 1024;
pub const MAX_STREAM_SEGMENTS: usize = 512;

/// Receives an upper bound on a clip's total samples, then the next interleaved samples.
#[cfg(feature = "compressed-audio")]
type Emit<'a> = &'a mut dyn FnMut(usize, &[f32]);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioInfo {
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub frames: u64,
    /// Conservative Web Audio allocation bound, allowing resampling to 192 kHz.
    pub decoded_bytes: u64,
    /// Bytes a native or mobile device keeps per decoded sample: 2 for lossy codecs and
    /// integer sources of 16 bits or fewer, 4 for deeper and float sources, 0 for a
    /// stream declaration, which holds no PCM.
    pub pcm_sample_bytes: u32,
}

impl AudioInfo {
    /// Bytes of decoded PCM a native or mobile device keeps for this clip:
    /// `frames * channels * pcm_sample_bytes` at the source rate (nothing is resampled
    /// into a second copy). A stream declaration holds no PCM; its manifest and each
    /// decoded segment are charged where they are loaded.
    pub fn resident_bytes(&self) -> u64 {
        self.frames
            .saturating_mul(u64::from(self.channels))
            .saturating_mul(u64::from(self.pcm_sample_bytes))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioSegment {
    pub asset: String,
    pub frames: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioStream {
    pub format: String,
    pub version: u32,
    pub sample_rate: u32,
    pub channels: u32,
    pub segments: Vec<AudioSegment>,
}

#[cold]
#[inline(never)]
fn invalid(message: &str) -> Diagnostic {
    Diagnostic::new("invalid_audio", "audio", message)
}

#[cold]
#[inline(never)]
fn invalid_owned(message: String) -> Diagnostic {
    Diagnostic::with_message("invalid_audio", "audio", message)
}

fn check_audio_bounds(sample_rate: u32, channels: u32, frames: u64) -> Result<u64, Diagnostic> {
    if !(8000..=192000).contains(&sample_rate) || !(1..=2).contains(&channels) || frames == 0 {
        return Err(invalid(
            "Audio requires 8–192 kHz, one or two channels and nonzero frames",
        ));
    }
    let decoded_bytes = frames
        .checked_mul(192000)
        .and_then(|n| n.checked_add(u64::from(sample_rate) - 1))
        .map(|n| n / u64::from(sample_rate))
        .and_then(|n| n.checked_mul(u64::from(channels) * 4))
        .ok_or_else(|| invalid("Audio frame count overflows"))?;
    if decoded_bytes > MAX_AUDIO_BYTES as u64 {
        return Err(invalid(
            "Decoded audio exceeds 32 MiB at the maximum device sample rate; segment the source",
        ));
    }
    Ok(decoded_bytes)
}

fn info(
    codec: &str,
    sample_rate: u32,
    channels: u32,
    frames: u64,
    pcm_sample_bytes: u32,
) -> Result<AudioInfo, Diagnostic> {
    let decoded_bytes = check_audio_bounds(sample_rate, channels, frames)?;
    Ok(AudioInfo {
        codec: codec.into(),
        sample_rate,
        channels,
        frames,
        decoded_bytes,
        pcm_sample_bytes,
    })
}

impl AudioStream {
    pub fn parse(bytes: &[u8]) -> Result<Self, Diagnostic> {
        if bytes.len() > MAX_STREAM_BYTES {
            return Err(invalid("Audio stream manifests are limited to 64 KiB"));
        }
        // Typed serde decoding rejects duplicate fields as well as unknown fields.
        let stream: Self =
            serde_json::from_slice(bytes).map_err(|e| invalid_owned(e.to_string()))?;
        if stream.format != "engine-audio-stream"
            || stream.version != 1
            || !(8000..=192000).contains(&stream.sample_rate)
            || !(1..=2).contains(&stream.channels)
            || stream.segments.is_empty()
            || stream.segments.len() > MAX_STREAM_SEGMENTS
        {
            return Err(invalid(
                "Expected engine-audio-stream version 1, 8–192 kHz, mono/stereo and 1–512 segments",
            ));
        }
        let mut total = 0;
        for (index, segment) in stream.segments.iter().enumerate() {
            if !crate::is_lowercase_sha256(&segment.asset) {
                return Err(invalid(
                    "Stream segments require immutable lowercase SHA256 asset IDs",
                ));
            }
            if segment.frames == 0
                || segment.frames > u64::from(stream.sample_rate) * 8
                || (index + 1 < stream.segments.len()
                    && segment.frames < u64::from(stream.sample_rate))
            {
                return Err(invalid(
                    "Segments must contain 1–8 seconds; only the final segment may be shorter",
                ));
            }
            total += segment.frames;
        }
        if total > u64::from(stream.sample_rate) * 3600 {
            return Err(invalid("Audio streams are limited to one hour"));
        }
        Ok(stream)
    }

    pub fn frames(&self) -> u64 {
        self.segments.iter().map(|s| s.frames).sum()
    }

    /// Resolve every explicit dependency before publication. Streams cannot nest.
    pub fn validate_segment(&self, index: usize, bytes: &[u8]) -> Result<AudioInfo, Diagnostic> {
        let segment = self
            .segments
            .get(index)
            .ok_or_else(|| invalid("Segment index out of bounds"))?;
        let decoded = inspect_audio(bytes)?;
        if decoded.sample_rate != self.sample_rate
            || decoded.channels != self.channels
            || decoded.frames != segment.frames
        {
            return Err(invalid_owned(format!(
                "Segment {index} does not match its declared rate, channels or frame count"
            )));
        }
        Ok(decoded)
    }
}

#[cfg(not(feature = "compressed-audio"))]
#[cold]
#[inline(never)]
fn compressed_disabled() -> Diagnostic {
    Diagnostic::new(
        "feature_disabled",
        "/audio",
        "Compressed audio support is disabled in this build",
    )
}

fn matches_compressed_magic(bytes: &[u8]) -> bool {
    bytes.starts_with(b"ID3")
        || bytes.starts_with(b"OggS")
        || (bytes.len() > 1 && bytes[0] == 255 && bytes[1] & 0xe0 == 0xe0)
}

pub fn inspect_audio(bytes: &[u8]) -> Result<AudioInfo, Diagnostic> {
    if bytes.len() > MAX_AUDIO_BYTES {
        return Err(invalid("Encoded audio exceeds 32 MiB"));
    }
    if bytes.starts_with(b"fLaC") {
        #[cfg(feature = "compressed-audio")]
        return visit_flac(bytes, None);
        #[cfg(not(feature = "compressed-audio"))]
        return Err(compressed_disabled());
    }
    if matches_compressed_magic(bytes) {
        #[cfg(feature = "compressed-audio")]
        return compressed::visit(bytes, None);
        #[cfg(not(feature = "compressed-audio"))]
        return Err(compressed_disabled());
    }
    inspect_wav(bytes)
}

/// Shared device PCM for compressed formats. Samples are interleaved at the
/// inspected source rate; decoded device audio never becomes simulation state.
pub fn decode_compressed_audio(bytes: &[u8]) -> Result<(AudioInfo, Vec<f32>), Diagnostic> {
    #[cfg(feature = "compressed-audio")]
    {
        collect(|emit| visit_compressed_audio(bytes, emit))
    }
    #[cfg(not(feature = "compressed-audio"))]
    {
        let _ = bytes;
        Err(compressed_disabled())
    }
}
/// Decode a compressed file packet by packet, for hosts that keep PCM in their own form.
/// `emit` gets an upper bound on the total sample count, then the next interleaved samples.
pub fn visit_compressed_audio(
    bytes: &[u8],
    emit: &mut dyn FnMut(usize, &[f32]),
) -> Result<AudioInfo, Diagnostic> {
    #[cfg(feature = "compressed-audio")]
    {
        if bytes.starts_with(b"fLaC") {
            return visit_flac(bytes, Some(emit));
        }
        compressed::visit(bytes, Some(emit))
    }
    #[cfg(not(feature = "compressed-audio"))]
    {
        let _ = (bytes, emit);
        Err(compressed_disabled())
    }
}
pub fn is_compressed_audio(bytes: &[u8]) -> bool {
    matches_compressed_magic(bytes)
}

/// FLAC is decoded in Rust on both targets, so device-specific codec support or
/// untrusted STREAMINFO cannot expand allocation in decodeAudioData. This also
/// admits compressed chunks on browsers without a native FLAC decoder.
pub fn decode_flac(bytes: &[u8]) -> Result<(AudioInfo, Vec<f32>), Diagnostic> {
    #[cfg(feature = "compressed-audio")]
    {
        collect(|emit| visit_flac(bytes, Some(emit)))
    }
    #[cfg(not(feature = "compressed-audio"))]
    {
        let _ = bytes;
        Err(compressed_disabled())
    }
}

/// Gather a visit into one buffer, reserved once at the visitor's upper bound.
#[cfg(feature = "compressed-audio")]
fn collect(
    visit: impl FnOnce(&mut dyn FnMut(usize, &[f32])) -> Result<AudioInfo, Diagnostic>,
) -> Result<(AudioInfo, Vec<f32>), Diagnostic> {
    let mut samples = Vec::new();
    let metadata = visit(&mut |total, next| {
        if samples.capacity() == 0 {
            samples.reserve_exact(total);
        }
        samples.extend_from_slice(next);
    })?;
    Ok((metadata, samples))
}

#[cfg(feature = "compressed-audio")]
fn visit_flac(bytes: &[u8], mut emit: Option<Emit<'_>>) -> Result<AudioInfo, Diagnostic> {
    if bytes.len() > MAX_AUDIO_BYTES {
        return Err(invalid("Encoded audio exceeds 32 MiB"));
    }
    let mut reader = claxon::FlacReader::new_ext(
        Cursor::new(bytes),
        claxon::FlacReaderOptions {
            metadata_only: false,
            read_vorbis_comment: false,
        },
    )
    .map_err(|e| invalid_owned(e.to_string()))?;
    let metadata = reader.streaminfo();
    if !(8..=24).contains(&metadata.bits_per_sample) {
        return Err(invalid("FLAC requires 8–24 bit samples"));
    }
    let result = info(
        "flac",
        metadata.sample_rate,
        metadata.channels,
        metadata
            .samples
            .ok_or_else(|| invalid("FLAC must declare an exact frame count"))?,
        if metadata.bits_per_sample <= 16 { 2 } else { 4 },
    )?;
    let total = (result.frames * u64::from(result.channels)) as usize;
    let mut samples = Vec::new();
    let mut decoder = reader.blocks();
    let mut buffer = Vec::new();
    let mut frames = 0;
    let scale = (1_u32 << (metadata.bits_per_sample - 1)) as f32;
    while let Some(block) = decoder
        .read_next_or_eof(buffer)
        .map_err(|e| invalid_owned(e.to_string()))?
    {
        if block.channels() != result.channels {
            return Err(invalid("FLAC blocks must have matching channels"));
        }
        frames += u64::from(block.duration());
        if frames > result.frames {
            return Err(invalid("FLAC exceeds its declared frame count"));
        }
        samples.clear();
        for frame in 0..block.duration() {
            for channel in 0..result.channels {
                let value = block.sample(channel, frame) as f32 / scale;
                if !(-1.0..=1.0).contains(&value) {
                    return Err(invalid("FLAC sample exceeds its declared bit depth"));
                }
                samples.push(value);
            }
        }
        if let Some(emit) = emit.as_mut() {
            emit(total, &samples);
        }
        buffer = block.into_buffer();
    }
    if frames != result.frames {
        return Err(invalid("FLAC is truncated or has an incorrect frame count"));
    }
    Ok(result)
}

fn inspect_wav(bytes: &[u8]) -> Result<AudioInfo, Diagnostic> {
    let bad = || invalid("Expected complete PCM/float WAV with consistent format and data chunks");
    if bytes.len() < 44
        || &bytes[..4] != b"RIFF"
        || &bytes[8..12] != b"WAVE"
        || u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize + 8 != bytes.len()
    {
        return Err(bad());
    }
    let mut offset = 12;
    let mut format = None;
    let mut data = None;
    while offset < bytes.len() {
        if offset + 8 > bytes.len() {
            return Err(bad());
        }
        let kind = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        offset += 8;
        if size > bytes.len() - offset {
            return Err(bad());
        }
        if kind == b"fmt " {
            if format.is_some() || size < 16 {
                return Err(bad());
            }
            let chunk = &bytes[offset..offset + size];
            let encoding = u16::from_le_bytes(chunk[0..2].try_into().unwrap());
            let channels = u16::from_le_bytes(chunk[2..4].try_into().unwrap());
            let rate = u32::from_le_bytes(chunk[4..8].try_into().unwrap());
            let byte_rate = u32::from_le_bytes(chunk[8..12].try_into().unwrap());
            let align = u16::from_le_bytes(chunk[12..14].try_into().unwrap());
            let bits = u16::from_le_bytes(chunk[14..16].try_into().unwrap());
            if !(1..=2).contains(&channels)
                || !(8000..=192000).contains(&rate)
                || !((encoding == 1 && [8, 16, 24, 32].contains(&bits))
                    || (encoding == 3 && [32, 64].contains(&bits)))
                || align != channels * (bits / 8)
                || byte_rate != rate * u32::from(align)
            {
                return Err(bad());
            }
            format = Some((
                rate,
                u32::from(channels),
                usize::from(align),
                encoding,
                bits,
            ));
        } else if kind == b"data" {
            if data.is_some() || size == 0 {
                return Err(bad());
            }
            data = Some(&bytes[offset..offset + size]);
        }
        offset += size + size % 2;
    }
    if offset != bytes.len() {
        return Err(bad());
    }
    let (rate, channels, align, encoding, bits) = format.ok_or_else(bad)?;
    let data = data.ok_or_else(bad)?;
    if !data.len().is_multiple_of(align) {
        return Err(bad());
    }
    if encoding == 3 {
        let finite = if bits == 32 {
            data.as_chunks::<4>()
                .0
                .iter()
                .all(|v| f32::from_le_bytes(*v).is_finite())
        } else {
            data.as_chunks::<8>()
                .0
                .iter()
                .all(|v| f64::from_le_bytes(*v).is_finite())
        };
        if !finite {
            return Err(invalid("Float WAV samples must be finite"));
        }
    }
    let kept = if encoding == 1 && bits <= 16 { 2 } else { 4 };
    info("wav", rate, channels, (data.len() / align) as u64, kept)
}

#[cfg(test)]
mod feature_gate_tests {
    use super::*;

    fn minimal_wav_pcm16(sample_rate: u32, frames: usize) -> Vec<u8> {
        let data_len = (frames * 2) as u32;
        let riff_len = 36 + data_len;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&riff_len.to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        out.resize(out.len() + data_len as usize, 0);
        out
    }

    #[test]
    fn wav_inspection_and_magic_detection_work_without_compressed_audio() {
        let wav = minimal_wav_pcm16(48_000, 128);
        let inspected = inspect_audio(&wav).expect("WAV must always inspect cleanly");
        assert_eq!(inspected.codec, "wav");
        assert_eq!(inspected.sample_rate, 48_000);
        assert_eq!(inspected.channels, 1);
        assert_eq!(inspected.frames, 128);

        assert!(!is_compressed_audio(&wav));
        assert!(!is_compressed_audio(b"fLaC\x00\x00"));
        assert!(is_compressed_audio(b"ID3\x03\x00"));
        assert!(is_compressed_audio(b"OggS\x00\x02"));
        assert!(is_compressed_audio(&[0xff, 0xfb, 0x90, 0x00]));
    }

    #[cfg(not(feature = "compressed-audio"))]
    #[test]
    fn compressed_audio_disabled_returns_clean_diagnostic() {
        for payload in [
            b"fLaC\x00\x00\x00\x00".as_slice(),
            b"ID3\x03\x00\x00\x00\x00\x00\x00".as_slice(),
            b"OggS\x00\x02\x00\x00".as_slice(),
            &[0xff, 0xfb, 0x90, 0x00],
        ] {
            let err = inspect_audio(payload).unwrap_err();
            assert_eq!(err.code, "feature_disabled");
            assert_eq!(err.path, "/audio");
            assert_eq!(
                err.message,
                "Compressed audio support is disabled in this build"
            );
        }
        let dec_err = decode_compressed_audio(b"ID3\x03\x00").unwrap_err();
        assert_eq!(dec_err.code, "feature_disabled");
        assert_eq!(dec_err.path, "/audio");
        let flac_err = decode_flac(b"fLaC\x00\x00").unwrap_err();
        assert_eq!(flac_err.code, "feature_disabled");
        assert_eq!(flac_err.path, "/audio");
    }
}
