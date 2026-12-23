use super::*;
use crate::sequence_targets::SequenceTargetRegistry;
use engine_core::{EngineWorld, TickContext};

/// Read the complete last producer frame. A retained frame from an earlier tick
/// is history, not a new delivery; same-tick consumers compare frame.tick.
pub fn last_sequence_cues(world: &EngineWorld) -> Option<&SequenceCueFrame> {
    world.resource::<SequenceCueFrame>()
}

fn registry(world: &EngineWorld) -> Result<SequenceTargetRegistry, String> {
    world
        .extension::<SequenceTargetRegistry>()
        .cloned()
        .ok_or("Sequence target registry missing".into())
}

fn ensure_state(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    if let Some(state) = world.get::<SequenceState>(id) {
        let source = world.get::<Sequence>(id).ok_or("Entity has no sequence")?;
        return validation::validate_source_state(source, state);
    }
    let source = world
        .get::<Sequence>(id)
        .ok_or("Entity has no sequence")?
        .clone();
    validate_sequence(&source)?;
    let targets = registry(world)?;
    let bases = source
        .tracks
        .iter()
        .map(|track| targets.read(world, &track.target))
        .collect::<Result<Vec<_>, _>>()?;
    let state = SequenceState {
        source_hash: sequence_source_hash(&source)?,
        playing: source.autoplay,
        position_ticks: 0,
        cycles: 0,
        section: None,
        weight: 1.,
        bases,
        entry_pending: true,
        delivered_cues: 0,
    };
    validation::validate_source_state(&source, &state)?;
    sample_at(world, &source, &state, 0)?;
    world.insert(id, state)
}

fn load(world: &mut EngineWorld, id: &str) -> Result<(Sequence, SequenceState), String> {
    ensure_state(world, id)?;
    Ok((
        world.get::<Sequence>(id).unwrap().clone(),
        world.get::<SequenceState>(id).unwrap().clone(),
    ))
}

pub(super) fn sample_track(track: &SequenceTrack, tick: u32) -> Result<SequenceValue, String> {
    let end = track.keys.partition_point(|key| key.tick <= tick);
    if end == track.keys.len() {
        return Ok(track
            .keys
            .last()
            .ok_or("Sequence track lacks keys")?
            .value
            .clone());
    }
    if end == 0 {
        return Ok(track.keys[0].value.clone());
    }
    let (left, right) = (&track.keys[end - 1], &track.keys[end]);
    let factor = (tick - left.tick) as f32 / (right.tick - left.tick) as f32;
    left.value
        .interpolate_eased(&right.value, left.easing.sample(factor))
}

fn sample_at(
    world: &mut EngineWorld,
    source: &Sequence,
    state: &SequenceState,
    tick: u32,
) -> Result<(), String> {
    let targets = registry(world)?;
    // Interpolation/type errors resolve before writing. A target setter can
    // still fail after earlier writes; callers must propagate errors so the
    // engine quarantines the tick, or use an independent edited_candidate.
    let values = source
        .tracks
        .iter()
        .zip(&state.bases)
        .map(|(track, base)| {
            let sampled = targets.clamp_eased(&track.target, sample_track(track, tick)?)?;
            base.interpolate(&sampled, track.weight * state.weight)
        })
        .collect::<Result<Vec<_>, String>>()?;
    for (track, value) in source.tracks.iter().zip(values) {
        targets.write(world, &track.target, &value)?;
    }
    Ok(())
}

fn sample_at_borrowed(world: &mut EngineWorld, id: &str, tick: u32) -> Result<(), String> {
    let targets = registry(world)?;
    let writes = {
        let source = world.get::<Sequence>(id).ok_or("Entity has no sequence")?;
        let state = world
            .get::<SequenceState>(id)
            .ok_or("Entity has no sequence state")?;
        source
            .tracks
            .iter()
            .zip(&state.bases)
            .map(|(track, base)| {
                let sampled = targets.clamp_eased(&track.target, sample_track(track, tick)?)?;
                let value = base.interpolate(&sampled, track.weight * state.weight)?;
                Ok((track.target.clone(), value))
            })
            .collect::<Result<Vec<_>, String>>()?
    };
    for (target, value) in writes {
        targets.write(world, &target, &value)?;
    }
    Ok(())
}

pub fn sample_sequence(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let (source, state) = load(world, id)?;
    sample_at(world, &source, &state, state.position_ticks)
}

