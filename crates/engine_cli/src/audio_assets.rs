//! Audio stream dependencies are immutable assets, not mutable scene fields.
use crate::CliError;
use engine_assets::{Diagnostic, audio::AudioStream};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn error(diagnostic: Diagnostic) -> CliError {
    CliError::new("invalid_audio", &diagnostic.message, json!(diagnostic))
}

pub(crate) fn parse_stream(bytes: &[u8]) -> Result<AudioStream, CliError> {
    AudioStream::parse(bytes).map_err(error)
}

pub(crate) fn dependencies(
    bytes: &[u8],
    read_asset: impl Fn(&str) -> Result<Vec<u8>, CliError>,
) -> Result<BTreeSet<String>, CliError> {
    let stream = parse_stream(bytes)?;
    let mut inspected = BTreeMap::new();
    for (index, segment) in stream.segments.iter().enumerate() {
        if let Some(info) = inspected.get(&segment.asset) {
            if info != &segment.frames {
                return Err(CliError::new(
                    "invalid_audio",
                    "Repeated audio segment has inconsistent frame counts",
                    json!({"segment":index}),
                ));
            }
        } else {
            let data = read_asset(&segment.asset)?;
            stream.validate_segment(index, &data).map_err(error)?;
            inspected.insert(segment.asset.clone(), segment.frames);
        }
    }
    Ok(inspected.into_keys().collect())
}

/// Typed built-in role validation supplements the shared audio dependency kind.
/// Game-owned fields remain the responsibility of their registered contracts.
pub(crate) fn validate_impulses(
    scene: &engine_model::Scene,
    read_asset: impl Fn(&str) -> Result<Vec<u8>, CliError>,
) -> Result<(), CliError> {
    let mut checked = BTreeSet::new();
    for entity in scene.entities.values() {
        let Some(value) = entity.components.get(engine_features::AUDIO_MIXER) else {
            continue;
        };
        let mixer: engine_features::AudioMixer =
            serde_json::from_value(value.clone()).map_err(crate::serialization_error)?;
        for cue in mixer.cues.values() {
            if cue.speed.is_some() {
                for variant in &cue.variants {
                    // Streams own chunk scheduling; independent stretch is a bounded full clip operation.
                    engine_assets::audio::inspect_audio(&read_asset(&variant.asset)?)
                        .map_err(error)?;
                }
            }

            let Some(asset) = cue.dsp.reverb.as_ref().and_then(|r| r.impulse.as_ref()) else {
                continue;
            };
            if checked.insert(asset.clone()) {
                let metadata =
                    engine_assets::audio::inspect_audio(&read_asset(asset)?).map_err(error)?;
                if metadata.frames > u64::from(metadata.sample_rate) * 2 {
                    return Err(CliError::new(
                        "invalid_audio_impulse",
                        "Imported reverb impulse exceeds2seconds",
                        json!({"asset_id":asset,"frames":metadata.frames,"sample_rate":metadata.sample_rate}),
                    ));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scene() -> engine_model::Scene {
        serde_json::from_value(json!({"schema_version":1,"id":"ad000000-0000-4000-8000-000000000000","label":"IR bounds","entities":{"ad000000-0000-4000-8000-000000000001":{"label":"Mixer","parent":null,"components":{"engine.audio_mixer@1":{"buses":{"master":{}},"cues":{"dormant":{"bus":"master","variants":[{"asset":"a".repeat(64),"duration_ticks":60}],"dsp":{"reverb":{"impulse":"b".repeat(64)}}}}}}}}})).unwrap()
    }
    fn wav(frames: u32) -> Vec<u8> {
        let mut b = Vec::new();
        let size = frames * 2;
        b.extend(b"RIFF");
        b.extend((36 + size).to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(8000u32.to_le_bytes());
        b.extend(16000u32.to_le_bytes());
        b.extend(2u16.to_le_bytes());
        b.extend(16u16.to_le_bytes());
        b.extend(b"data");
        b.extend(size.to_le_bytes());
        b.resize(44 + size as usize, 0);
        b
    }
    #[test]
    fn impulse_role_rejects_streams_and_more_than_two_seconds() {
        validate_impulses(&scene(), |_| Ok(wav(16000))).unwrap();
        assert_eq!(
            validate_impulses(&scene(), |_| Ok(wav(16001)))
                .unwrap_err()
                .code,
            "invalid_audio_impulse"
        );
        assert!(
            validate_impulses(&scene(), |_| Ok(
                br#"{"format":"engine-audio-stream","version":1}"#.to_vec()
            ))
            .is_err()
        );
    }
}
