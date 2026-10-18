use engine_assets::audio::{decode_compressed_audio, inspect_audio};
const FILES: [(&str, &[u8]); 3] = [
    (
        "mp3",
        include_bytes!("../../../test-assets/audio-codecs/tone.mp3"),
    ),
    (
        "aac",
        include_bytes!("../../../test-assets/audio-codecs/tone.aac"),
    ),
    (
        "opus",
        include_bytes!("../../../test-assets/audio-codecs/tone.opus"),
    ),
];
#[test]
fn shared_codecs_decode_complete_bounded_pcm() {
    for (codec, bytes) in FILES {
        let info = inspect_audio(bytes).unwrap_or_else(|e| panic!("{codec}: {e:?}"));
        assert_eq!(info.codec, codec);
        assert_eq!(info.sample_rate, 48000);
        assert_eq!(info.channels, 2);
        assert!((11000..15000).contains(&info.frames));
        let (decoded, samples) = decode_compressed_audio(bytes).unwrap();
        assert_eq!(info, decoded);
        assert_eq!(samples.len(), info.frames as usize * 2);
        assert!(samples.iter().all(|v| v.is_finite()));
        let rms = (samples.iter().map(|v| v * v).sum::<f32>() / samples.len() as f32).sqrt();
        assert!((0.03..0.1).contains(&rms), "{codec}: rms{rms}");
        assert_eq!(samples, decode_compressed_audio(bytes).unwrap().1);
    }
}
#[test]
fn truncated_corrupt_and_trailing_data_are_not_silently_admitted() {
    for (codec, bytes) in FILES {
        for n in [0, 4, bytes.len() / 2, bytes.len() - 1] {
            assert!(
                inspect_audio(&bytes[..n]).is_err(),
                "{codec}: truncation{n}"
            );
        }
        let mut extra = bytes.to_vec();
        extra.extend_from_slice(b"junk");
        assert!(inspect_audio(&extra).is_err(), "{codec}: trailing junk");
    }
    let mut crc = FILES[2].1.to_vec();
    let end = crc.len() - 1;
    crc[end] ^= 1;
    assert!(inspect_audio(&crc).unwrap_err().message.contains("CRC"));
}