pub fn play_sequence(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let (source, mut state) = load(world, id)?;
    let (start, end) = validation::bounds(&source, &state)?;
    if state.position_ticks == end {
        state.position_ticks = start;
        state.entry_pending = true;
    }
    state.playing = true;
    sample_at(world, &source, &state, state.position_ticks)?;
    world.insert(id, state)
}

pub fn pause_sequence(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let (_, mut state) = load(world, id)?;
    state.playing = false;
    world.insert(id, state)
}

/// Select a named range, or None for the full sequence. Bases are retained;
/// playing a section never captures the last sampled frame as a new blend base.
pub fn play_sequence_section(
    world: &mut EngineWorld,
    id: &str,
    section: Option<&str>,
) -> Result<(), String> {
    let source = world.get::<Sequence>(id).ok_or("Entity has no sequence")?;
    if section.is_some_and(|name| !source.sections.contains_key(name)) {
        return Err("Unknown sequence section".into());
    }
    let (source, mut state) = load(world, id)?;
    state.section = section.map(str::to_owned);
    state.position_ticks = validation::bounds(&source, &state)?.0;
    state.playing = true;
    state.entry_pending = true;
    sample_at(world, &source, &state, state.position_ticks)?;
    world.insert(id, state)?;
    world.mark_presentation_discontinuity();
    Ok(())
}

pub fn set_sequence_weight(world: &mut EngineWorld, id: &str, weight: f32) -> Result<(), String> {
    if !validation::unit_weight(weight) {
        return Err("Sequence weight must be finite within 0..1".into());
    }
    let (source, mut state) = load(world, id)?;
    state.weight = weight;
    sample_at(world, &source, &state, state.position_ticks)?;
    world.insert(id, state)
}

/// Suppressed scrubbing is the default. Forward delivery samples every crossed
/// cue's own property frame, so a skipped particle burst retains its source pose.
/// Trail cues change intent only; their consumer later samples one final pose.
/// Backward delivery is rejected; callers must explicitly choose suppression.
pub fn seek_sequence(
    world: &mut EngineWorld,
    id: &str,
    tick: u32,
    cues: SequenceSeekCues,
) -> Result<(), String> {
    // Reject malformed controls before lazily initializing a just-spawned source.
    let source = world.get::<Sequence>(id).ok_or("Entity has no sequence")?;
    let existing = world.get::<SequenceState>(id);
    let (start, end) = if let Some(state) = existing {
        validation::bounds(source, state)?
    } else {
        (0, source.duration_ticks)
    };
    let old = existing.map_or(0, |state| state.position_ticks);
    if !(start..=end).contains(&tick) {
        return Err("Sequence seek lies outside the selected section".into());
    }
    if cues == SequenceSeekCues::DeliverForward && tick < old {
        return Err("Backward sequence seek requires suppressed cues".into());
    }
    if cues == SequenceSeekCues::DeliverForward {
        preflight_cues(
            world,
            source
                .cues
                .iter()
                .filter(|cue| cue.tick > old && cue.tick <= tick),
            existing.map_or(0, |state| state.delivered_cues),
        )?;
    }
    let (source, mut state) = load(world, id)?;
    if cues == SequenceSeekCues::DeliverForward {
        let old = state.position_ticks;
        deliver_range(world, id, &source, &mut state, old, tick)?;
    }
    state.position_ticks = tick;
    state.entry_pending = false;
    if tick == end {
        state.playing = false;
    }
    sample_at(world, &source, &state, tick)?;
    world.insert(id, state)?;
    world.mark_presentation_discontinuity();
    Ok(())
}

/// Skip to the selected section's final frame and pause, with the same explicit
/// cue policy as seek. End cues are delivered only when requested.
pub fn skip_sequence(
    world: &mut EngineWorld,
    id: &str,
    cues: SequenceSeekCues,
) -> Result<(), String> {
    let source = world.get::<Sequence>(id).ok_or("Entity has no sequence")?;
    let end = world
        .get::<SequenceState>(id)
        .map_or(Ok(source.duration_ticks), |state| {
            validation::bounds(source, state).map(|(_, end)| end)
        })?;
    seek_sequence(world, id, end, cues)
}

