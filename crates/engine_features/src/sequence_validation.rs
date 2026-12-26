use super::*;
use crate::sequence_targets::SequenceTargetRegistry;
use crate::{
    AUDIO_MIXER, AudioMixer, PARTICLE_EMITTER, ParticleEmitter, TRAIL_EMITTER, TrailEmitter,
};
use engine_core::EngineWorld;
use engine_model::{Diagnostic, ValidationContext};
use std::collections::BTreeSet;

pub fn sequence_source_hash(source: &Sequence) -> Result<String, String> {
    engine_core::canonical_hash(&("engine-sequence-v1", source))
}

fn bounded_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 96 && !name.chars().any(char::is_control)
}

pub(super) fn unit_weight(weight: f32) -> bool {
    weight.is_finite() && (0. ..=1.).contains(&weight)
}

fn uuid(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == id)
}

fn position_valid(position: &Option<[f32; 3]>) -> bool {
    position.is_none_or(|p| p.into_iter().all(|v| v.is_finite() && v.abs() <= 100000.))
}

pub fn validate_sequence(source: &Sequence) -> Result<(), String> {
    if !(1..=MAX_SEQUENCE_DURATION).contains(&source.duration_ticks)
        || source.tracks.len() > MAX_SEQUENCE_TRACKS
        || source
            .tracks
            .iter()
            .map(|track| track.keys.len())
            .sum::<usize>()
            > MAX_SEQUENCE_KEYS
        || source.cues.len() > MAX_SEQUENCE_CUES
        || source.sections.len() > 32
        || (source.tracks.is_empty() && source.cues.is_empty())
    {
        return Err("Sequence requires duration 1..216000, at least one track or cue, at most 64 tracks, 4096 keys, 128 cues and 32 sections".into());
    }
    let mut targets = BTreeSet::new();
    for track in &source.tracks {
        if !uuid(&track.target.entity_id)
            || !bounded_name(&track.target.property)
            || track
                .target
                .parameter
                .as_ref()
                .is_some_and(|name| !bounded_name(name))
            || !targets.insert((
                &track.target.entity_id,
                &track.target.property,
                &track.target.parameter,
            ))
        {
            return Err("Sequence tracks require unique targets with canonical entity UUIDs and bounded registered property/parameter names".into());
        }
        if !unit_weight(track.weight) || track.keys.is_empty() || track.keys[0].tick != 0 {
            return Err("Sequence tracks require weight 0..1 and keys beginning at tick 0".into());
        }
        let mut previous = None;
        for key in &track.keys {
            if key.tick > source.duration_ticks || previous.is_some_and(|tick| key.tick <= tick) {
                return Err("Sequence key ticks must strictly increase within duration".into());
            }
            key.value.validate()?;
            key.easing.validate()?;
            // Interpolation is also the central type-compatibility contract.
            track.keys[0].value.interpolate(&key.value, 0.)?;
            previous = Some(key.tick);
        }
    }
    for (name, section) in &source.sections {
        if !bounded_name(name)
            || section.start_tick >= section.end_tick
            || section.end_tick > source.duration_ticks
        {
            return Err(
                "Sequence sections require bounded names and start < end <= duration".into(),
            );
        }
    }
    for cue in &source.cues {
        if cue.tick > source.duration_ticks {
            return Err("Sequence cue tick exceeds duration".into());
        }
        validate_cue_action(&cue.action)?;
    }
    Ok(())
}

