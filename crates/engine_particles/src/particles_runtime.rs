use super::*;
use engine_core::{EngineWorld, EntityHandle, TickContext};
use glam::{Mat4, Vec3};

pub(super) fn initial_state(
    source: &ParticleEmitter,
    generation: u32,
) -> Result<ParticleState, String> {
    // A trusted system may mutate a freshly spawned typed source before its
    // first particle update. Reject it before hashing or schedule arithmetic.
    validate_particle_emitter(source)?;
    Ok(ParticleState {
        source_hash: particle_source_hash(source)?,
        playing: true,
        emitting: source.autoplay,
        generation,
        elapsed_ticks: 0,
        emission_ticks: 0,
        rate_remainder: 0,
        next_serial: 0,
        emitted: 0,
        dropped: 0,
        expired: 0,
        sub_emitted: 0,
        sub_dropped: 0,
        particles: Vec::new(),
        pending: Vec::new(),
        trails: source.trail.as_ref().map(|_| ParticleTrails::default()),
    })
}
fn ensure_state(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let source = world
        .get::<ParticleEmitter>(id)
        .ok_or("Entity has no particle emitter")?;
    if world.get::<ParticleState>(id).is_none() {
        let mut state = initial_state(source, 0)?;
        if source.autoplay && source.burst > 0 {
            state.pending.push(ParticleBurst {
                count: source.burst,
                birth_frame: birth_frame(world, id, source, None)?,
            });
        }
        world.insert(id, state)?;
    }
    Ok(())
}
pub(super) fn birth_frame(
    world: &EngineWorld,
    id: &str,
    source: &ParticleEmitter,
    position: Option<[f32; 3]>,
) -> Result<[[f32; 4]; 4], String> {
    let matrix = world.world_matrix(id)?;
    validation::validate_frame(&matrix.to_cols_array_2d())?;
    if position.is_some_and(|p| p.iter().any(|v| !v.is_finite() || v.abs() > 100000.)) {
        return Err("Particle burst world position must be finite within 100000 metres".into());
    }
    let frame = match source.space {
        ParticleSpace::World => {
            let mut frame = matrix;
            if let Some(position) = position {
                frame.w_axis = Vec3::from_array(position).extend(1.);
            }
            frame
        }
        ParticleSpace::Local => {
            let point = position
                .map(|p| matrix.inverse().transform_point3(Vec3::from_array(p)))
                .unwrap_or(Vec3::ZERO);
            Mat4::from_translation(point)
        }
    };
    validation::validate_frame(&frame.to_cols_array_2d())?;
    Ok(frame.to_cols_array_2d())
}
pub(super) fn birth_frame_from_matrix(
    matrix: Mat4,
    source: &ParticleEmitter,
    position: Option<[f32; 3]>,
) -> Result<[[f32; 4]; 4], String> {
    validation::validate_frame(&matrix.to_cols_array_2d())?;
    if position.is_some_and(|p| p.iter().any(|v| !v.is_finite() || v.abs() > 100000.)) {
        return Err("Particle burst world position must be finite within 100000 metres".into());
    }
    let frame = match source.space {
        ParticleSpace::World => {
            let mut frame = matrix;
            if let Some(position) = position {
                frame.w_axis = Vec3::from_array(position).extend(1.);
            }
            frame
        }
        ParticleSpace::Local => {
            let point = position
                .map(|p| matrix.inverse().transform_point3(Vec3::from_array(p)))
                .unwrap_or(Vec3::ZERO);
            Mat4::from_translation(point)
        }
    };
    validation::validate_frame(&frame.to_cols_array_2d())?;
    Ok(frame.to_cols_array_2d())
}

pub(crate) fn emit_particles_on_state(
    world_matrix: Mat4,
    source: &ParticleEmitter,
    existing: Option<&ParticleState>,
    count: u32,
    world_position: Option<[f32; 3]>,
) -> Result<ParticleState, String> {
    if count == 0 || count > MAX_WORLD_PARTICLES {
        return Err("Particle burst count must be 1..8192".into());
    }
    let frame = birth_frame_from_matrix(world_matrix, source, world_position)?;
    let mut state = match existing {
        Some(s) => s.clone(),
        None => {
            let mut init = initial_state(source, 0)?;
            if source.autoplay && source.burst > 0 {
                init.pending.push(ParticleBurst {
                    count: source.burst,
                    birth_frame: birth_frame_from_matrix(world_matrix, source, None)?,
                });
            }
            init
        }
    };
    validation::validate_particle_state(&state)?;
    if state.pending.len() >= MAX_PARTICLE_BURSTS
        || state.pending.iter().map(|b| b.count).sum::<u32>() + count > MAX_WORLD_PARTICLES
    {
        return Err(
            "Particle pending commands exceed 32 bursts or 8192 requested particles".into(),
        );
    }
    state.playing = true;
    state.pending.push(ParticleBurst {
        count,
        birth_frame: frame,
    });
    Ok(state)
}

/// Queue an event burst at this command's emitter frame or explicit world origin.
/// It resumes the particle clock, but does not enable continuous emission.
pub fn emit_particles(
    world: &mut EngineWorld,
    id: &str,
    count: u32,
    world_position: Option<[f32; 3]>,
) -> Result<(), String> {
    if try_emit_particles(world, id, count, world_position)? {
        Ok(())
    } else {
        Err("Particle pending commands exceed 32 bursts or 8192 requested particles".into())
    }
}

