//! Signal Run chooses sounds from mission facts; the engine owns mixing and clocks.
use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor, TickContext};
use engine_features::{AudioMixer, AudioPlayOptions, play_cue, set_music_state};
use engine_physics::CharacterMotor;

use crate::{Drone, PLAYER, Phase, SignalState};

pub const MIXER: &str = "30000000-0000-4000-8000-000000000997";

pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder
        .model_registry_mut()
        .register_scene_validator("signal.audio.scene@1", validate_scene)?;
    builder
        .model_registry_mut()
        .declare_builtin_scene_validator_reads(
            "signal.audio.scene@1",
            &[engine_features::AUDIO_MIXER],
            &[],
            None,
        )?;
    builder.add_named_restore_validator("signal.audio", validate_world)?;
    builder.add_system(
        SystemDescriptor::new("signal.audio")
            .after("signal.mission")
            .before("features.audio_mixer")
            .reads(crate::STATE)
            .reads(crate::DRONE)
            .writes("engine.audio_mixer_state@1"),
        update,
    )?;
    Ok(())
}

fn cue(world: &mut EngineWorld, name: &str, position: [f32; 3]) -> Result<(), String> {
    let spatial = world
        .get::<AudioMixer>(MIXER)
        .and_then(|mixer| mixer.cues.get(name))
        .is_some_and(|cue| cue.spatial.is_some());
    play_cue(
        world,
        MIXER,
        name,
        AudioPlayOptions {
            position: spatial.then_some(position),
            gain: 1.,
        },
    )?;
    Ok(())
}

fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    // Partial and older scenes retain their existing single-source behavior.
    if world.get::<AudioMixer>(MIXER).is_none() || !world.contains(PLAYER) {
        return Ok(());
    }
    let state = world
        .resource::<SignalState>()
        .ok_or("Missing mission state")?;
    let active = state.phase == Phase::Playing;
    let phase = state.phase.clone();
    let player = crate::rules::position(world, PLAYER)?;
    let nearby_threat = world.query::<Drone>().into_iter().any(|id| {
        world
            .get::<Drone>(&id)
            .is_some_and(|drone| drone.health > 0)
            && crate::rules::position(world, &id).is_ok_and(|at| at.distance(player) < 9.)
    });
    let music = match phase {
        Phase::Complete => "victory",
        Phase::Defeat => "quiet",
        Phase::Playing if nearby_threat => "combat",
        Phase::Playing => "exploration",
    };
    set_music_state(world, MIXER, music, 30, 30)?;

    // Clone the observed decisions before cue playback appends its own receipts.
    let events: Vec<_> = world
        .events()
        .iter()
        .filter(|event| event.tick == context.tick)
        .cloned()
        .collect();
    for event in events {
        let sound = match event.kind.as_str() {
            "signal.jumped" => "jump",
            "signal.pulse_hit" => "impact",
            "signal.damaged" => "hurt",
            "signal.relay_restored" => "pickup",
            "signal.completed" => "victory",
            "signal.restarted" => "ui",
            _ => continue,
        };
        let position = crate::rules::position(world, &event.entity_id).unwrap_or(player);
        cue(world, sound, position.to_array())?;
    }
    let moving = world.get::<CharacterMotor>(PLAYER).is_some_and(|motor| {
        motor.grounded
            && motor.applied_velocity[0] * motor.applied_velocity[0]
                + motor.applied_velocity[2] * motor.applied_velocity[2]
                > 0.25
    });
    if active && moving && context.tick.is_multiple_of(12) {
        cue(world, "step", player.to_array())?;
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
        .ok_or("Signal Run audio requires its music score")?;
    for state in ["exploration", "combat", "victory", "quiet"] {
        if !music.states.contains_key(state) {
            return Err(format!("Signal Run audio requires music state {state}"));
        }
    }
    for name in ["step", "jump", "impact", "hurt", "pickup", "victory", "ui"] {
        // Signal supplies an explicit position when the authored cue is spatial.
        if !mixer.cues.contains_key(name) {
            return Err(format!("Signal Run audio requires cue {name}"));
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
            "signal_audio_contract",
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