fn dispatch(world: &mut EngineWorld, id: &str, cue: &SequenceCue) -> Result<(), String> {
    match &cue.action {
        SequenceCueKind::Marker { name } => world.emit("sequence.marker", id, None, name),
        SequenceCueKind::Audio {
            entity_id,
            cue,
            gain,
            position,
        } => {
            crate::play_cue(
                world,
                entity_id,
                cue,
                crate::AudioPlayOptions {
                    gain: *gain,
                    position: *position,
                },
            )?;
            world.emit("sequence.audio", id, Some(entity_id), cue);
        }
        SequenceCueKind::Particles {
            entity_id,
            count,
            position,
        } => {
            crate::emit_particles(world, entity_id, *count, *position)?;
            world.emit(
                "sequence.particles",
                id,
                Some(entity_id),
                &count.to_string(),
            );
        }
        SequenceCueKind::GpuParticles { entity_id, control } => {
            crate::gpu_particles::control_gpu_particles(world, entity_id, *control)?;
            world.emit(
                "sequence.gpu_particles",
                id,
                Some(entity_id),
                control.name(),
            );
        }
        SequenceCueKind::Trail { entity_id, control } => {
            let name = match control {
                SequenceTrailControl::Play => {
                    crate::play_trail(world, entity_id)?;
                    "play"
                }
                SequenceTrailControl::Pause => {
                    crate::pause_trail(world, entity_id)?;
                    "pause"
                }
                SequenceTrailControl::Stop => {
                    crate::stop_trail(world, entity_id)?;
                    "stop"
                }
                SequenceTrailControl::Restart => {
                    crate::restart_trail(world, entity_id)?;
                    "restart"
                }
                SequenceTrailControl::Break => {
                    crate::break_trail(world, entity_id)?;
                    "break"
                }
            };
            world.emit("sequence.trail", id, Some(entity_id), name);
        }
    }
    Ok(())
}

/// A forward seek may traverse many cues in one command. Check the existing
/// particle queue, trail generations and complete delivery batch before changing
/// output or clocks. Normal playback shares this check across every owner.
fn preflight_cues<'a>(
    world: &EngineWorld,
    cues: impl Iterator<Item = &'a SequenceCue>,
    delivered: u64,
) -> Result<(), String> {
    let mut particles = std::collections::BTreeMap::<&str, (usize, u64)>::new();
    let mut gpu_candidates =
        std::collections::BTreeMap::<&str, engine_model::gpu_particles::GpuParticleState>::new();
    let mut trail_restarts = std::collections::BTreeMap::<&str, u32>::new();
    let mut count = 0u64;
    for cue in cues {
        count += 1;
        if let SequenceCueKind::Particles {
            entity_id, count, ..
        } = &cue.action
        {
            let entry = particles.entry(entity_id).or_default();
            entry.0 += 1;
            entry.1 += u64::from(*count);
        }
        if let SequenceCueKind::GpuParticles { entity_id, control } = &cue.action {
            let source = &world
                .get::<engine_core::GpuParticleEmitter>(entity_id)
                .ok_or("Sequence GPU target is missing")?
                .0;
            if !gpu_candidates.contains_key(entity_id.as_str()) {
                let state = match world.get::<engine_core::GpuParticleState>(entity_id) {
                    Some(state) => state.0.clone(),
                    None => {
                        engine_particles::__particles_internal::gpu_particles_initial_state(source)?
                    }
                };
                gpu_candidates.insert(entity_id, state);
            }
            engine_particles::__particles_internal::gpu_particles_apply_control(
                source,
                gpu_candidates.get_mut(entity_id.as_str()).unwrap(),
                *control,
            )?;
        }
        if let SequenceCueKind::Trail { entity_id, control } = &cue.action {
            let source = world
                .get::<crate::TrailEmitter>(entity_id)
                .ok_or("Sequence trail cue target is missing")?;
            crate::validate_trail_emitter(source)?;
            if *control == SequenceTrailControl::Restart {
                let count = trail_restarts.entry(entity_id).or_default();
                *count = count
                    .checked_add(1)
                    .ok_or("Sequence trail restart count exhausted")?;
            }
        }
    }
    if delivered
        .checked_add(count)
        .is_none_or(|count| count > engine_core::MAX_TICK)
    {
        return Err("Sequence cue counter exhausted".into());
    }
    let frame = last_sequence_cues(world).ok_or("Sequence cue stream is missing")?;
    let retained = if frame.tick == world.tick() {
        frame.deliveries.len()
    } else {
        0
    };
    if retained as u64 + count > MAX_SEQUENCE_DELIVERIES as u64 {
        return Err("Sequence cue frame exceeds 16384 deliveries in one tick; split commands across ticks or suppress seek cues".into());
    }
    for (id, restarts) in trail_restarts {
        if let Some(state) = world.get::<crate::TrailState>(id)
            && state.generation.checked_add(restarts).is_none()
        {
            return Err("Sequence trail cues would exhaust the target generation counter".into());
        }
        // Without state, the first restart begins at generation zero. Even if
        // an earlier non-restart control initializes it, the bounded delivery
        // batch is at most 16384 increments and cannot exhaust a fresh u32.
    }
    for (id, (bursts, count)) in particles {
        let source = world
            .get::<crate::ParticleEmitter>(id)
            .ok_or("Sequence particle cue target is missing")?;
        let (pending_bursts, pending_count) = world.get::<crate::ParticleState>(id).map_or_else(
            || {
                let burst = if source.autoplay { source.burst } else { 0 };
                (usize::from(burst > 0), u64::from(burst))
            },
            |state| {
                (
                    state.pending.len(),
                    state
                        .pending
                        .iter()
                        .map(|burst| u64::from(burst.count))
                        .sum::<u64>(),
                )
            },
        );
        if pending_bursts + bursts > crate::MAX_PARTICLE_BURSTS
            || pending_count + count > u64::from(crate::MAX_WORLD_PARTICLES)
        {
            return Err("Sequence cue delivery would exceed the particle pending queue (32 bursts, 8192 requested particles); suppress seek cues or split the command across ticks".into());
        }
    }
    Ok(())
}