/// Queue a visual burst if capacity permits. `false` is ordinary overload, not
/// a system failure. Invalid arguments/state still return an error. A rejected
/// burst consumes neither sampler serials nor simulation clocks.
pub fn try_emit_particles(
    world: &mut EngineWorld,
    id: &str,
    count: u32,
    world_position: Option<[f32; 3]>,
) -> Result<bool, String> {
    if count == 0 || count > MAX_WORLD_PARTICLES {
        return Err("Particle burst count must be 1..8192".into());
    }
    let source = world
        .get::<ParticleEmitter>(id)
        .ok_or("Entity has no particle emitter")?;
    let frame = birth_frame(world, id, source, world_position)?;
    ensure_state(world, id)?;
    let state = world.get::<ParticleState>(id).unwrap();
    // Validate the retained state before mutation. Appending a bounded,
    // validated frame and setting `playing` cannot invalidate any other field;
    // there is no need to clone/serialize every live particle for this command.
    validation::validate_particle_state(state)?;
    if state.pending.len() >= MAX_PARTICLE_BURSTS
        || state.pending.iter().map(|b| b.count).sum::<u32>() + count > MAX_WORLD_PARTICLES
    {
        return Ok(false);
    }
    let state = world.get_mut::<ParticleState>(id).unwrap();
    state.playing = true;
    state.pending.push(ParticleBurst {
        count,
        birth_frame: frame,
    });
    Ok(true)
}
fn empty_particle_state() -> ParticleState {
    ParticleState {
        source_hash: String::new(),
        playing: false,
        emitting: false,
        generation: 0,
        elapsed_ticks: 0,
        emission_ticks: 0,
        rate_remainder: 0,
        next_serial: 0,
        emitted: 0,
        dropped: 0,
        expired: 0,
        sub_emitted: 0,
        sub_dropped: 0,
        particles: Vec::new(),
        pending: Vec::new(),
        trails: None,
    }
}
pub fn play_particles(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    validation::validate_particle_state(world.get::<ParticleState>(id).unwrap())?;
    let state = world.get_mut::<ParticleState>(id).unwrap();
    state.playing = true;
    state.emitting = true;
    Ok(())
}
pub fn pause_particles(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    validation::validate_particle_state(world.get::<ParticleState>(id).unwrap())?;
    world.get_mut::<ParticleState>(id).unwrap().playing = false;
    Ok(())
}
/// Stop scheduled/continuous production and discard queued commands. Existing
/// particles drain; a later play resumes the retained emission schedule clock.
pub fn stop_particles(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    ensure_state(world, id)?;
    validation::validate_particle_state(world.get::<ParticleState>(id).unwrap())?;
    let state = world.get_mut::<ParticleState>(id).unwrap();
    state.playing = true;
    state.emitting = false;
    state.pending.clear();
    Ok(())
}
/// Reset private sampling and all live births, then start the authored rate/burst.
/// This is also the explicit boundary for changing an emitter's authored parameters.
pub fn restart_particles(world: &mut EngineWorld, id: &str) -> Result<(), String> {
    let source = world
        .get::<ParticleEmitter>(id)
        .ok_or("Entity has no particle emitter")?
        .clone();
    validate_particle_emitter(&source)?;
    let generation = world.get::<ParticleState>(id).map_or(Ok(0), |s| {
        s.generation
            .checked_add(1)
            .ok_or("Particle generation exhausted")
    })?;
    let mut state = initial_state(&source, generation)?;
    state.emitting = true;
    if source.burst > 0 {
        state.pending.push(ParticleBurst {
            count: source.burst,
            birth_frame: birth_frame(world, id, &source, None)?,
        });
    }
    world.insert(id, state)
}
pub(crate) fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<ParticleEmitter>() {
        return validate_world(world);
    }
    for id in world.query::<ParticleEmitter>() {
        ensure_state(world, &id)?;
    }
    validate_world(world)
}
const PARALLEL_PARTICLE_THRESHOLD: usize = 1_024;
const PARALLEL_EMITTER_THRESHOLD: usize = 4;
const MAX_PARTICLE_CHUNKS: usize = 32;
const MAX_EMITTER_SCRATCH_CAP: usize = 256;
const MAX_DELIVERY_SCRATCH_CAP: usize = 2_048;
const MAX_CHUNK_DELIVERY_SCRATCH_CAP: usize = 512;
const MAX_PENDING_BURST_SCRATCH_CAP: usize = MAX_PARTICLE_BURSTS;

type SubDelivery = (String, ParticleSubEmitter, [f32; 3]);

fn cap_vec<T>(vec: &mut Vec<T>, max_cap: usize) {
    vec.clear();
    if vec.capacity() > max_cap {
        vec.shrink_to_fit();
    }
}

struct ParticleChunkOutput {
    any_expired: bool,
    deliveries: Vec<SubDelivery>,
}

struct EmitterWork {
    handle: EntityHandle,
    id: String,
    local_frame: Option<Mat4>,
    state: ParticleState,
    deliveries: Vec<SubDelivery>,
}

#[derive(Default)]
struct ParticleRuntimeScratch {
    emitter_handles: Vec<EntityHandle>,
    deliveries: Vec<SubDelivery>,
    work: Vec<EmitterWork>,
    chunk_outputs: Vec<ParticleChunkOutput>,
    pending_bursts: Vec<ParticleBurst>,
}

impl ParticleRuntimeScratch {
    fn reset_and_cap(&mut self) {
        cap_vec(&mut self.emitter_handles, MAX_EMITTER_SCRATCH_CAP);
        cap_vec(&mut self.deliveries, MAX_DELIVERY_SCRATCH_CAP);
        if self.work.len() > MAX_EMITTER_SCRATCH_CAP {
            self.work.truncate(MAX_EMITTER_SCRATCH_CAP);
        }
        if self.work.capacity() > MAX_EMITTER_SCRATCH_CAP {
            self.work.shrink_to_fit();
        }
        for slot in &mut self.work {
            slot.id.clear();
            if slot.id.capacity() > 64 {
                slot.id.shrink_to_fit();
            }
            slot.local_frame = None;
            slot.state = empty_particle_state();
            cap_vec(&mut slot.deliveries, MAX_CHUNK_DELIVERY_SCRATCH_CAP);
        }
        if self.chunk_outputs.len() > MAX_PARTICLE_CHUNKS {
            self.chunk_outputs.truncate(MAX_PARTICLE_CHUNKS);
        }
        if self.chunk_outputs.capacity() > MAX_PARTICLE_CHUNKS {
            self.chunk_outputs.shrink_to_fit();
        }
        for chunk in &mut self.chunk_outputs {
            chunk.any_expired = false;
            cap_vec(&mut chunk.deliveries, MAX_CHUNK_DELIVERY_SCRATCH_CAP);
        }
        cap_vec(&mut self.pending_bursts, MAX_PENDING_BURST_SCRATCH_CAP);
    }
}

