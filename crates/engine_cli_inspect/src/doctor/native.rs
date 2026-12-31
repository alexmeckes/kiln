//! Inspect native-player capabilities using the same observed asset bytes as scene validation.
use super::report::Report;
use crate::{CliError, asset_references};
use engine_assets::audio::AudioInfo;
use engine_desktop::capabilities;
use engine_model::Scene;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub fn check(
    scene: &Scene,
    path: &str,
    mobile: bool,
    asset_bytes: impl Fn(&str) -> Result<Vec<u8>, CliError>,
    report: &mut Report,
) -> Result<(), CliError> {
    let source = crate::wire_value(scene)?;
    for diagnostic in capabilities::scene_diagnostics_for_target(scene, mobile) {
        report.finding(
            "target", Some(path), &diagnostic.code, &diagnostic.path, &diagnostic.message,
            json!({"expected":"native-supported authored content","actual":source.pointer(&diagnostic.path)}),
        );
    }

    let audio = audio_metadata(scene, path, mobile, asset_bytes, report)?;
    let resident_bytes: u64 = audio.values().map(AudioInfo::resident_bytes).sum();
    if !audio.is_empty() {
        observe_residency(path, audio.len(), resident_bytes, report);
    }
    for diagnostic in capabilities::audio_scene_diagnostics(scene, &audio) {
        let actual = if diagnostic.code == "native_audio_residency" {
            json!({"assets":audio.len(),"reserved_bytes":resident_bytes})
        } else {
            source
                .pointer(&diagnostic.path)
                .cloned()
                .unwrap_or(Value::Null)
        };
        report.finding(
            "target",
            Some(path),
            &diagnostic.code,
            &diagnostic.path,
            &diagnostic.message,
            json!({"expected":"native audio duration and residency bounds","actual":actual}),
        );
    }
    report.passed_stage("target");

    if mobile
        && scene
            .entities
            .values()
            .any(|entity| entity.components.contains_key(engine_features::WORLD))
    {
        report.finding(
            "target",
            Some(path),
            "mobile_world_unsupported",
            "",
            "Initial mobile hosts support single scenes, not world sessions",
            json!({"expected":"single scene","actual":"world"}),
        );
    }
    Ok(())
}

/// Reported with or without a finding. Several scenes share one report, so it keeps
/// the scene that holds the most.
fn observe_residency(path: &str, assets: usize, resident_bytes: u64, report: &mut Report) {
    let largest = report
        .observations
        .get("native_audio_residency")
        .and_then(|seen| seen["resident_bytes"].as_u64());
    if largest.is_some_and(|seen| seen >= resident_bytes) {
        return;
    }
    report.observations.insert(
        "native_audio_residency".into(),
        json!({
            "scene":path,
            "assets":assets,
            "resident_bytes":resident_bytes,
            "cap_bytes":capabilities::MAX_NATIVE_AUDIO_BYTES,
            "max_assets":capabilities::MAX_NATIVE_AUDIO_ASSETS,
            "rule":"decoded_pcm_i16_f32"
        }),
    );
}

fn audio_metadata(
    scene: &Scene,
    path: &str,
    mobile: bool,
    asset_bytes: impl Fn(&str) -> Result<Vec<u8>, CliError>,
    report: &mut Report,
) -> Result<BTreeMap<String, AudioInfo>, CliError> {
    let registry = asset_references::application_registry()?;
    let mut audio = BTreeMap::new();
    for resolved in asset_references::scene_references(&registry, scene)? {
        let reference = &resolved.reference;
        if reference.kind.as_str() != "audio" || audio.contains_key(&reference.asset_id) {
            continue;
        }
        let Ok(bytes) = asset_bytes(&reference.asset_id) else {
            // The assets stage already reports unreadable references.
            continue;
        };
        match capabilities::audio_metadata(&bytes, mobile) {
            Ok(info) => {
                if info.codec == "stream" {
                    report.observations.insert(
                        "native_audio_stream_capacity".into(),
                        json!({
                            "admission":"dynamic per live logical, callback and candidate windows",
                            "max_pcm_bytes":capabilities::MAX_NATIVE_AUDIO_BYTES,
                            "static_residency_guarantee":false
                        }),
                    );
                }
                audio.insert(reference.asset_id.clone(), info);
            }
            Err(message) => {
                // Only successes are cached so each invalid use keeps its own scene pointer.
                let details = asset_references::reference_details(&resolved);
                report.finding(
                    "target",
                    Some(path),
                    "native_audio_stream",
                    details["path"].as_str().unwrap_or(""),
                    &message,
                    details.clone(),
                );
            }
        }
    }
    Ok(audio)
}
