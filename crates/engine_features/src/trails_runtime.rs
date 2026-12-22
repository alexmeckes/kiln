use super::*;
use engine_core::{EngineWorld, MAX_TICK, TickContext};
use glam::Vec3;

fn initial_state(source: &TrailEmitter, generation: u32, tick: u64) -> Result<TrailState, String> {
    validate_trail_emitter(source)?;
    Ok(TrailState {
        source_hash: trail_source_hash(source)?,
        generation,
        admitted_tick: tick,
        playing: source.autoplay,
        emitting: source.autoplay,
        break_pending: true,
        elapsed_ticks: 0,
        emission_ticks: 0,
        sample_attempts: 0,
        skipped: 0,
        recorded: 0,
        expired: 0,
        trimmed: 0,
        next_serial: 0,
        points: Vec::new(),
    })
}
fn ensure_state(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let source = world
        .get::<TrailEmitter>(id)
        .ok_or("Entity has no trail emitter")?;
    validate_trail_emitter(source)?;
    validation::frames(world, id, source)?;
    if let Some(state) = world.get::<TrailState>(id) {
        validation::validate_history(source, state, world.tick())?;
    } else {
        let state = initial_state(source, 0, world.tick())?;
        world.insert(id, state)?;
    }
    Ok(())
}
fn empty_trail_state() -> TrailState {
    TrailState {
        source_hash: String::new(),
        generation: 0,
        admitted_tick: 0,
        playing: false,
        emitting: false,
        break_pending: true,
        elapsed_ticks: 0,
        emission_ticks: 0,
        sample_attempts: 0,
        skipped: 0,
        recorded: 0,
        expired: 0,
        trimmed: 0,
        next_serial: 0,
        points: Vec::new(),
    }
}
/// Resume retained clocks. Unobserved movement during a pause/stop starts a strip.
pub fn play_trail(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    let state = world.get_mut::<TrailState>(id).unwrap();
    state.break_pending |= !state.playing || !state.emitting;
    state.playing = true;
    state.emitting = true;
    Ok(())
}
pub fn pause_trail(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    let state = world.get_mut::<TrailState>(id).unwrap();
    state.playing = false;
    state.break_pending = true;
    Ok(())
}
/// Drain existing points without advancing the emission phase.
pub fn stop_trail(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    let state = world.get_mut::<TrailState>(id).unwrap();
    state.playing = true;
    state.emitting = false;
    state.break_pending = true;
    Ok(())
}
pub fn break_trail(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    world.get_mut::<TrailState>(id).unwrap().break_pending = true;
    Ok(())
}
/// The sole live source-change boundary: validate first, then discard old history.
pub fn restart_trail(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let source = world
        .get::<TrailEmitter>(id)
        .ok_or("Entity has no trail emitter")?;
    validate_trail_emitter(source)?;
    validation::frames(world, id, source)?;
    let generation = world.get::<TrailState>(id).map_or(Ok(0), |state| {
        state
            .generation
            .checked_add(1)
            .ok_or("Trail generation exhausted")
    })?;
    let mut state = initial_state(source, generation, world.tick())?;
    state.playing = true;
    state.emitting = true;
    world.insert(id, state)
}
pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<TrailEmitter>()
        && !world.has_component_type::<TrailState>()
        && !world.has_component_type::<crate::ParticleEmitter>()
    {
        return Ok(());
    }
    validation::validate_population(world)?;
    if world.has_component_type::<TrailEmitter>() {
        for id in world.query::<TrailEmitter>() {
            ensure_state(world, &id)?;
        }
    }
    validate_world(world)
}
fn advance_clock(value: u64) -> Result<u64, String> {
    value
        .checked_add(1)
        .filter(|n| *n <= MAX_TICK)
        .ok_or_else(|| "Trail clock exhausted".into())
}
pub(crate) fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<TrailEmitter>() && !world.has_component_type::<TrailState>() {
        return Ok(());
    }
    // Check all completed histories before any emitter enters the current update.
    // A per-emitter whole-world check after insertion would see a clock one ahead.
    validate_world(world)?;
    for id in world.query::<TrailEmitter>() {
        if world.get::<TrailState>(&id).is_none() {
            let source = world.get::<TrailEmitter>(&id).unwrap();
            let state = initial_state(source, 0, world.tick())?;
            world.insert(&id, state)?;
        }
        if !world.is_entity_active(&id) {
            if !world.get::<TrailState>(&id).unwrap().break_pending {
                world.get_mut::<TrailState>(&id).unwrap().break_pending = true;
            }
            continue;
        }
        if !world.get::<TrailState>(&id).unwrap().playing {
            continue;
        }
        let mut state = std::mem::replace(
            world.get_mut::<TrailState>(&id).unwrap(),
            empty_trail_state(),
        );
        let result = (|| -> Result<(), String> {
            let source = world.get::<TrailEmitter>(&id).unwrap();
            state.elapsed_ticks = advance_clock(state.elapsed_ticks)?;
            let expired = state
                .points
                .iter()
                .take_while(|point| {
                    state.elapsed_ticks - point.born_elapsed_tick
                        >= u64::from(source.lifetime_ticks)
                })
                .count();
            state.points.drain(..expired);
            state.expired += expired as u64;
            if state.emitting {
                let birth_emission_tick = state.emission_ticks;
                let due =
                    birth_emission_tick.is_multiple_of(u64::from(source.sample_interval_ticks));
                state.emission_ticks = advance_clock(state.emission_ticks)?;
                if due {
                    state.sample_attempts = advance_clock(state.sample_attempts)?;
                    sample(world, &id, source, &mut state, birth_emission_tick)?;
                }
            }
            validate_trail_state(&state)
        })();
        *world.get_mut::<TrailState>(&id).unwrap() = state;
        result?;
    }
    Ok(())
}
fn sample(
    world: &EngineWorld,
    id: &str,
    source: &TrailEmitter,
    state: &mut TrailState,
    emission_tick: u64,
) -> Result<(), String> {
    let (owner, target) = validation::frames(world, id, source)?;
    let point = target.transform_point3(Vec3::from_array(source.sample_offset));
    let distance = state
        .points
        .last()
        .map(|last| presentation::position(source, last, owner).map(|last| point.distance(last)))
        .transpose()?;
    let starts_strip =
        state.break_pending || distance.is_none_or(|distance| distance > source.break_distance);
    if !starts_strip
        && distance.is_some_and(|distance| distance == 0. || distance < source.min_distance)
    {
        state.skipped += 1;
        return Ok(());
    }
    let serial = state.next_serial;
    let next_serial = serial
        .checked_add(1)
        .ok_or("Trail point serial exhausted")?;
    let strip_serial = if starts_strip {
        serial
    } else {
        state.points.last().unwrap().strip_serial
    };
    let position = match source.space {
        TrailSpace::World => point,
        TrailSpace::Local => owner.inverse().transform_point3(point),
    };
    if !validation::bounded(&position.to_array(), 10000000.) {
        return Err("Trail sample exceeds storage bounds".into());
    }
    if state.points.len() == source.capacity as usize {
        state.points.remove(0);
        state.trimmed += 1;
    }
    state.points.push(TrailPoint {
        serial,
        strip_serial,
        born_tick: world.tick(),
        born_elapsed_tick: state.elapsed_ticks,
        born_emission_tick: emission_tick,
        position: position.to_array(),
    });
    state.next_serial = next_serial;
    state.recorded += 1;
    state.break_pending = false;
    Ok(())
}