thread_local! {
    static PARTICLE_RUNTIME_SCRATCH: std::cell::RefCell<ParticleRuntimeScratch> =
        std::cell::RefCell::new(ParticleRuntimeScratch::default());
}

fn with_particle_scratch<R>(f: impl FnOnce(&mut ParticleRuntimeScratch) -> R) -> R {
    let mut scratch = PARTICLE_RUNTIME_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut slot| std::mem::take(&mut *slot))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = f(&mut scratch);
    scratch.reset_and_cap();
    let _ = PARTICLE_RUNTIME_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ParticleScratchCaps {
    emitter_handles_cap: usize,
    deliveries_cap: usize,
    work_cap: usize,
    chunk_outputs_cap: usize,
    pending_bursts_cap: usize,
    max_work_deliveries_cap: usize,
    max_chunk_deliveries_cap: usize,
}

#[cfg(test)]
fn particle_runtime_scratch_caps() -> ParticleScratchCaps {
    PARTICLE_RUNTIME_SCRATCH.with(|cell| {
        let scratch = cell.borrow();
        ParticleScratchCaps {
            emitter_handles_cap: scratch.emitter_handles.capacity(),
            deliveries_cap: scratch.deliveries.capacity(),
            work_cap: scratch.work.capacity(),
            chunk_outputs_cap: scratch.chunk_outputs.capacity(),
            pending_bursts_cap: scratch.pending_bursts.capacity(),
            max_work_deliveries_cap: scratch
                .work
                .iter()
                .map(|w| w.deliveries.capacity())
                .max()
                .unwrap_or(0),
            max_chunk_deliveries_cap: scratch
                .chunk_outputs
                .iter()
                .map(|c| c.deliveries.capacity())
                .max()
                .unwrap_or(0),
        }
    })
}

fn advance_particles_chunk(
    id: &str,
    source: &ParticleEmitter,
    local_frame: Option<Mat4>,
    particles: &mut [Particle],
    has_death_sub: bool,
    deliveries: &mut Vec<SubDelivery>,
) -> Result<bool, String> {
    let mut any_expired = false;
    if !has_death_sub {
        for particle in particles {
            particle.age_ticks += 1;
            if particle.age_ticks >= particle.lifetime_ticks {
                any_expired = true;
            }
        }
        return Ok(any_expired);
    }
    let mut cached_frame: Option<(&[[f32; 4]; 4], Mat4)> = None;
    for particle in particles {
        particle.age_ticks += 1;
        if particle.age_ticks >= particle.lifetime_ticks {
            any_expired = true;
            let birth_mat = match cached_frame {
                Some((prev, mat)) if prev == &particle.birth_frame => mat,
                _ => {
                    let mat = Mat4::from_cols_array_2d(&particle.birth_frame);
                    cached_frame = Some((&particle.birth_frame, mat));
                    mat
                }
            };
            let (pos, _) = presentation::particle_kinematics_with_frame(
                source,
                particle,
                birth_mat,
                local_frame,
                false,
            )?;
            let position = pos.to_array();
            for child in &source.sub_emitters {
                if child.trigger == ParticleTrigger::Death {
                    deliveries.push((id.to_owned(), child.clone(), position));
                }
            }
        }
    }
    Ok(any_expired)
}

