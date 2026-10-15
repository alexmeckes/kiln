use engine_assets::audio::{AudioStream, decode_flac, inspect_audio};
use serde_json::json;
const FLAC: &[u8] = include_bytes!("../../../scripts/fixtures/audio-stream/tone.flac");
fn manifest() -> serde_json::Value {
    json!({"format":"engine-audio-stream","version":1,"sample_rate":24000,"channels":1,
        "segments":[{"asset":"a".repeat(64),"frames":24000},{"asset":"b".repeat(64),"frames":12000}]})
}
#[test]
fn flac_checks_actual_frames_and_decodes_bounded_pcm() {
    let metadata = inspect_audio(FLAC).unwrap();
    assert_eq!(metadata.frames, 24000);
    assert_eq!(metadata.sample_rate, 24000);
    let (decoded, samples) = decode_flac(FLAC).unwrap();
    assert_eq!(metadata, decoded);
    assert_eq!(samples.len(), 24000);
    assert!(samples.iter().any(|v| v.abs() > 0.1));
    assert!(samples.iter().all(|v| v.is_finite() && v.abs() < 0.13));
    for removed in [1, 4, 100, 5000] {
        assert!(inspect_audio(&FLAC[..FLAC.len() - removed]).is_err());
    }
    let mut corrupt = FLAC.to_vec();
    let end = corrupt.len() - 3;
    corrupt[end] ^= 1;
    assert!(inspect_audio(&corrupt).is_err());
    // STREAMINFO's low 36 bits are the source frame count. A plausible header
    // with a truncated/expanded declaration is insufficient for admission.
    let mut incorrect = FLAC.to_vec();
    incorrect[25] ^= 1;
    assert!(inspect_audio(&incorrect).is_err());
}
#[test]
fn manifest_bounds_and_complete_segment_validation() {
    let value = manifest();
    let stream = AudioStream::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
    assert_eq!(stream.frames(), 36000);
    stream.validate_segment(0, FLAC).unwrap();
    assert!(stream.validate_segment(1, FLAC).is_err());
    assert!(stream.validate_segment(2, FLAC).is_err());
    for (pointer, invalid) in [
        ("/version", json!(2)),
        ("/channels", json!(9)),
        ("/sample_rate", json!(0)),
        ("/segments/0/frames", json!(1)),
        ("/segments/1/frames", json!(0)),
        ("/segments/1/asset", json!("../audio")),
    ] {
        let mut value = value.clone();
        *value.pointer_mut(pointer).unwrap() = invalid;
        assert!(
            AudioStream::parse(&serde_json::to_vec(&value).unwrap()).is_err(),
            "{pointer}"
        );
    }
    let duplicate = serde_json::to_string(&value)
        .unwrap()
        .replacen('{', "{\"version\":1,", 1);
    assert!(AudioStream::parse(duplicate.as_bytes()).is_err());
    assert!(
        stream
            .validate_segment(0, &serde_json::to_vec(&value).unwrap())
            .is_err(),
        "Streams cannot nest"
    );
}
#[test]
fn wav_rejects_inconsistent_or_nonfinite_data_before_device_decode() {
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend(40_u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(3_u16.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(24000_u32.to_le_bytes());
    wav.extend(96000_u32.to_le_bytes());
    wav.extend(4_u16.to_le_bytes());
    wav.extend(32_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(4_u32.to_le_bytes());
    wav.extend(0.5_f32.to_le_bytes());
    assert_eq!(inspect_audio(&wav).unwrap().frames, 1);
    let mut bad = wav.clone();
    bad[44..48].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(inspect_audio(&bad).is_err());
    bad = wav.clone();
    bad[32] = 2;
    assert!(inspect_audio(&bad).is_err());
    wav.push(0);
    assert!(inspect_audio(&wav).is_err());
}