fn deliver_matching(
    world: &mut EngineWorld,
    id: &str,
    source: &Sequence,
    state: &mut SequenceState,
    matches: impl Fn(u32) -> bool,
) -> Result<(), String> {
    let mut cues: Vec<_> = source
        .cues
        .iter()
        .enumerate()
        .filter(|(_, cue)| matches(cue.tick))
        .collect();
    // Stable source order resolves simultaneous cues, independently of map/ECS
    // iteration. UUID-sorted sequence iteration resolves distinct owners.
    cues.sort_by_key(|(index, cue)| (cue.tick, *index));
    for (index, cue) in cues {
        if state.delivered_cues >= engine_core::MAX_TICK {
            return Err("Sequence cue counter exhausted".into());
        }
        sample_at(world, source, state, cue.tick)?;
        dispatch(world, id, cue)?;
        state.delivered_cues += 1;
        let tick = world.tick();
        let frame = world
            .resource_mut::<SequenceCueFrame>()
            .ok_or("Sequence cue stream is missing")?;
        if frame.tick != tick {
            frame.tick = tick;
            frame.deliveries.clear();
        }
        frame.deliveries.push(SequenceCueDelivery {
            owner: id.into(),
            cue_index: index as u32,
            sequence_tick: cue.tick,
            cycle: state.cycles,
            action: cue.action.clone(),
        });
    }
    Ok(())
}

fn deliver_range(
    world: &mut EngineWorld,
    id: &str,
    source: &Sequence,
    state: &mut SequenceState,
    old: u32,
    new: u32,
) -> Result<(), String> {
    deliver_matching(world, id, source, state, |tick| tick > old && tick <= new)
}

fn planned_cues<'a>(
    source: &'a Sequence,
    state: Option<&SequenceState>,
) -> Result<Vec<&'a SequenceCue>, String> {
    match state {
        Some(state) => validation::validate_source_state(source, state)?,
        None => validate_sequence(source)?,
    }
    if !state.map_or(source.autoplay, |state| state.playing) {
        return Ok(Vec::new());
    }
    let (start, end) = state.map_or(Ok((0, source.duration_ticks)), |state| {
        validation::bounds(source, state)
    })?;
    if source.cues.is_empty() {
        return Ok(Vec::new());
    }
    let old = state.map_or(0, |state| state.position_ticks);
    let next = (old + 1).min(end);
    let entry = source
        .cues
        .iter()
        .filter(|cue| state.is_none_or(|state| state.entry_pending) && cue.tick == old);
    let crossed = source
        .cues
        .iter()
        .filter(|cue| cue.tick > old && cue.tick <= next);
    let wrapped = source
        .cues
        .iter()
        .filter(|cue| next == end && source.looped && cue.tick == start);
    Ok(entry.chain(crossed).chain(wrapped).collect())
}

pub(crate) fn update_sequence(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let (has_cues, delivered) = {
        let source = world.get::<Sequence>(id).ok_or("Entity has no sequence")?;
        let state = world.get::<SequenceState>(id);
        let cues = planned_cues(source, state)?;
        let delivered = state.map_or(0, |state| state.delivered_cues);
        if !cues.is_empty() {
            preflight_cues(world, cues.iter().copied(), delivered)?;
        }
        (!cues.is_empty(), delivered)
    };
    let _ = delivered;
    update_sequence_validated(world, id, has_cues)
}