fn advance_non_colliding_particles(
    id: &str,
    source: &ParticleEmitter,
    local_frame: Option<Mat4>,
    particles: &mut [Particle],
    allow_parallel: bool,
    deliveries: &mut Vec<SubDelivery>,
    chunk_outputs: Option<&mut Vec<ParticleChunkOutput>>,
) -> Result<bool, String> {
    let has_death_sub = source
        .sub_emitters
        .iter()
        .any(|child| child.trigger == ParticleTrigger::Death);
    if !allow_parallel
        || particles.len() < PARALLEL_PARTICLE_THRESHOLD
        || crate::parallel::worker_count() <= 1
    {
        return advance_particles_chunk(
            id,
            source,
            local_frame,
            particles,
            has_death_sub,
            deliveries,
        );
    }
    if !has_death_sub {
        let expired = std::sync::atomic::AtomicBool::new(false);
        crate::parallel::for_each_chunk_mut(particles, 256, |_, chunk| {
            let mut local_expired = false;
            for particle in chunk {
                particle.age_ticks += 1;
                if particle.age_ticks >= particle.lifetime_ticks {
                    local_expired = true;
                }
            }
            if local_expired {
                expired.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        });
        return Ok(expired.into_inner());
    }
    // Split into bounded deterministic chunks so death sub-emitter deliveries
    // and errors preserve exact ascending particle order with zero per-tick
    // Vec allocations for chunk slices or pairings.
    let target_chunks = crate::parallel::worker_count().clamp(1, MAX_PARTICLE_CHUNKS);
    let chunk_size = particles
        .len()
        .div_ceil(target_chunks)
        .max(256)
        .max(particles.len().div_ceil(MAX_PARTICLE_CHUNKS));
    let num_chunks = particles.len().div_ceil(chunk_size);
    let mut local_outputs = Vec::new();
    let outputs = match chunk_outputs {
        Some(pooled) => pooled,
        None => &mut local_outputs,
    };
    if outputs.len() < num_chunks {
        outputs.resize_with(num_chunks, || ParticleChunkOutput {
            any_expired: false,
            deliveries: Vec::new(),
        });
    }
    let mut paired: [Option<(&mut [Particle], &mut ParticleChunkOutput)>; MAX_PARTICLE_CHUNKS] =
        std::array::from_fn(|_| None);
    let mut chunk_count = 0usize;
    for (slice, out) in particles
        .chunks_mut(chunk_size)
        .zip(outputs[..num_chunks].iter_mut())
    {
        out.any_expired = false;
        out.deliveries.clear();
        paired[chunk_count] = Some((slice, out));
        chunk_count += 1;
    }
    crate::parallel::try_for_each_chunk_mut(&mut paired[..chunk_count], 1, |_, batch| {
        for slot in batch.iter_mut() {
            let (slice, out) = slot.as_mut().expect("active particle chunk");
            out.any_expired =
                advance_particles_chunk(id, source, local_frame, slice, true, &mut out.deliveries)?;
        }
        Ok::<(), String>(())
    })?;
    let mut any_expired = false;
    for out in &mut outputs[..chunk_count] {
        any_expired |= out.any_expired;
        deliveries.append(&mut out.deliveries);
    }
    Ok(any_expired)
}

fn step_non_colliding_emitter_body(
    id: &str,
    source: &ParticleEmitter,
    local_frame: Option<Mat4>,
    state: &mut ParticleState,
    allow_particle_parallel: bool,
    deliveries: &mut Vec<SubDelivery>,
    chunk_outputs: Option<&mut Vec<ParticleChunkOutput>>,
) -> Result<(), String> {
    state.elapsed_ticks = state
        .elapsed_ticks
        .checked_add(1)
        .filter(|n| *n <= engine_core::MAX_TICK)
        .ok_or("Particle clock exhausted")?;
    attached_trails::expire(source, state);
    let any_expired = advance_non_colliding_particles(
        id,
        source,
        local_frame,
        &mut state.particles,
        allow_particle_parallel,
        deliveries,
        chunk_outputs,
    )?;
    attached_trails::sample_existing(source, state)?;
    if any_expired {
        let before = state.particles.len();
        state.particles.retain(|p| p.age_ticks < p.lifetime_ticks);
        state.expired += (before - state.particles.len()) as u64;
    }
    Ok(())
}

pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<ParticleEmitter>() {
        return Ok(());
    }
    // Capacity is reserved by the complete authored population. An emitter cannot
    // steal another emitter's reservation; despawning it releases the reservation.
    validation::validate_population(world)?;
    with_particle_scratch(|scratch| {
        scratch.emitter_handles.clear();
        let mut missing_state = false;
        let mut active_non_colliding = 0usize;
        let mut any_colliding_active = false;
        for (view, source) in world.iter_views_with::<ParticleEmitter>() {
            scratch.emitter_handles.push(view.handle());
            if let Some(state) = view.get::<ParticleState>() {
                if !missing_state {
                    if !validation::particle_source_hash_matches(source, &state.source_hash)? {
                        return Err("Particle source changed without restart_particles".into());
                    }
                    if state.playing && view.is_active() {
                        if source.collision.is_some() {
                            any_colliding_active = true;
                        } else {
                            active_non_colliding += 1;
                        }
                    }
                }
            } else {
                missing_state = true;
            }
        }
        if scratch.emitter_handles.is_empty() {
            return Ok(());
        }
        if missing_state {
            active_non_colliding = 0;
            any_colliding_active = false;
            for &handle in &scratch.emitter_handles {
                let id = world.entity_id(handle).unwrap().to_owned();
                ensure_state(world, &id)?;
                let view = world.entity_view_by_handle(handle).unwrap();
                let source = view.get::<ParticleEmitter>().unwrap();
                let state = view.get::<ParticleState>().unwrap();
                if !validation::particle_source_hash_matches(source, &state.source_hash)? {
                    return Err("Particle source changed without restart_particles".into());
                }
                if state.playing && view.is_active() {
                    if source.collision.is_some() {
                        any_colliding_active = true;
                    } else {
                        active_non_colliding += 1;
                    }
                }
            }
        }
        if active_non_colliding == 0 && !any_colliding_active {
            return Ok(());
        }

        // Fast multi-emitter parallel path when >= 4 active playing non-colliding
        // emitters exist: integrate particle lifetimes/trails across disjoint emitter
        // states in parallel, then run strictly sequential RNG spawns and sub-emitter
        // deliveries in deterministic UUID order.
        if !any_colliding_active && active_non_colliding >= PARALLEL_EMITTER_THRESHOLD {
            let mut work_len = 0usize;
            for &handle in &scratch.emitter_handles {
                let (active_playing, local_space) = {
                    let view = world.entity_view_by_handle(handle).unwrap();
                    let source = view.get::<ParticleEmitter>().unwrap();
                    let state = view.get::<ParticleState>().unwrap();
                    (
                        state.playing && view.is_active(),
                        source.space == ParticleSpace::Local,
                    )
                };
                if !active_playing {
                    continue;
                }
                let local_frame = if local_space {
                    let id = world.entity_id(handle).unwrap();
                    Some(world.world_matrix(id)?)
                } else {
                    None
                };
                let id_str = world.entity_id(handle).unwrap();
                if work_len < scratch.work.len() {
                    let slot = &mut scratch.work[work_len];
                    slot.handle = handle;
                    slot.id.clear();
                    slot.id.push_str(id_str);
                    slot.local_frame = local_frame;
                    slot.deliveries.clear();
                } else {
                    scratch.work.push(EmitterWork {
                        handle,
                        id: id_str.to_owned(),
                        local_frame,
                        state: empty_particle_state(),
                        deliveries: Vec::new(),
                    });
                }
                let state = std::mem::replace(
                    world.get_mut_by_handle::<ParticleState>(handle).unwrap(),
                    empty_particle_state(),
                );
                scratch.work[work_len].state = state;
                work_len += 1;
            }
            let world_ref: &EngineWorld = &*world;
            let parallel_result = crate::parallel::try_for_each_chunk_mut(
                &mut scratch.work[..work_len],
                1,
                |_, chunk| {
                    for item in chunk.iter_mut() {
                        let source = world_ref
                            .get_by_handle::<ParticleEmitter>(item.handle)
                            .unwrap();
                        step_non_colliding_emitter_body(
                            &item.id,
                            source,
                            item.local_frame,
                            &mut item.state,
                            false,
                            &mut item.deliveries,
                            None,
                        )?;
                    }
                    Ok::<(), String>(())
                },
            );
            if let Err(err) = parallel_result {
                for item in &mut scratch.work[..work_len] {
                    *world
                        .get_mut_by_handle::<ParticleState>(item.handle)
                        .unwrap() = std::mem::replace(&mut item.state, empty_particle_state());
                }
                return Err(err);
            }
            for item in &mut scratch.work[..work_len] {
                scratch.deliveries.append(&mut item.deliveries);
                let result = finish_emitter_spawn_and_validate(
                    world,
                    item.handle,
                    &item.id,
                    &mut item.state,
                    context,
                    &mut scratch.pending_bursts,
                );
                *world
                    .get_mut_by_handle::<ParticleState>(item.handle)
                    .unwrap() = std::mem::replace(&mut item.state, empty_particle_state());
                result?;
            }
            return apply_deliveries(world, &mut scratch.deliveries);
        }

        for &handle in &scratch.emitter_handles {
            {
                let view = world.entity_view_by_handle(handle).unwrap();
                let state = view.get::<ParticleState>().unwrap();
                if !state.playing || !view.is_active() {
                    continue;
                }
            }
            let mut state = std::mem::replace(
                world.get_mut_by_handle::<ParticleState>(handle).unwrap(),
                empty_particle_state(),
            );
            let result = (|| -> Result<(), String> {
                let id = world.entity_id(handle).unwrap();
                let source = world.get_by_handle::<ParticleEmitter>(handle).unwrap();
                let local_frame = if source.space == ParticleSpace::Local {
                    Some(world.world_matrix(id)?)
                } else {
                    None
                };
                if source.collision.is_none() {
                    step_non_colliding_emitter_body(
                        id,
                        source,
                        local_frame,
                        &mut state,
                        true,
                        &mut scratch.deliveries,
                        Some(&mut scratch.chunk_outputs),
                    )?;
                } else {
                    state.elapsed_ticks = state
                        .elapsed_ticks
                        .checked_add(1)
                        .filter(|n| *n <= engine_core::MAX_TICK)
                        .ok_or("Particle clock exhausted")?;
                    attached_trails::expire(source, &mut state);
                    let has_sub_emitters = !source.sub_emitters.is_empty();
                    let mut any_expired = false;
                    let mut cached_frame: Option<(&[[f32; 4]; 4], Mat4)> = None;
                    for particle in &mut state.particles {
                        particle.age_ticks += 1;
                        let collision = dynamics::advance(world, id, source, particle)?;
                        let dead = particle.age_ticks >= particle.lifetime_ticks;
                        if dead {
                            any_expired = true;
                        }
                        if has_sub_emitters && (collision || dead) {
                            let birth_mat = match cached_frame {
                                Some((prev, mat)) if prev == &particle.birth_frame => mat,
                                _ => {
                                    let mat = Mat4::from_cols_array_2d(&particle.birth_frame);
                                    cached_frame = Some((&particle.birth_frame, mat));
                                    mat
                                }
                            };
                            let (pos, _) = presentation::particle_kinematics_with_frame(
                                source,
                                particle,
                                birth_mat,
                                local_frame,
                                false,
                            )?;
                            let position = pos.to_array();
                            for child in &source.sub_emitters {
                                if (child.trigger == ParticleTrigger::Collision && collision)
                                    || (child.trigger == ParticleTrigger::Death && dead)
                                {
                                    scratch.deliveries.push((
                                        id.to_owned(),
                                        child.clone(),
                                        position,
                                    ));
                                }
                            }
                        }
                    }
                    attached_trails::sample_existing(source, &mut state)?;
                    if any_expired {
                        let before = state.particles.len();
                        state.particles.retain(|p| p.age_ticks < p.lifetime_ticks);
                        state.expired += (before - state.particles.len()) as u64;
                    }
                }
                finish_emitter_spawn_and_validate(
                    world,
                    handle,
                    id,
                    &mut state,
                    context,
                    &mut scratch.pending_bursts,
                )
            })();
            *world.get_mut_by_handle::<ParticleState>(handle).unwrap() = state;
            result?;
        }
        apply_deliveries(world, &mut scratch.deliveries)
    })
}