fn validate_cue_action(action: &SequenceCueKind) -> Result<(), String> {
    match action {
        SequenceCueKind::Marker { name } if !bounded_name(name) => {
            return Err("Sequence markers require bounded nonempty names".into());
        }
        SequenceCueKind::Audio {
            entity_id,
            cue,
            gain,
            position,
        } if !uuid(entity_id)
            || !bounded_name(cue)
            || !gain.is_finite()
            || !(0. ..=4.).contains(gain)
            || !position_valid(position) =>
        {
            return Err("Sequence audio cues require entity UUID, bounded cue name, gain 0..4 and optional bounded world position".into());
        }
        SequenceCueKind::Particles {
            entity_id,
            count,
            position,
        } if !uuid(entity_id)
            || !(1..=crate::MAX_WORLD_PARTICLES).contains(count)
            || !position_valid(position) =>
        {
            return Err("Sequence particle cues require entity UUID, count 1..8192 and optional bounded world position".into());
        }
        SequenceCueKind::GpuParticles { entity_id, control } => {
            if !uuid(entity_id) {
                return Err("Sequence GPU cues require a canonical entity UUID".into());
            }
            control.validate()?;
        }
        SequenceCueKind::Trail { entity_id, .. } if !uuid(entity_id) => {
            return Err("Sequence trail cues require a canonical entity UUID".into());
        }
        _ => {}
    }
    Ok(())
}

pub fn validate_sequence_cues(frame: &SequenceCueFrame) -> Result<(), String> {
    if frame.tick > engine_core::MAX_TICK || frame.deliveries.len() > MAX_SEQUENCE_DELIVERIES {
        return Err("Sequence cue frame exceeds its tick or 16384 delivery bound".into());
    }
    for delivery in &frame.deliveries {
        if !uuid(&delivery.owner)
            || delivery.cue_index >= MAX_SEQUENCE_CUES as u32
            || delivery.sequence_tick > MAX_SEQUENCE_DURATION
            || delivery.cycle > engine_core::MAX_TICK
        {
            return Err("Sequence cue receipt identity or clocks exceed bounds".into());
        }
        validate_cue_action(&delivery.action)?;
    }
    Ok(())
}

pub fn validate_sequence_state(state: &SequenceState) -> Result<(), String> {
    if !crate::asset_id(&state.source_hash)
        || state.position_ticks > MAX_SEQUENCE_DURATION
        || state.cycles > engine_core::MAX_TICK
        || state.delivered_cues > engine_core::MAX_TICK
        || state.bases.len() > MAX_SEQUENCE_TRACKS
        || !unit_weight(state.weight)
        || state
            .section
            .as_ref()
            .is_some_and(|name| !bounded_name(name))
    {
        return Err(
            "Sequence state identity, clocks, weight, section or bases exceed bounds".into(),
        );
    }
    for base in &state.bases {
        base.validate()?;
    }
    Ok(())
}

pub(super) fn bounds(source: &Sequence, state: &SequenceState) -> Result<(u32, u32), String> {
    match &state.section {
        Some(name) => source
            .sections
            .get(name)
            .map(|section| (section.start_tick, section.end_tick))
            .ok_or_else(|| format!("Sequence state references missing section {name}")),
        None => Ok((0, source.duration_ticks)),
    }
}

pub(super) fn validate_source_state(
    source: &Sequence,
    state: &SequenceState,
) -> Result<(), String> {
    // Controls and late trusted edits can reach this helper before whole-world
    // admission. Validate the source before indexing its first track keys.
    validate_sequence(source)?;
    validate_sequence_state(state)?;
    let (start, end) = bounds(source, state)?;
    if state.source_hash != sequence_source_hash(source)?
        || state.bases.len() != source.tracks.len()
        || !(start..=end).contains(&state.position_ticks)
        || (state.entry_pending && state.position_ticks != start)
        || (state.playing && state.position_ticks == end)
    {
        return Err(
            "Sequence state disagrees with source, selected section or pending entry".into(),
        );
    }
    for (base, track) in state.bases.iter().zip(&source.tracks) {
        base.interpolate(&track.keys[0].value, 0.)?;
    }
    Ok(())
}

