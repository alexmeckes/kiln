//! Detached sequence playback retains the application's types and target adapters,
//! but replaces every game startup, tick, reconciliation and restore callback.
use engine_core::{Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewSelection {
    owner: String,
}

fn selection_name(selection: &PreviewSelection) -> Result<String, String> {
    Ok(format!(
        "engine.sequence_preview_selection.{}@1",
        engine_core::canonical_hash(selection)?
    ))
}

fn validate_selection(selection: &PreviewSelection) -> Result<(), String> {
    if uuid::Uuid::parse_str(&selection.owner).is_ok_and(|id| id.to_string() == selection.owner) {
        Ok(())
    } else {
        Err("Invalid sequence preview owner".into())
    }
}

fn validate_selection_world(world: &EngineWorld) -> Result<(), String> {
    let selection = world
        .resource::<PreviewSelection>()
        .ok_or("Missing preview selection")?;
    validate_selection(selection)?;
    // Registration names are immutable catalog data. Checkpoint payloads cannot
    // select another owner by changing this resource and re-signing the checksum.
    world.resource_json(&selection_name(selection)?)?;
    if world.get::<crate::Sequence>(&selection.owner).is_none() {
        return Err("Sequence preview owner has no sequence".into());
    }
    Ok(())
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
    let selection = PreviewSelection {
        owner: owner.into(),
    };
    builder.register_resource(&selection_name(&selection)?, selection, validate_selection)?;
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
    validate_selection_world(world)?;
    // Complete model admission has already validated every source/state pair.
    // This fresh experiment starts at tick zero; never erase retained history to
    // disguise incompatible clocks or reset an existing generation counter.
    for id in world.query::<crate::TrailState>() {
        let state = world.get::<crate::TrailState>(&id).unwrap();
        if state.admitted_tick != 0 || state.elapsed_ticks != 0 || state.emission_ticks != 0 {
            return Err("Fresh sequence preview rejects retained nonzero trail clocks".into());
        }
    }
    crate::sequence::initialize(world, context)?;
    for id in world.query::<crate::sequence::Sequence>() {
        crate::sequence::pause_sequence(world, &id)?;
    }
    crate::camera::initialize(world, context)?;
    engine_audio::__audio_internal::audio_initialize(world, context)?;
    engine_audio::__audio_internal::mixer_initialize(world, context)?;
    engine_particles::__particles_internal::particles_initialize(world, context)?;
    engine_particles::__particles_internal::trails_initialize(world, context)?;
    engine_particles::__particles_internal::gpu_particles_initialize(world, context)?;
    engine_ui::__ui_internal::ui_update(world, context)?;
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
    let mut trails = BTreeSet::new();
    for cue in &source.cues {
        match &cue.action {
            crate::sequence::SequenceCueKind::Audio { entity_id, .. } => {
                mixers.insert(entity_id.clone());
            }
            crate::sequence::SequenceCueKind::Particles { entity_id, .. } => {
                emitters.insert(entity_id.clone());
            }
            crate::sequence::SequenceCueKind::Trail { entity_id, .. } => {
                trails.insert(entity_id.clone());
            }
            crate::sequence::SequenceCueKind::GpuParticles { .. }
            | crate::sequence::SequenceCueKind::Marker { .. } => {}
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
    for id in world.query::<crate::TrailEmitter>() {
        if !trails.contains(&id) {
            crate::pause_trail(world, &id)?;
        }
    }
    crate::sequence::play_sequence(world, &owner)
}

fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    validate_selection_world(world)?;
    let owner = world
        .resource::<PreviewSelection>()
        .ok_or("Missing preview selection")?
        .owner
        .clone();
    crate::sequence::update_sequence(world, &owner)?;
    crate::camera::update(world, context)?;
    // Cue requests enter their consumers on the same tick in the same order as
    // normal feature playback. No browser clock or device feeds this schedule.
    engine_audio::__audio_internal::audio_update(world, context)?;
    engine_audio::__audio_internal::mixer_update(world, context)?;
    engine_particles::__particles_internal::particles_update(world, context)?;
    engine_particles::__particles_internal::trails_update(world, context)?;
    // Advance only explicitly selected GPU targets; unrelated saved phases and
    // batches remain untouched. Birth frames come from the final sampled pose.
    let gpu_targets: BTreeSet<String> = world
        .get::<crate::Sequence>(&owner)
        .unwrap()
        .cues
        .iter()
        .filter_map(|cue| {
            if let crate::SequenceCueKind::GpuParticles { entity_id, .. } = &cue.action {
                Some(entity_id.clone())
            } else {
                None
            }
        })
        .collect();
    if context.dt != 0. {
        for id in gpu_targets {
            engine_particles::__particles_internal::gpu_particles_update_owner(world, &id)?;
        }
    }
    engine_ui::__ui_internal::ui_update(world, context)
}

fn validate_world(world: &EngineWorld) -> Result<(), String> {
    validate_selection_world(world)?;
    crate::sequence::validate_world(world)?;
    crate::camera::validate_world(world)?;
    engine_audio::__audio_internal::audio_validate_world(world)?;
    engine_audio::__audio_internal::mixer_validate_world(world)?;
    engine_particles::__particles_internal::particles_validate_world(world)?;
    engine_particles::__particles_internal::trails_validate_world(world)?;
    engine_particles::__particles_internal::gpu_particles_validate_world(world)
}
