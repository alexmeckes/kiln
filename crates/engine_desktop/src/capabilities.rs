//! Device-independent restrictions shared by native admission and project doctor.
//! These checks inspect authored data; they never create a device or run systems.
use engine_features::{AudioDsp, InputBinding, InputMap, SoundCue, UiText};
use engine_model::{Diagnostic, Scene};
use std::collections::BTreeMap;

pub const MAX_NATIVE_AUDIO_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_NATIVE_AUDIO_ASSETS: usize = 1024;

/// Shared authored-duration admission. Inspectors use validated metadata; the
/// device adapter uses its fully decoded clip. Neither changes the game clock.
pub fn audio_duration_end(
    frames: u64,
    sample_rate: u32,
    seconds: Option<f64>,
) -> Result<f64, String> {
    let end = seconds.map_or(frames as f64, |time| time * f64::from(sample_rate));
    if !end.is_finite() || end <= 0. || end > frames as f64 + 0.0001 {
        return Err("Native audio authored duration exceeds decoded clip frames".into());
    }
    Ok(end.min(frames as f64))
}

/// Offline checks over the scene's complete declared audio dependency set.
/// This does not open a speaker, start gameplay or predict runtime-created assets.
pub fn audio_scene_diagnostics(
    scene: &Scene,
    metadata: &BTreeMap<String, engine_assets::audio::AudioInfo>,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let bytes = metadata
        .values()
        .fold(0u64, |sum, info| sum.saturating_add(info.resident_bytes()));
    if metadata.len() > MAX_NATIVE_AUDIO_ASSETS || bytes > MAX_NATIVE_AUDIO_BYTES as u64 {
        diagnostics.push(Diagnostic::new(
            "native_audio_residency", "/entities",
            format!("Declared audio needs {} unique assets and {bytes} decoded PCM bytes; native limits are {MAX_NATIVE_AUDIO_ASSETS} assets and {MAX_NATIVE_AUDIO_BYTES} bytes", metadata.len()),
        ));
    }
    let mut check = |asset: &str, ticks: Option<u32>, path: String| {
        // Missing/malformed assets are diagnosed by the shared asset validator.
        if metadata.get(asset).is_some_and(|info| {
            info.codec == "stream"
                && ticks.map_or(info.frames < u64::from(info.sample_rate), |value| {
                    value < 60
                })
        }) {
            diagnostics.push(Diagnostic::new(
                "native_audio_duration",
                path,
                "Native stream authored duration must be at least one second",
            ));
            return;
        }
        if let Some(info) = metadata.get(asset)
            && let Err(message) = audio_duration_end(
                info.frames,
                info.sample_rate,
                ticks.map(|value| f64::from(value) * (1. / 60.)),
            )
        {
            diagnostics.push(Diagnostic::new("native_audio_duration", path, message));
        }
    };
    for (id, entity) in &scene.entities {
        if let Some(value) = entity.components.get(engine_features::AUDIO_SOURCE)
            && let Ok(source) =
                serde_json::from_value::<engine_features::AudioSource>(value.clone())
        {
            check(
                &source.asset,
                source.duration_ticks,
                format!(
                    "/entities/{}/components/{}/duration_ticks",
                    escape(id),
                    escape(engine_features::AUDIO_SOURCE)
                ),
            );
        }
        if let Some(value) = entity.components.get(engine_features::AUDIO_MIXER)
            && let Ok(mixer) = serde_json::from_value::<engine_features::AudioMixer>(value.clone())
        {
            for (cue, source) in &mixer.cues {
                for (index, variant) in source.variants.iter().enumerate() {
                    check(
                        &variant.asset,
                        Some(variant.duration_ticks),
                        format!(
                            "/entities/{}/components/{}/cues/{}/variants/{index}/duration_ticks",
                            escape(id),
                            escape(engine_features::AUDIO_MIXER),
                            escape(cue)
                        ),
                    );
                }
            }
        }
    }
    diagnostics
}

pub fn input_map(map: &InputMap) -> Result<(), String> {
    input_map_with_gamepads(map, !cfg!(any(target_os = "android", target_os = "ios")))
}