fn finish_emitter_spawn_and_validate(
    world: &EngineWorld,
    handle: EntityHandle,
    id: &str,
    state: &mut ParticleState,
    context: &TickContext,
    pending_bursts: &mut Vec<ParticleBurst>,
) -> Result<(), String> {
    let source = world.get_by_handle::<ParticleEmitter>(handle).unwrap();
    if !state.pending.is_empty() {
        pending_bursts.clear();
        pending_bursts.append(&mut state.pending);
        for burst in pending_bursts.drain(..) {
            spawn(source, state, burst, context.tick + 1)?;
        }
    }
    if state.emitting {
        // Explicit commands retain their captured frames and admit first.
        // Authored timeline births capture the frame on their scheduled tick,
        // followed by continuous emission. Dropped births consume serials too.
        let schedule_tick = source
            .burst_period_ticks
            .map_or(state.emission_ticks, |period| {
                state.emission_ticks % u64::from(period)
            });
        let mut cached_birth_frame: Option<[[f32; 4]; 4]> = None;
        if !source.timed_bursts.is_empty()
            && let Ok(index) = source
                .timed_bursts
                .binary_search_by_key(&schedule_tick, |burst| u64::from(burst.tick))
        {
            let burst = &source.timed_bursts[index];
            let frame = birth_frame(world, id, source, None)?;
            cached_birth_frame = Some(frame);
            spawn(
                source,
                state,
                ParticleBurst {
                    count: burst.count,
                    birth_frame: frame,
                },
                context.tick + 1,
            )?;
        }
        state.emission_ticks = state
            .emission_ticks
            .checked_add(1)
            .filter(|tick| *tick <= engine_core::MAX_TICK)
            .ok_or("Particle emission clock exhausted")?;
        state.rate_remainder += source.rate_per_second;
        let count = state.rate_remainder / 60;
        state.rate_remainder %= 60;
        if count > 0 {
            let frame = match cached_birth_frame {
                Some(frame) => frame,
                None => birth_frame(world, id, source, None)?,
            };
            spawn(
                source,
                state,
                ParticleBurst {
                    count,
                    birth_frame: frame,
                },
                context.tick + 1,
            )?;
        }
    }
    // State is already typed. Preserve its full component validator without
    // encoding and decoding every pooled birth merely to replace a value.
    // Engine tick-end validation still checks the complete wire scene and
    // cross-component restoration invariants before publishing the tick.
    validate_particle_state(state)
}

