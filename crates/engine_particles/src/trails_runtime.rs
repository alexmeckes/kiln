use super::*;
use engine_core::{EngineWorld, EntityHandle, MAX_TICK, TickContext};
use glam::{Mat4, Vec3};

const PARALLEL_TRAIL_THRESHOLD: usize = 8;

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
pub(crate) fn apply_sequence_control_on_state(
    owner_matrix: Mat4,
    target_matrix: Mat4,
    tick: u64,
    source: &TrailEmitter,
    existing: Option<&TrailState>,
    action: &str,
) -> Result<TrailState, String> {
    validate_trail_emitter(source)?;
    validation::validate_frames_matrices(owner_matrix, target_matrix, source)?;
    if action == "restart" {
        let generation = existing.map_or(Ok(0), |state| {
            state
                .generation
                .checked_add(1)
                .ok_or("Trail generation exhausted")
        })?;
        let mut state = initial_state(source, generation, tick)?;
        state.playing = true;
        state.emitting = true;
        return Ok(state);
    }
    let mut state = match existing {
        Some(state) => {
            validation::validate_history(source, state, tick)?;
            state.clone()
        }
        None => initial_state(source, 0, tick)?,
    };
    match action {
        "play" => {
            state.break_pending |= !state.playing || !state.emitting;
            state.playing = true;
            state.emitting = true;
        }
        "pause" => {
            state.playing = false;
            state.break_pending = true;
        }
        "stop" => {
            state.playing = true;
            state.emitting = false;
            state.break_pending = true;
        }
        "break" => {
            state.break_pending = true;
        }
        _ => return Err(format!("Unknown trail control {action}")),
    }
    Ok(state)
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
fn sample_from_frames(
    tick: u64,
    owner: Mat4,
    target: Mat4,
    source: &TrailEmitter,
    state: &mut TrailState,
    emission_tick: u64,
) -> Result<(), String> {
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
        born_tick: tick,
        born_elapsed_tick: state.elapsed_ticks,
        born_emission_tick: emission_tick,
        position: position.to_array(),
    });
    state.next_serial = next_serial;
    state.recorded += 1;
    state.break_pending = false;
    Ok(())
}

fn step_trail_state(
    tick: u64,
    source: &TrailEmitter,
    state: &mut TrailState,
    frames: Option<(Mat4, Mat4)>,
) -> Result<(), String> {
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
            let (owner, target) = frames.expect("precomputed frames for due trail sample");
            sample_from_frames(tick, owner, target, source, state, birth_emission_tick)?;
        }
    }
    validate_trail_state(state)
}

