//! Device-independent restrictions shared by native admission and project doctor.
//! These checks inspect authored data; they never create a device or run systems.
use engine_features::{AudioDsp, InputBinding, InputMap, SoundCue, UiText};
use engine_model::{Diagnostic, Scene};

pub fn input_map(map: &InputMap) -> Result<(), String> {
    engine_features::validate_input_map(map)?;
    if map.bindings.iter().any(|binding| {
        matches!(
            binding,
            InputBinding::GamepadButton { .. } | InputBinding::GamepadAxis { .. }
        )
    }) {
        return Err("Native input does not yet support gamepad bindings".into());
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
    if cue.speed.is_some()
        || cue.dsp != AudioDsp::default()
        || cue.spatial.as_ref().is_some_and(|spatial| {
            spatial.room_mask != 0 || spatial.occlusion_mask != 0 || spatial.physics.is_some()
        })
    {
        return Err(format!(
            "Native audio cue {name:?} requires unsupported independent speed, DSP, room or occlusion processing"
        ));
    }
    Ok(())
}
pub fn audio_bytes(bytes: &[u8]) -> Result<(), String> {
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{') {
        return Err("Native audio does not yet support segmented stream manifests".into());
    }
    Ok(())
}

/// Retain entity and component addresses instead of turning a whole scene into
/// a single error string. Structural/typed scene validation must run first.
pub fn scene_diagnostics(scene: &Scene) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for (id, entity) in &scene.entities {
        for (name, value) in &entity.components {
            let result = match name.as_str() {
                engine_features::INPUT_MAP => serde_json::from_value::<InputMap>(value.clone())
                    .map_err(|e| e.to_string())
                    .and_then(|map| input_map(&map)),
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
                                audio_cue(cue_name, cue)?;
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
