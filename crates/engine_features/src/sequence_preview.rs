//! Detached sequence playback retains the application's types and target adapters,
//! but replaces every game startup, tick, reconciliation and restore callback.
use engine_core::{Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Serialize, Deserialize)]
struct PreviewSelection {
    owner: String,
}

/// Construct and advance an isolated sequence preview. Callers own asset admission
/// and rendering; successful sampling does not establish browser/GPU compatibility.
pub fn preview_sequence(
    builder: EngineBuilder,
    scene: Scene,
    owner: &str,
    ticks: u32,
    seed: u64,
) -> Result<Engine, String> {
    if ticks > 600 {
        return Err("Sequence preview is bounded to 600 ticks".into());
    }
    if !scene
        .entities
        .get(owner)
        .is_some_and(|entity| entity.components.contains_key(crate::sequence::SEQUENCE))
    {
        return Err("Sequence preview owner has no sequence".into());
    }
    let mut builder = builder.for_preview();
    builder.register_resource(
        "engine.sequence_preview_selection@1",
        PreviewSelection {
            owner: owner.into(),
        },
        |selection| {
            uuid::Uuid::parse_str(&selection.owner)
                .map(|_| ())
                .map_err(|_| "Invalid sequence preview owner".into())
        },
    )?;
    builder.add_startup_system(
        SystemDescriptor::new("sequence_preview.initialize"),
        initialize,
    )?;
    builder.add_system(SystemDescriptor::new("sequence_preview.step"), update)?;
    builder.add_restore_validator(validate_world);
    let mut engine = builder.build(scene, seed)?;
    engine.advance(ticks, InputState::default())?;
    Ok(engine)
}

fn initialize(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    crate::sequence::initialize(world, context)?;
    for id in world.query::<crate::sequence::Sequence>() {
        crate::sequence::pause_sequence(world, &id)?;
    }
    crate::camera::initialize(world, context)?;
    crate::audio::initialize(world, context)?;
    crate::audio_mixer::initialize(world, context)?;
    crate::particles::initialize(world, context)?;
    crate::ui::update(world, context)?;
    let owner = world
        .resource::<PreviewSelection>()
        .ok_or("Missing preview selection")?
        .owner
        .clone();
    let source = world
        .get::<crate::sequence::Sequence>(&owner)
        .ok_or("Missing preview sequence")?;
    let mut mixers = BTreeSet::new();
    let mut emitters = BTreeSet::new();
    for cue in &source.cues {
        match &cue.action {
            crate::sequence::SequenceCueKind::Audio { entity_id, .. } => {
                mixers.insert(entity_id.clone());
            }
            crate::sequence::SequenceCueKind::Particles { entity_id, .. } => {
                emitters.insert(entity_id.clone());
            }
            crate::sequence::SequenceCueKind::Marker { .. } => {}
        }
    }
    // Retain the full visual context, but unrelated ambient transports must not
    // start just because an author is inspecting one sequence. Referenced cue
    // containers retain their configured autoplay and normal admission policy.
    for id in world.query::<crate::AudioSource>() {
        crate::pause_audio(world, &id)?;
    }
    for id in world.query::<crate::AudioMixer>() {
        if !mixers.contains(&id) {
            crate::set_audio_mixer_paused(world, &id, true)?;
        }
    }
    for id in world.query::<crate::ParticleEmitter>() {
        if !emitters.contains(&id) {
            crate::pause_particles(world, &id)?;
        }
    }
    crate::sequence::play_sequence(world, &owner)
}

fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let owner = world
        .resource::<PreviewSelection>()
        .ok_or("Missing preview selection")?
        .owner
        .clone();
    crate::sequence::update_sequence(world, &owner)?;
    crate::camera::update(world, context)?;
    // Cue requests enter their consumers on the same tick in the same order as
    // normal feature playback. No browser clock or device feeds this schedule.
    crate::audio::update(world, context)?;
    crate::audio_mixer::update(world, context)?;
    crate::particles::update(world, context)?;
    crate::ui::update(world, context)
}

fn validate_world(world: &EngineWorld) -> Result<(), String> {
    crate::sequence::validate_world(world)?;
    crate::camera::validate_world(world)?;
    crate::audio::validate_world(world)?;
    crate::audio_mixer::validate_world(world)?;
    crate::particles::validate_world(world)
}