fn apply_deliveries(
    world: &mut EngineWorld,
    deliveries: &mut Vec<SubDelivery>,
) -> Result<(), String> {
    // Delivery after every emitter has updated makes the latency independent of UUID order.
    // Queue saturation is expected VFX loss, never a trusted-system failure.
    for (origin, child, position) in deliveries.drain(..) {
        ensure_state(world, &child.target)?;
        let target = world.get::<ParticleState>(&child.target).unwrap();
        let fits = target.pending.len() < MAX_PARTICLE_BURSTS
            && target.pending.iter().map(|b| b.count).sum::<u32>() + child.count
                <= MAX_WORLD_PARTICLES;
        if fits {
            emit_particles(world, &child.target, child.count, Some(position))?;
        }
        let state = world.get_mut::<ParticleState>(&origin).unwrap();
        let counter = if fits {
            &mut state.sub_emitted
        } else {
            &mut state.sub_dropped
        };
        *counter = counter
            .checked_add(u64::from(child.count))
            .filter(|v| *v <= engine_core::MAX_TICK)
            .ok_or("Particle sub-emission counter exhausted")?;
    }
    Ok(())
}
fn spawn(
    source: &ParticleEmitter,
    state: &mut ParticleState,
    burst: ParticleBurst,
    tick: u64,
) -> Result<(), String> {
    let next = state
        .next_serial
        .checked_add(burst.count)
        .ok_or("Particle serial exhausted; restart the emitter")?;
    let admitted = burst
        .count
        .min(source.capacity - state.particles.len() as u32);
    state.particles.reserve(admitted as usize);
    for serial in state.next_serial..state.next_serial + admitted {
        state.particles.push(Particle {
            serial,
            born_tick: tick,
            born_elapsed_ticks: state.elapsed_ticks,
            age_ticks: 0,
            lifetime_ticks: lifetime(source, serial),
            birth_frame: burst.birth_frame,
            motion: dynamics::birth_motion(source, serial, burst.birth_frame)?,
        });
    }
    attached_trails::admit(source, state, admitted as usize)?;
    state.next_serial = next;
    state.emitted += u64::from(admitted);
    state.dropped += u64::from(burst.count - admitted);
    Ok(())
}
/// Independent counter lanes make saturation and observation unable to disturb
/// any subsequent emission's random sequence or the engine's gameplay RNG.
pub(super) fn sample(seed: u32, serial: u32, lane: u32) -> u32 {
    let mut value = seed ^ serial.wrapping_mul(0x9e3779b9) ^ lane.wrapping_mul(0x85ebca6b);
    value = (value ^ (value >> 16)).wrapping_mul(0x7feb352d);
    value = (value ^ (value >> 15)).wrapping_mul(0x846ca68b);
    value ^ (value >> 16)
}
pub(super) fn lifetime(source: &ParticleEmitter, serial: u32) -> u32 {
    source.lifetime_ticks[0]
        + sample(source.seed, serial, 0) % (source.lifetime_ticks[1] - source.lifetime_ticks[0] + 1)
}
pub(super) fn sample_range(
    source: &ParticleEmitter,
    serial: u32,
    lane: u32,
    min: f32,
    max: f32,
) -> f32 {
    let fraction = (sample(source.seed, serial, lane) >> 8) as f32 / 16777216.;
    min + (max - min) * fraction
}

#[cfg(test)]
mod parallel_tests {
    use super::*;

    fn test_emitter(capacity: u32, with_death_sub: bool) -> ParticleEmitter {
        let mut emitter = ParticleEmitter {
            capacity,
            seed: 42,
            burst: capacity,
            rate_per_second: 0,
            lifetime_ticks: [1, 4],
            ..Default::default()
        };
        if with_death_sub {
            emitter.sub_emitters.push(ParticleSubEmitter {
                trigger: ParticleTrigger::Death,
                target: "00000000-0000-4000-8000-0000000000ff".into(),
                count: 1,
            });
        }
        emitter
    }