/// Inspect the selected export target, independently of the machine running doctor.
pub fn input_map_with_gamepads(map: &InputMap, gamepads: bool) -> Result<(), String> {
    engine_features::validate_input_map(map)?;
    if !gamepads
        && map.bindings.iter().any(|binding| {
            matches!(
                binding,
                InputBinding::GamepadButton { .. }
                    | InputBinding::GamepadAxis { .. }
                    | InputBinding::GamepadPlayerButton { .. }
                    | InputBinding::GamepadPlayerAxis { .. }
            )
        })
    {
        return Err("Mobile input does not support gamepad bindings".into());
    }
    Ok(())
}
pub fn ui_text(text: &UiText) -> Result<(), String> {
    engine_features::validate_ui_text(text)
}
pub fn embedded_fonts() -> Result<(), String> {
    for italic in [false, true] {
        ttf_parser::Face::parse(engine_features::ui_font_bytes(italic), 0)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}
pub fn audio_cue(name: &str, cue: &SoundCue) -> Result<(), String> {
    audio_cue_for_target(
        name,
        cue,
        cfg!(any(target_os = "android", target_os = "ios")),
    )
}

/// Inspect authored audio for an explicit export target, independent of the host.
pub fn audio_cue_for_target(name: &str, cue: &SoundCue, mobile: bool) -> Result<(), String> {
    cue.dsp.validate()?;
    let unsupported_desktop = cue
        .dsp
        .reverb
        .as_ref()
        .is_some_and(|reverb| reverb.impulse.is_some());
    let unsupported_mobile = mobile
        && (cue.speed.is_some()
            || cue.dsp.reverb.is_some()
            || cue.dsp != AudioDsp::default()
            || cue.spatial.as_ref().is_some_and(|spatial| {
                spatial.room_mask != 0 || spatial.occlusion_mask != 0 || spatial.physics.is_some()
            }));
    if unsupported_desktop || unsupported_mobile {
        return Err(format!(
            "Native audio cue {name:?} requires unsupported imported reverb impulse (mobile also excludes speed, reverb, rooms, DSP and occlusion)"
        ));
    }
    Ok(())
}
/// Offline duration metadata. Streams reserve PCM dynamically for each live
/// logical/device window (including candidate and callback snapshots), under the
/// adapter's 128 MiB cap. A static declaration is not a residency guarantee.
pub fn audio_metadata(
    bytes: &[u8],
    mobile: bool,
) -> Result<engine_assets::audio::AudioInfo, String> {
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{') {
        if mobile {
            return Err("Mobile audio does not yet support segmented stream manifests".into());
        }
        let manifest =
            engine_assets::audio::AudioStream::parse(bytes).map_err(|error| error.message)?;
        return Ok(engine_assets::audio::AudioInfo {
            codec: "stream".into(),
            sample_rate: manifest.sample_rate,
            channels: manifest.channels,
            frames: manifest.frames(),
            decoded_bytes: 0,
            pcm_sample_bytes: 0,
        });
    }
    engine_assets::audio::inspect_audio(bytes).map_err(|error| error.message)
}

pub fn audio_bytes(bytes: &[u8]) -> Result<(), String> {
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{') {
        if cfg!(any(target_os = "android", target_os = "ios")) {
            return Err("Mobile audio does not yet support segmented stream manifests".into());
        }
        engine_assets::audio::AudioStream::parse(bytes).map_err(|error| error.message)?;
    }
    Ok(())
}

/// Retain entity and component addresses instead of turning a whole scene into
/// a single error string. Structural/typed scene validation must run first.
pub fn scene_diagnostics(scene: &Scene) -> Vec<Diagnostic> {
    scene_diagnostics_for_target(scene, cfg!(any(target_os = "android", target_os = "ios")))
}

/// Offline target admission; device availability is checked separately at launch.
pub fn scene_diagnostics_with_gamepads(scene: &Scene, gamepads: bool) -> Vec<Diagnostic> {
    scene_diagnostics_with_capabilities(
        scene,
        gamepads,
        cfg!(any(target_os = "android", target_os = "ios")),
    )
}

/// Target-specific input and audio admission, including dormant cue declarations.
pub fn scene_diagnostics_for_target(scene: &Scene, mobile: bool) -> Vec<Diagnostic> {
    scene_diagnostics_with_capabilities(scene, !mobile, mobile)
}

fn scene_diagnostics_with_capabilities(
    scene: &Scene,
    gamepads: bool,
    mobile: bool,
) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for (id, entity) in &scene.entities {
        for (name, value) in &entity.components {
            let result = match name.as_str() {
                engine_features::INPUT_MAP => serde_json::from_value::<InputMap>(value.clone())
                    .map_err(|e| e.to_string())
                    .and_then(|map| input_map_with_gamepads(&map, gamepads)),
                engine_features::UI_WIDGET => {
                    serde_json::from_value::<engine_features::UiWidget>(value.clone())
                        .map_err(|e| e.to_string())
                        .and_then(|widget| engine_features::validate_ui_widget(&widget))
                }
                engine_features::UI_TEXT => serde_json::from_value::<UiText>(value.clone())
                    .map_err(|e| e.to_string())
                    .and_then(|text| ui_text(&text)),
                engine_features::AUDIO_MIXER => {
                    serde_json::from_value::<engine_features::AudioMixer>(value.clone())
                        .map_err(|e| e.to_string())
                        .and_then(|mixer| {
                            for (cue_name, cue) in &mixer.cues {
                                audio_cue_for_target(cue_name, cue, mobile)?;
                            }
                            Ok(())
                        })
                }
                _ => Ok(()),
            };
            if let Err(message) = result {
                diagnostics.push(Diagnostic::new(
                    "native_capability",
                    format!("/entities/{}/components/{}", escape(id), escape(name)),
                    message,
                ));
            }
        }
    }
    diagnostics
}
fn escape(text: &str) -> String {
    text.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod repair_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn offline_audio_detects_duration_and_counts_shared_clips_once() {
        let asset = "a".repeat(64);
        let scene: Scene = serde_json::from_value(json!({"schema_version":1,"id":"41000000-0000-4000-8000-999999999998","label":"Audio metadata","entities":{
            "41000000-0000-4000-8000-000000000001":{"label":"Loop","parent":null,"components":{
                "engine.audio_source@1":{"asset":asset,"duration_ticks":61,"looped":true}
            }}
        }})).unwrap();
        let mut metadata = BTreeMap::from([(
            asset.clone(),
            engine_assets::audio::AudioInfo {
                codec: "wav".into(),
                sample_rate: 48000,
                channels: 2,
                frames: 48000,
                decoded_bytes: 384_000,
                pcm_sample_bytes: 4,
            },
        )]);
        let diagnostics = audio_scene_diagnostics(&scene, &metadata);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, "native_audio_duration");
        assert!(diagnostics[0].path.ends_with("/duration_ticks"));
        // Stereo f32 PCM at exactly the cap, then one more frame.
        metadata.get_mut(&asset).unwrap().frames = MAX_NATIVE_AUDIO_BYTES as u64 / 8;
        assert!(audio_scene_diagnostics(&scene, &metadata).is_empty());
        metadata.insert(
            "b".repeat(64),
            engine_assets::audio::AudioInfo {
                frames: 1,
                ..metadata[&asset].clone()
            },
        );
        assert_eq!(
            audio_scene_diagnostics(&scene, &metadata)[0].code,
            "native_audio_residency"
        );
        assert_eq!(audio_duration_end(48000, 48000, Some(1.)).unwrap(), 48000.);
        assert!(audio_duration_end(48000, 48000, Some(2.)).is_err());
        assert!(audio_duration_end(48000, 48000, Some(f64::NAN)).is_err());
        #[cfg(feature = "player")]
        {
            assert_eq!(
                MAX_NATIVE_AUDIO_BYTES,
                engine_desktop_audio::MAX_NATIVE_AUDIO_BYTES
            );
            assert_eq!(
                MAX_NATIVE_AUDIO_ASSETS,
                engine_desktop_audio::MAX_NATIVE_AUDIO_ASSETS
            );
        }
    }
}
