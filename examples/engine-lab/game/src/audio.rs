//! Audio feedback for the courier: physical movement and course decisions only.
use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor, TickContext};
use engine_features::{AudioMixer, AudioPlayOptions, play_cue, set_music_state};
use engine_physics2d::CharacterMotor2d;

use crate::sprite_course::{Courier, CourseState};

pub const MIXER: &str = "89000000-0000-4000-8000-000000000997";

pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder
        .model_registry_mut()
        .register_scene_validator("lab.audio.scene@1", validate_scene)?;
    builder.add_restore_validator(validate_world);
    builder.add_system(
        SystemDescriptor::new("lab.course_audio")
            .after("lab.course_rules")
            .before("features.audio_mixer")
            .reads(crate::sprite_course::STATE)
            .writes("engine.audio_mixer_state@1"),
        update,
    )?;
    Ok(())
}

fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if world.get::<AudioMixer>(MIXER).is_none() {
        return Ok(());
    }
    let won = world
        .resource::<CourseState>()
        .ok_or("Missing course state")?
        .won;
    set_music_state(
        world,
        MIXER,
        if won { "victory" } else { "exploration" },
        30,
        24,
    )?;
    let events: Vec<_> = world
        .events()
        .iter()
        .filter(|event| event.tick == context.tick)
        .cloned()
        .collect();
    for event in events {
        let name = match event.kind.as_str() {
            "course.pickup" => "pickup",
            "course.complete" => "victory",
            "course.respawn" => "hurt",
            "course.jump" => "jump",
            _ => continue,
        };
        play_cue(world, MIXER, name, AudioPlayOptions::default())?;
    }
    for id in world.query::<Courier>() {
        let motor = world
            .get::<CharacterMotor2d>(&id)
            .ok_or("Missing courier motor")?;
        if !won
            && motor.grounded
            && motor.applied_velocity[0].abs() > 0.1
            && context.tick.is_multiple_of(12)
        {
            play_cue(world, MIXER, "step", AudioPlayOptions::default())?;
        }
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
        .ok_or("Courier audio requires its music score")?;
    for state in ["exploration", "victory"] {
        if !music.states.contains_key(state) {
            return Err(format!("Courier audio requires music state {state}"));
        }
    }
    for name in ["step", "jump", "pickup", "victory", "hurt"] {
        let cue = mixer
            .cues
            .get(name)
            .ok_or_else(|| format!("Courier audio requires cue {name}"))?;
        if cue.spatial.is_some() {
            return Err(format!("Courier audio cue {name} must be nonspatial"));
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
            "lab_audio_contract",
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