    #[test]
    fn parallel_particle_integration_matches_sequential_bit_exact() {
        for with_death_sub in [false, true] {
            let source = test_emitter(2_048, with_death_sub);
            let mut seq_state = initial_state(&source, 0).unwrap();
            let frame = Mat4::IDENTITY.to_cols_array_2d();
            spawn(
                &source,
                &mut seq_state,
                ParticleBurst {
                    count: 2_048,
                    birth_frame: frame,
                },
                1,
            )
            .unwrap();
            let mut par_state = seq_state.clone();
            let id = "00000000-0000-4000-8000-000000000001";
            let mut chunk_outputs = Vec::new();
            for _ in 0..4 {
                let mut seq_deliveries = Vec::new();
                let seq = advance_non_colliding_particles(
                    id,
                    &source,
                    None,
                    &mut seq_state.particles,
                    false,
                    &mut seq_deliveries,
                    None,
                )
                .unwrap();
                let mut par_deliveries = Vec::new();
                let par = advance_non_colliding_particles(
                    id,
                    &source,
                    None,
                    &mut par_state.particles,
                    true,
                    &mut par_deliveries,
                    Some(&mut chunk_outputs),
                )
                .unwrap();
                assert_eq!((par, par_deliveries), (seq, seq_deliveries));
                assert_eq!(par_state.particles, seq_state.particles);
            }
        }
    }