pub(crate) fn update(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<TrailEmitter>() && !world.has_component_type::<TrailState>() {
        return Ok(());
    }
    // Check all completed histories before any emitter enters the current update.
    // A per-emitter whole-world check after insertion would see a clock one ahead.
    validate_world(world)?;
    let handles: Vec<EntityHandle> = world
        .iter_handles::<TrailEmitter>()
        .map(|(h, _)| h)
        .collect();
    if handles.is_empty() {
        return Ok(());
    }
    let tick = world.tick();
    let mut active_playing = 0usize;
    for &handle in &handles {
        if world.get_by_handle::<TrailState>(handle).is_none() {
            let source = world.get_by_handle::<TrailEmitter>(handle).unwrap();
            let state = initial_state(source, 0, tick)?;
            let id = world.entity_id(handle).unwrap().to_owned();
            world.insert(&id, state)?;
        }
        let view = world.entity_view_by_handle(handle).unwrap();
        let active = view.is_active();
        let state = view.get::<TrailState>().unwrap();
        if active && state.playing {
            active_playing += 1;
        }
    }

    if active_playing >= PARALLEL_TRAIL_THRESHOLD && crate::parallel::worker_count() > 1 {
        struct TrailWork {
            handle: EntityHandle,
            state: TrailState,
            frames: Option<(Mat4, Mat4)>,
        }
        let mut work = Vec::with_capacity(active_playing);
        for &handle in &handles {
            let view = world.entity_view_by_handle(handle).unwrap();
            if !view.is_active() {
                if !view.get::<TrailState>().unwrap().break_pending {
                    world
                        .get_mut_by_handle::<TrailState>(handle)
                        .unwrap()
                        .break_pending = true;
                }
                continue;
            }
            let state_ref = view.get::<TrailState>().unwrap();
            if !state_ref.playing {
                continue;
            }
            let source = view.get::<TrailEmitter>().unwrap();
            let due = state_ref.emitting
                && state_ref
                    .emission_ticks
                    .is_multiple_of(u64::from(source.sample_interval_ticks));
            let frames = if due {
                Some(validation::frames(world, view.id(), source)?)
            } else {
                None
            };
            let state = std::mem::replace(
                world.get_mut_by_handle::<TrailState>(handle).unwrap(),
                empty_trail_state(),
            );
            work.push(TrailWork {
                handle,
                state,
                frames,
            });
        }
        let world_ref: &EngineWorld = &*world;
        let par_res = crate::parallel::try_for_each_chunk_mut(&mut work, 1, |_, chunk| {
            for item in chunk.iter_mut() {
                let source = world_ref
                    .get_by_handle::<TrailEmitter>(item.handle)
                    .unwrap();
                step_trail_state(tick, source, &mut item.state, item.frames)?;
            }
            Ok::<(), String>(())
        });
        for item in work {
            *world.get_mut_by_handle::<TrailState>(item.handle).unwrap() = item.state;
        }
        return par_res;
    }

    for handle in handles {
        let view = world.entity_view_by_handle(handle).unwrap();
        if !view.is_active() {
            if !view.get::<TrailState>().unwrap().break_pending {
                world
                    .get_mut_by_handle::<TrailState>(handle)
                    .unwrap()
                    .break_pending = true;
            }
            continue;
        }
        if !view.get::<TrailState>().unwrap().playing {
            continue;
        }
        let mut state = std::mem::replace(
            world.get_mut_by_handle::<TrailState>(handle).unwrap(),
            empty_trail_state(),
        );
        let result = (|| -> Result<(), String> {
            let source = world.get_by_handle::<TrailEmitter>(handle).unwrap();
            let due = state.emitting
                && state
                    .emission_ticks
                    .is_multiple_of(u64::from(source.sample_interval_ticks));
            let frames = if due {
                let id = world.entity_id(handle).unwrap();
                Some(validation::frames(world, id, source)?)
            } else {
                None
            };
            step_trail_state(tick, source, &mut state, frames)
        })();
        *world.get_mut_by_handle::<TrailState>(handle).unwrap() = state;
        result?;
    }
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
    let mut updates: Vec<(engine_core::EntityHandle, TrailState)> = Vec::new();
    for (handle, source) in world.iter_handles::<TrailEmitter>()? {
        let id = world.entity_id(handle)?.unwrap();
        let (mut state, mut dirty) = match world.get_by_handle::<TrailState>(handle)? {
            Some(existing) => (existing.clone(), false),
            None => (initial_state(source, 0, world.tick())?, true),
        };
        if !world.is_entity_active(id)? {
            if !state.break_pending {
                state.break_pending = true;
                dirty = true;
            }
            if dirty {
                updates.push((handle, state));
            }
            continue;
        }
        if !state.playing {
            if dirty {
                updates.push((handle, state));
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
        updates.push((handle, state));
    }
    if !updates.is_empty() {
        out.set_components_by_handle(updates)?;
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

#[cfg(test)]
mod parallel_tests {
    use super::*;
    use engine_core::{EngineBuilder, InputState, Transform};
    use engine_model::{EntityDef, Scene};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn multi_emitter_parallel_trails_match_deterministic_checkpoint_and_replay() {
        let mut entities = BTreeMap::new();
        for i in 0..12usize {
            entities.insert(
                format!("f5000000-0000-4000-8000-{i:012}"),
                EntityDef {
                    label: format!("Trail {i}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            json!(Transform {
                                translation: [i as f32 * 2.0, 0.0, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            TRAIL_EMITTER.into(),
                            json!(TrailEmitter {
                                autoplay: true,
                                capacity: 32,
                                lifetime_ticks: 10,
                                min_distance: 0.01,
                                ..Default::default()
                            }),
                        ),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "f5000000-0000-4000-8000-999999999999".into(),
            label: "Parallel trails parity".into(),
            entities,
        };
        let build = || {
            let mut b = EngineBuilder::new();
            b.add_plugin(crate::ParticlesPlugin).unwrap();
            b.add_system(
                engine_core::SystemDescriptor::new("test.move_trails")
                    .writes(engine_model::TRANSFORM)
                    .before("features.trails"),
                |world, ctx| {
                    let handles: Vec<EntityHandle> = world.handles().to_vec();
                    for (idx, h) in handles.into_iter().enumerate() {
                        if let Some(t) = world.get_mut_by_handle::<Transform>(h) {
                            t.translation[2] = (ctx.tick as f32) * 0.25 + (idx as f32) * 0.05;
                        }
                    }
                    Ok(())
                },
            )
            .unwrap();
            b.build(scene.clone(), 42).unwrap()
        };
        let mut run_a = build();
        let mut run_b = build();
        for tick in 0..16u64 {
            run_a.step(InputState::default()).unwrap();
            run_b.step(InputState::default()).unwrap();
            assert_eq!(
                run_a.state_hash().unwrap(),
                run_b.state_hash().unwrap(),
                "parallel trail state_hash mismatch at tick {tick}"
            );
        }
        let cp = run_a.checkpoint().unwrap();
        let mut restored = build();
        restored.restore(cp).unwrap();
        assert_eq!(restored.state_hash().unwrap(), run_a.state_hash().unwrap());
    }
}