fn validate_cue_scene(context: &ValidationContext<'_>, cue: &SequenceCue) -> Result<(), String> {
    let scene = context.scene();
    match &cue.action {
        SequenceCueKind::Marker { .. } => Ok(()),
        SequenceCueKind::Audio {
            entity_id,
            cue,
            position,
            ..
        } => {
            if let Some(mixer) = context.runtime_component::<AudioMixer>(entity_id, AUDIO_MIXER) {
                let sound = mixer
                    .cues
                    .get(cue)
                    .ok_or("Sequence references an unknown sound cue")?;
                if sound.spatial.is_some() != position.is_some() {
                    return Err("Sequence audio cues require a world position exactly when the sound is spatial".into());
                }
                return Ok(());
            }
            let source = scene
                .entities
                .get(entity_id)
                .and_then(|entity| entity.components.get(AUDIO_MIXER))
                .ok_or("Sequence audio cue requires a mixer on its target entity")?;
            let mixer: AudioMixer =
                serde::Deserialize::deserialize(source).map_err(|e| e.to_string())?;
            let sound = mixer
                .cues
                .get(cue)
                .ok_or("Sequence references an unknown sound cue")?;
            if sound.spatial.is_some() != position.is_some() {
                return Err("Sequence audio cues require a world position exactly when the sound is spatial".into());
            }
            Ok(())
        }
        SequenceCueKind::Particles { entity_id, .. } => {
            if context
                .runtime_component::<ParticleEmitter>(entity_id, PARTICLE_EMITTER)
                .is_some()
            {
                return Ok(());
            }
            let source = scene
                .entities
                .get(entity_id)
                .and_then(|entity| entity.components.get(PARTICLE_EMITTER))
                .ok_or("Sequence particle cue requires an emitter on its target entity")?;
            <ParticleEmitter as serde::Deserialize>::deserialize(source)
                .map_err(|e| e.to_string())?;
            Ok(())
        }
        SequenceCueKind::GpuParticles { entity_id, .. } => {
            if let Some(source) = context.runtime_component::<engine_core::GpuParticleEmitter>(
                entity_id,
                engine_model::gpu_particles::GPU_PARTICLE_EMITTER,
            ) {
                source.0.validate()?;
                if source.0.emission.is_none() {
                    return Err("Sequence GPU cues require finite emission".into());
                }
                return Ok(());
            }
            let value = scene
                .entities
                .get(entity_id)
                .and_then(|e| {
                    e.components
                        .get(engine_model::gpu_particles::GPU_PARTICLE_EMITTER)
                })
                .ok_or("Sequence GPU cue requires an emitter on its target entity")?;
            let source: engine_model::gpu_particles::GpuParticleEmitter =
                serde::Deserialize::deserialize(value).map_err(|e| e.to_string())?;
            source.validate()?;
            if source.emission.is_none() {
                return Err("Sequence GPU cues require finite emission".into());
            }
            Ok(())
        }
        SequenceCueKind::Trail { entity_id, .. } => {
            if let Some(source) =
                context.runtime_component::<TrailEmitter>(entity_id, TRAIL_EMITTER)
            {
                return crate::validate_trail_emitter(source);
            }
            let value = scene
                .entities
                .get(entity_id)
                .and_then(|entity| entity.components.get(TRAIL_EMITTER))
                .ok_or("Sequence trail cue requires an emitter on its target entity")?;
            let source: TrailEmitter =
                serde::Deserialize::deserialize(value).map_err(|error| error.to_string())?;
            crate::validate_trail_emitter(&source)
        }
    }
}