    #[test]
    fn wave45_multi_emitter_particle_scratch_parity_checkpoint_and_caps() {
        use engine_core::{EngineBuilder, InputState, Transform};
        use engine_model::{EntityDef, Scene, TRANSFORM};
        use serde_json::json;
        use std::collections::BTreeMap;

        const SCENE_ID: &str = "f4500000-0000-4000-8000-000000000000";
        const PARENT_IDS: [&str; 4] = [
            "f4500000-0000-4000-8000-000000000001",
            "f4500000-0000-4000-8000-000000000002",
            "f4500000-0000-4000-8000-000000000003",
            "f4500000-0000-4000-8000-000000000004",
        ];
        const CHILD_IDS: [&str; 2] = [
            "f4500000-0000-4000-8000-000000000005",
            "f4500000-0000-4000-8000-000000000006",
        ];

        let mut entities = BTreeMap::new();
        for (idx, &id) in PARENT_IDS.iter().enumerate() {
            let mut emitter = ParticleEmitter {
                space: if idx % 2 == 0 {
                    ParticleSpace::World
                } else {
                    ParticleSpace::Local
                },
                capacity: 64,
                seed: 100 + idx as u32,
                burst: 8,
                rate_per_second: 120,
                lifetime_ticks: [2, 5],
                autoplay: true,
                ..Default::default()
            };
            if idx < 2 {
                emitter.sub_emitters.push(ParticleSubEmitter {
                    trigger: ParticleTrigger::Death,
                    target: CHILD_IDS[idx].into(),
                    count: 1,
                });
            }
            entities.insert(
                id.into(),
                EntityDef {
                    label: format!("ParentEmitter{idx}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            TRANSFORM.into(),
                            json!(Transform {
                                translation: [idx as f32 * 2.0, 1.0, 0.0],
                                ..Transform::default()
                            }),
                        ),
                        (PARTICLE_EMITTER.into(), json!(emitter)),
                    ]),
                },
            );
        }
        for (idx, &id) in CHILD_IDS.iter().enumerate() {
            let emitter = ParticleEmitter {
                capacity: 128,
                seed: 200 + idx as u32,
                burst: 0,
                rate_per_second: 0,
                lifetime_ticks: [3, 6],
                autoplay: false,
                ..Default::default()
            };
            entities.insert(
                id.into(),
                EntityDef {
                    label: format!("ChildEmitter{idx}"),
                    parent: None,
                    components: BTreeMap::from([
                        (TRANSFORM.into(), json!(Transform::default())),
                        (PARTICLE_EMITTER.into(), json!(emitter)),
                    ]),
                },
            );
        }

        let scene = Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Wave 45 Multi-Emitter Particles".into(),
            entities,
        };

        let build = || {
            let mut builder = EngineBuilder::new();
            builder.add_plugin(crate::ParticlesPlugin).unwrap();
            builder.build(scene.clone(), 45).unwrap()
        };

        let mut run_a = build();
        let mut run_b = build();
        let mut mid_cp = None;
        let mut steady_caps = None;

        for tick in 0..24 {
            run_a.step(InputState::default()).unwrap();
            run_b.step(InputState::default()).unwrap();
            assert_eq!(
                run_a.state_hash().unwrap(),
                run_b.state_hash().unwrap(),
                "multi-emitter determinism mismatch at tick {tick}"
            );
            if tick == 8 {
                steady_caps = Some(particle_runtime_scratch_caps());
            }
            if tick == 11 {
                mid_cp = Some(run_a.checkpoint().unwrap());
            }
        }

        // Death sub-emitters fired and delivered deterministically into child emitters.
        for idx in 0..2 {
            let parent_state = run_a.world().get::<ParticleState>(PARENT_IDS[idx]).unwrap();
            let child_state = run_a.world().get::<ParticleState>(CHILD_IDS[idx]).unwrap();
            assert!(parent_state.sub_emitted > 0, "parent {idx} should sub-emit");
            assert!(child_state.emitted > 0, "child {idx} should receive bursts");
        }

        // Mid-run checkpoint save/restore parity across remaining 12 ticks.
        let mut restored = build();
        restored.restore(mid_cp.unwrap()).unwrap();
        for _ in 12..24 {
            restored.step(InputState::default()).unwrap();
        }
        assert_eq!(restored.state_hash().unwrap(), run_a.state_hash().unwrap());
        assert_eq!(restored.checkpoint().unwrap(), run_a.checkpoint().unwrap());

        // Scratch capacities remain warm, bounded, and stable in steady state.
        let early = steady_caps.unwrap();
        let late = particle_runtime_scratch_caps();
        assert!(early.emitter_handles_cap >= 6);
        assert!(early.work_cap >= 4);
        assert!(early.deliveries_cap > 0);
        assert!(late.emitter_handles_cap <= MAX_EMITTER_SCRATCH_CAP);
        assert!(late.work_cap <= MAX_EMITTER_SCRATCH_CAP);
        assert!(late.deliveries_cap <= MAX_DELIVERY_SCRATCH_CAP);
        assert!(late.chunk_outputs_cap <= MAX_PARTICLE_CHUNKS);
        assert!(late.pending_bursts_cap <= MAX_PENDING_BURST_SCRATCH_CAP);
        assert_eq!(early.emitter_handles_cap, late.emitter_handles_cap);
        assert_eq!(early.work_cap, late.work_cap);

        // Oversized transient spikes are strictly capped on reset_and_cap().
        let dummy_handle = run_a.world().handles()[0];
        let mut spike = ParticleRuntimeScratch::default();
        spike
            .emitter_handles
            .resize(MAX_EMITTER_SCRATCH_CAP + 64, dummy_handle);
        spike.deliveries.reserve(MAX_DELIVERY_SCRATCH_CAP + 64);
        for _ in 0..(MAX_EMITTER_SCRATCH_CAP + 32) {
            spike.work.push(EmitterWork {
                handle: dummy_handle,
                id: "y".repeat(128),
                local_frame: None,
                state: empty_particle_state(),
                deliveries: Vec::with_capacity(MAX_CHUNK_DELIVERY_SCRATCH_CAP + 32),
            });
        }
        for _ in 0..(MAX_PARTICLE_CHUNKS + 16) {
            spike.chunk_outputs.push(ParticleChunkOutput {
                any_expired: true,
                deliveries: Vec::with_capacity(MAX_CHUNK_DELIVERY_SCRATCH_CAP + 32),
            });
        }
        spike
            .pending_bursts
            .reserve(MAX_PENDING_BURST_SCRATCH_CAP + 32);

        spike.reset_and_cap();
        assert!(spike.emitter_handles.capacity() <= MAX_EMITTER_SCRATCH_CAP);
        assert!(spike.emitter_handles.is_empty());
        assert!(spike.deliveries.capacity() <= MAX_DELIVERY_SCRATCH_CAP);
        assert!(spike.work.capacity() <= MAX_EMITTER_SCRATCH_CAP);
        assert!(spike.work.iter().all(|w| {
            w.id.is_empty()
                && w.id.capacity() <= 64
                && w.deliveries.capacity() <= MAX_CHUNK_DELIVERY_SCRATCH_CAP
        }));
        assert!(spike.chunk_outputs.capacity() <= MAX_PARTICLE_CHUNKS);
        assert!(
            spike.chunk_outputs.iter().all(
                |c| !c.any_expired && c.deliveries.capacity() <= MAX_CHUNK_DELIVERY_SCRATCH_CAP
            )
        );
        assert!(spike.pending_bursts.capacity() <= MAX_PENDING_BURST_SCRATCH_CAP);
    }

    #[test]
    fn wave45_single_large_emitter_chunk_scratch_parity_and_reuse() {
        use engine_core::{EngineBuilder, InputState, Transform};
        use engine_model::{EntityDef, Scene, TRANSFORM};
        use serde_json::json;
        use std::collections::BTreeMap;

        const SCENE_ID: &str = "f4510000-0000-4000-8000-000000000000";
        const BIG_ID: &str = "f4510000-0000-4000-8000-000000000001";
        const SUB_ID: &str = "f4510000-0000-4000-8000-000000000002";

        let mut big = ParticleEmitter {
            capacity: 1_536,
            seed: 77,
            burst: 1_536,
            rate_per_second: 0,
            lifetime_ticks: [2, 6],
            autoplay: true,
            ..Default::default()
        };
        big.sub_emitters.push(ParticleSubEmitter {
            trigger: ParticleTrigger::Death,
            target: SUB_ID.into(),
            count: 1,
        });
        let sub = ParticleEmitter {
            capacity: 2_048,
            seed: 88,
            burst: 0,
            rate_per_second: 0,
            lifetime_ticks: [3, 5],
            autoplay: false,
            ..Default::default()
        };
        let scene = Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Wave 45 Single Large Emitter".into(),
            entities: BTreeMap::from([
                (
                    BIG_ID.into(),
                    EntityDef {
                        label: "BigEmitter".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (TRANSFORM.into(), json!(Transform::default())),
                            (PARTICLE_EMITTER.into(), json!(big)),
                        ]),
                    },
                ),
                (
                    SUB_ID.into(),
                    EntityDef {
                        label: "SubReceiver".into(),
                        parent: None,
                        components: BTreeMap::from([
                            (TRANSFORM.into(), json!(Transform::default())),
                            (PARTICLE_EMITTER.into(), json!(sub)),
                        ]),
                    },
                ),
            ]),
        };

        let build = || {
            let mut builder = EngineBuilder::new();
            builder.add_plugin(crate::ParticlesPlugin).unwrap();
            builder.build(scene.clone(), 91).unwrap()
        };

        let mut run_a = build();
        let mut run_b = build();
        for tick in 0..10 {
            run_a.step(InputState::default()).unwrap();
            run_b.step(InputState::default()).unwrap();
            assert_eq!(
                run_a.state_hash().unwrap(),
                run_b.state_hash().unwrap(),
                "single large emitter mismatch at tick {tick}"
            );
        }
        let big_state = run_a.world().get::<ParticleState>(BIG_ID).unwrap();
        let sub_state = run_a.world().get::<ParticleState>(SUB_ID).unwrap();
        assert_eq!(big_state.expired, 1_536);
        assert!(big_state.sub_emitted + big_state.sub_dropped == 1_536);
        assert!(sub_state.emitted > 0);
        let caps = particle_runtime_scratch_caps();
        assert!(caps.chunk_outputs_cap <= MAX_PARTICLE_CHUNKS);
        assert!(caps.max_chunk_deliveries_cap <= MAX_CHUNK_DELIVERY_SCRATCH_CAP);
    }
}