pub(crate) fn update_parallel(
    world: &engine_core::ReadWorld<'_>,
    _: &TickContext,
    out: &mut engine_core::ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<TrailEmitter>() && !world.has_component_type::<TrailState>() {
        return Ok(());
    }
    validation::validate_world_read(world)?;
    let mut updates: Vec<(String, TrailState)> = Vec::new();
    for (id, source) in world.iter::<TrailEmitter>()? {
        let (mut state, mut dirty) = match world.get::<TrailState>(id)? {
            Some(existing) => (existing.clone(), false),
            None => (initial_state(source, 0, world.tick())?, true),
        };
        if !world.is_entity_active(id)? {
            if !state.break_pending {
                state.break_pending = true;
                dirty = true;
            }
            if dirty {
                updates.push((id.to_owned(), state));
            }
            continue;
        }
        if !state.playing {
            if dirty {
                updates.push((id.to_owned(), state));
            }
            continue;
        }
        state.elapsed_ticks = advance_clock(state.elapsed_ticks)?;
        let expired = state
            .points
            .iter()
            .take_while(|point| {
                state.elapsed_ticks - point.born_elapsed_tick >= u64::from(source.lifetime_ticks)
            })
            .count();
        state.points.drain(..expired);
        state.expired += expired as u64;
        if state.emitting {
            let birth_emission_tick = state.emission_ticks;
            let due = birth_emission_tick.is_multiple_of(u64::from(source.sample_interval_ticks));
            state.emission_ticks = advance_clock(state.emission_ticks)?;
            if due {
                state.sample_attempts = advance_clock(state.sample_attempts)?;
                sample_read(world, id, source, &mut state, birth_emission_tick)?;
            }
        }
        validate_trail_state(&state)?;
        updates.push((id.to_owned(), state));
    }
    if !updates.is_empty() {
        out.set_components(updates)?;
    }
    Ok(())
}

fn sample_read(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
    source: &TrailEmitter,
    state: &mut TrailState,
    emission_tick: u64,
) -> Result<(), String> {
    let (owner, target) = validation::frames_read(world, id, source)?;
    let point = target.transform_point3(Vec3::from_array(source.sample_offset));
    let distance = state
        .points
        .last()
        .map(|last| presentation::position(source, last, owner).map(|last| point.distance(last)))
        .transpose()?;
    let starts_strip =
        state.break_pending || distance.is_none_or(|distance| distance > source.break_distance);
    if !starts_strip
        && distance.is_some_and(|distance| distance == 0. || distance < source.min_distance)
    {
        state.skipped += 1;
        return Ok(());
    }
    let serial = state.next_serial;
    let next_serial = serial
        .checked_add(1)
        .ok_or("Trail point serial exhausted")?;
    let strip_serial = if starts_strip {
        serial
    } else {
        state.points.last().unwrap().strip_serial
    };
    let position = match source.space {
        TrailSpace::World => point,
        TrailSpace::Local => owner.inverse().transform_point3(point),
    };
    if !validation::bounded(&position.to_array(), 10000000.) {
        return Err("Trail sample exceeds storage bounds".into());
    }
    if state.points.len() == source.capacity as usize {
        state.points.remove(0);
        state.trimmed += 1;
    }
    state.points.push(TrailPoint {
        serial,
        strip_serial,
        born_tick: world.tick(),
        born_elapsed_tick: state.elapsed_ticks,
        born_emission_tick: emission_tick,
        position: position.to_array(),
    });
    state.next_serial = next_serial;
    state.recorded += 1;
    state.break_pending = false;
    Ok(())
}