pub(crate) fn validate_scene(
    context: &ValidationContext<'_>,
    targets: &SequenceTargetRegistry,
) -> Vec<Diagnostic> {
    let scene = context.scene();
    let mut errors = Vec::new();
    let mut count = 0;
    let mut owners: BTreeMap<String, Vec<(String, SequenceTarget)>> = BTreeMap::new();
    for (id, entity) in &scene.entities {
        if !entity.components.contains_key(SEQUENCE) {
            if entity.components.contains_key(SEQUENCE_STATE) {
                errors.push(Diagnostic::new(
                    "sequence_dependency",
                    format!("/entities/{id}/components/{SEQUENCE_STATE}"),
                    "Sequence state requires a sequence on the same entity",
                ));
            }
            continue;
        }
        count += 1;
        let decoded_source;
        let source: &Sequence =
            if let Some(live) = context.runtime_component::<Sequence>(id, SEQUENCE) {
                live
            } else {
                let Some(value) = entity.components.get(SEQUENCE) else {
                    continue;
                };
                let Ok(s) = <Sequence as serde::Deserialize>::deserialize(value) else {
                    continue;
                };
                decoded_source = s;
                &decoded_source
            };
        if validate_sequence(source).is_err() {
            continue;
        }
        if entity.components.contains_key(SEQUENCE_STATE) {
            if let Some(state) = context.runtime_component::<SequenceState>(id, SEQUENCE_STATE) {
                if let Err(error) = validate_source_state(source, state) {
                    errors.push(Diagnostic::new(
                        "sequence_source_state",
                        format!("/entities/{id}/components/{SEQUENCE_STATE}"),
                        error,
                    ));
                }
            } else if let Some(value) = entity.components.get(SEQUENCE_STATE)
                && let Ok(state) = <SequenceState as serde::Deserialize>::deserialize(value)
                && let Err(error) = validate_source_state(source, &state)
            {
                errors.push(Diagnostic::new(
                    "sequence_source_state",
                    format!("/entities/{id}/components/{SEQUENCE_STATE}"),
                    error,
                ));
            }
        }
        for (index, track) in source.tracks.iter().enumerate() {
            let path = format!("/entities/{id}/components/{SEQUENCE}/tracks/{index}");
            let entity_owners = owners.entry(track.target.entity_id.clone()).or_default();
            for (previous, target) in entity_owners.iter() {
                if targets.conflicts(target, &track.target).unwrap_or(false) {
                    errors.push(Diagnostic::new("sequence_ownership", &path, format!("Sequence target overlaps a registered write owned by {previous}; each property must have one track owner")));
                    break;
                }
            }
            entity_owners.push((id.clone(), track.target.clone()));
            for key in &track.keys {
                if let Err(error) =
                    targets.validate_context_scene_target(context, &track.target, Some(&key.value))
                {
                    errors.push(Diagnostic::new("sequence_target", &path, error));
                    break;
                }
            }
        }
        for (index, cue) in source.cues.iter().enumerate() {
            if let Err(error) = validate_cue_scene(context, cue) {
                errors.push(Diagnostic::new(
                    "sequence_cue",
                    format!("/entities/{id}/components/{SEQUENCE}/cues/{index}"),
                    error,
                ));
            }
        }
    }
    if count > MAX_SEQUENCES {
        errors.push(Diagnostic::new(
            "sequence_capacity",
            "/entities",
            "At most 64 scene sequences may be admitted",
        ));
    }
    errors
}

pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if let Some(frame) = world.resource::<SequenceCueFrame>()
        && frame.tick > world.tick()
    {
        return Err("Sequence cue producer tick exceeds the world clock".into());
    }
    let sequences = world.query::<Sequence>();
    if sequences.is_empty() {
        return Ok(());
    }
    let targets = world
        .extension::<SequenceTargetRegistry>()
        .ok_or("Sequence target registry missing")?;
    // Core validates the complete scene immediately before restore validators,
    // including target membership, keys and exclusive ownership. This pass only
    // checks historical state and exact reconstruction of sampled output.
    for id in sequences {
        let source = world.get::<Sequence>(&id).unwrap();
        let state = world
            .get::<SequenceState>(&id)
            .ok_or("Sequence checkpoint lacks playback state")?;
        validate_source_state(source, state)?;
        if state.cycles > world.tick() {
            return Err("Sequence cycle count exceeds the world clock".into());
        }
        for (track, base) in source.tracks.iter().zip(&state.bases) {
            targets.validate_world_value(world, &track.target, base)?;
            let expected = targets.clamp_eased(
                &track.target,
                runtime::sample_track(track, state.position_ticks)?,
            )?;
            let expected = base.interpolate(&expected, track.weight * state.weight)?;
            if targets.read(world, &track.target)? != expected {
                return Err(format!(
                    "Sequence {id} sampled output disagrees with its clock, keys and captured base"
                ));
            }
        }
    }
    Ok(())
}