fn update_sequence_validated(
    world: &mut EngineWorld,
    id: &str,
    has_cues: bool,
) -> Result<(), String> {
    if world.get::<SequenceState>(id).is_none() {
        ensure_state(world, id)?;
    }
    let (playing, start, end, old, next, looped, cycles) = {
        let source = world.get::<Sequence>(id).ok_or("Entity has no sequence")?;
        let state = world.get::<SequenceState>(id).unwrap();
        if !state.playing {
            return Ok(());
        }
        let (start, end) = validation::bounds(source, state)?;
        let old = state.position_ticks;
        let next = (old + 1).min(end);
        (
            state.playing,
            start,
            end,
            old,
            next,
            source.looped,
            state.cycles,
        )
    };
    if !playing {
        return Ok(());
    }
    if next == end && looped && cycles >= engine_core::MAX_TICK {
        return Err("Sequence cycle counter exhausted".into());
    }
    if !has_cues {
        let (next_position, next_cycles, next_playing, event) = if next == end && looped {
            (
                start,
                cycles + 1,
                true,
                Some(("sequence.looped", "Sequence range completed")),
            )
        } else if next == end {
            (
                next,
                cycles,
                false,
                Some(("sequence.finished", "Sequence reached its final frame")),
            )
        } else {
            (next, cycles, true, None)
        };
        if let Some((kind, message)) = event {
            world.emit(kind, id, None, message);
        }
        sample_at_borrowed(world, id, next_position)?;
        let state = world.get_mut::<SequenceState>(id).unwrap();
        state.entry_pending = false;
        state.cycles = next_cycles;
        state.position_ticks = next_position;
        state.playing = next_playing;
        return Ok(());
    }
    let source = world.get::<Sequence>(id).unwrap().clone();
    let mut state = world.get::<SequenceState>(id).unwrap().clone();
    if state.entry_pending {
        let position = state.position_ticks;
        deliver_matching(world, id, &source, &mut state, |tick| tick == position)?;
        state.entry_pending = false;
    }
    deliver_range(world, id, &source, &mut state, old, next)?;
    if next == end && source.looped {
        state.cycles += 1;
        state.position_ticks = start;
        deliver_matching(world, id, &source, &mut state, |tick| tick == start)?;
        world.emit("sequence.looped", id, None, "Sequence range completed");
    } else {
        state.position_ticks = next;
        if next == end {
            state.playing = false;
            world.emit(
                "sequence.finished",
                id,
                None,
                "Sequence reached its final frame",
            );
        }
    }
    sample_at(world, &source, &state, state.position_ticks)?;
    world.insert(id, state)
}

/// Fresh startup and additive admission initialize missing state only. Existing
/// clocks, captured bases, sampled output and pending entry cues remain intact.
pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<Sequence>() {
        return Ok(());
    }
    let uninitialized: Vec<String> = world
        .iter::<Sequence>()
        .filter(|(id, _)| world.get::<SequenceState>(id).is_none())
        .map(|(id, _)| id.to_owned())
        .collect();
    for id in uninitialized {
        ensure_state(world, &id)?;
    }
    Ok(())
}

pub(crate) fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<Sequence>() {
        return Ok(());
    }
    let ids = world.query_active::<Sequence>();
    if ids.is_empty() {
        return Ok(());
    }
    // Check the complete normal batch before any owner samples or dispatches;
    // controls earlier in this tick may already have consumed stream capacity.
    let mut pending = Vec::new();
    let mut has_cues = Vec::with_capacity(ids.len());
    for id in &ids {
        let source = world.get::<Sequence>(id).unwrap();
        let state = world.get::<SequenceState>(id);
        let cues = planned_cues(source, state)?;
        let delivered = state.map_or(0, |s| s.delivered_cues);
        if delivered
            .checked_add(cues.len() as u64)
            .is_none_or(|total| total > engine_core::MAX_TICK)
        {
            return Err("Sequence cue counter exhausted".into());
        }
        has_cues.push(!cues.is_empty());
        pending.extend(cues);
    }
    if !pending.is_empty() {
        preflight_cues(world, pending.into_iter(), 0)?;
    }
    for (id, seq_has_cues) in ids.into_iter().zip(has_cues) {
        update_sequence_validated(world, &id, seq_has_cues)?;
    }
    Ok(())
}
