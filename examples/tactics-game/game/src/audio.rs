//! Turn/combat decisions select authored cues and synchronized music states.
use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor, TickContext};
use engine_features::{AudioMixer, AudioPlayOptions, play_cue, set_music_state};

use crate::{Phase, TacticsState};

pub const MIXER: &str = "20000000-0000-4000-8000-000000000997";

pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder
        .model_registry_mut()
        .register_scene_validator("tactics.audio.scene@1", validate_scene)?;
    builder.add_restore_validator(validate_world);
    builder.add_system(
        SystemDescriptor::new("tactics.audio")
            .after("tactics.rules")
            .before("features.audio_mixer")
            .reads(crate::STATE)
            .writes("engine.audio_mixer_state@1"),
        update,
    )?;
    Ok(())
}

fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if world.get::<AudioMixer>(MIXER).is_none() {
        return Ok(());
    }
    let phase = world
        .resource::<TacticsState>()
        .ok_or("Missing tactics state")?
        .phase;
    let music = match phase {
        Phase::Player => "exploration",
        Phase::Enemy => "combat",
        Phase::Victory | Phase::Complete => "victory",
        Phase::Defeat => "quiet",
    };
    set_music_state(world, MIXER, music, 30, 24)?;
    let events: Vec<_> = world
        .events()
        .iter()
        .filter(|event| event.tick == context.tick)
        .cloned()
        .collect();
    for event in events {
        let name = match event.kind.as_str() {
            "tactics.attack" | "tactics.unit_defeated" => "impact",
            "tactics.moved" => "step",
            "tactics.ui" => "ui",
            "tactics.victory" => "victory",
            _ => continue,
        };
        play_cue(world, MIXER, name, AudioPlayOptions::default())?;
    }
    Ok(())
}

// These names are a game contract, not a restriction on generic engine mixers.
// Model validation catches authoring mistakes before publication; world validation
// also protects restored or programmatically constructed runtime scenes.
fn validate_contract(mixer: &AudioMixer) -> Result<(), String> {
    let music = mixer
        .music
        .as_ref()
        .ok_or("Lumen Tactics audio requires its music score")?;
    for state in ["exploration", "combat", "victory", "quiet"] {
        if !music.states.contains_key(state) {
            return Err(format!("Lumen Tactics audio requires music state {state}"));
        }
    }
    for name in ["step", "impact", "ui", "victory"] {
        let cue = mixer
            .cues
            .get(name)
            .ok_or_else(|| format!("Lumen Tactics audio requires cue {name}"))?;
        if cue.spatial.is_some() {
            return Err(format!("Lumen Tactics audio cue {name} must be nonspatial"));
        }
    }
    Ok(())
}
fn validate_scene(scene: &engine_model::Scene) -> Vec<engine_model::Diagnostic> {
    let Some(value) = scene
        .entities
        .get(MIXER)
        .and_then(|entity| entity.components.get(engine_features::AUDIO_MIXER))
    else {
        return vec![];
    };
    // The registered component decoder owns malformed-value diagnostics.
    let Ok(mixer) = serde_json::from_value::<AudioMixer>(value.clone()) else {
        return vec![];
    };
    match validate_contract(&mixer) {
        Ok(()) => vec![],
        Err(message) => vec![engine_model::Diagnostic::new(
            "tactics_audio_contract",
            format!(
                "/entities/{MIXER}/components/{}",
                engine_features::AUDIO_MIXER
            ),
            message,
        )],
    }
}
fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if let Some(mixer) = world.get::<AudioMixer>(MIXER) {
        validate_contract(mixer)?;
    }
    Ok(())
}
