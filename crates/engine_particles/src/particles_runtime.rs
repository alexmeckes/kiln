use super::*;
use engine_core::system_access::ENTITIES;
use engine_core::{
    EngineWorld, EntityHandle, HelperWorldMut, ParallelWriteBuffer, ReadWorld, TickContext,
};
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
        particles: ParticlePool::new(),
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
    birth_frame_from_matrix(matrix, source, position)
}
pub(super) fn birth_frame_read(
    world: &ReadWorld<'_>,
    id: &str,
    source: &ParticleEmitter,
    position: Option<[f32; 3]>,
) -> Result<[[f32; 4]; 4], String> {
    let matrix = world.world_matrix(id)?;
    birth_frame_from_matrix(matrix, source, position)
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
///
/// A checked system declares reads of `engine.particle_emitter@1`,
/// `engine.transform3d@1` and `$entities`, and a write of `engine.particle_state@1`.
pub fn emit_particles(
    world: &mut impl HelperWorldMut,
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
/// burst consumes neither sampler serials nor simulation clocks. Checked systems
/// make the same declarations as for [`emit_particles`].
pub fn try_emit_particles(
    world: &mut impl HelperWorldMut,
    id: &str,
    count: u32,
    world_position: Option<[f32; 3]>,
) -> Result<bool, String> {
    world.helper_write(
        &[PARTICLE_EMITTER, engine_model::TRANSFORM, ENTITIES],
        &[PARTICLE_STATE],
        |world| queue_burst(world, id, count, world_position),
    )
}

fn queue_burst(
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
        particles: ParticlePool::new(),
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

#[allow(clippy::too_many_arguments)]
fn advance_particles_chunk(
    id: &str,
    source: &ParticleEmitter,
    local_frame: Option<Mat4>,
    age_ticks: &mut [u32],
    lifetime_ticks: &[u32],
    serials: &[u32],
    cohort_indices: &[u32],
    cohorts: &[pool::ParticleCohort],
    has_death_sub: bool,
    deliveries: &mut Vec<SubDelivery>,
) -> Result<bool, String> {
    let mut any_expired = false;
    if !has_death_sub {
        for (age, &life) in age_ticks.iter_mut().zip(lifetime_ticks.iter()) {
            *age += 1;
            if *age >= life {
                any_expired = true;
            }
        }
        return Ok(any_expired);
    }
    let mut cached_cohort: Option<(u32, Mat4)> = None;
    for i in 0..age_ticks.len() {
        let age = age_ticks[i] + 1;
        age_ticks[i] = age;
        if age >= lifetime_ticks[i] {
            any_expired = true;
            let c_idx = cohort_indices[i];
            let birth_mat = match cached_cohort {
                Some((prev, mat)) if prev == c_idx => mat,
                _ => {
                    let mat = Mat4::from_cols_array_2d(&cohorts[c_idx as usize].birth_frame);
                    cached_cohort = Some((c_idx, mat));
                    mat
                }
            };
            let (pos, _) = presentation::particle_kinematics_with_frame(
                source,
                serials[i],
                age,
                None,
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
    pool: &mut ParticlePool,
    allow_parallel: bool,
    deliveries: &mut Vec<SubDelivery>,
    chunk_outputs: Option<&mut Vec<ParticleChunkOutput>>,
) -> Result<bool, String> {
    let has_death_sub = source
        .sub_emitters
        .iter()
        .any(|child| child.trigger == ParticleTrigger::Death);
    let len = pool.len();
    if !allow_parallel || len < PARALLEL_PARTICLE_THRESHOLD || crate::parallel::worker_count() <= 1
    {
        return advance_particles_chunk(
            id,
            source,
            local_frame,
            &mut pool.age_ticks,
            &pool.lifetime_ticks,
            &pool.serial,
            &pool.cohort_idx,
            &pool.cohorts,
            has_death_sub,
            deliveries,
        );
    }
    if !has_death_sub {
        let expired = std::sync::atomic::AtomicBool::new(false);
        let lifetime_ticks = &pool.lifetime_ticks;
        crate::parallel::for_each_chunk_mut(&mut pool.age_ticks, 256, |base, age_chunk| {
            let life_chunk = &lifetime_ticks[base..base + age_chunk.len()];
            let mut local_expired = false;
            for (age, &life) in age_chunk.iter_mut().zip(life_chunk.iter()) {
                *age += 1;
                if *age >= life {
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
    let chunk_size = len
        .div_ceil(target_chunks)
        .max(256)
        .max(len.div_ceil(MAX_PARTICLE_CHUNKS));
    let num_chunks = len.div_ceil(chunk_size);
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
    let lifetime_ticks = &pool.lifetime_ticks;
    let serials = &pool.serial;
    let cohort_indices = &pool.cohort_idx;
    let cohorts = &pool.cohorts;
    let mut paired: [Option<(usize, &mut [u32], &mut ParticleChunkOutput)>; MAX_PARTICLE_CHUNKS] =
        std::array::from_fn(|_| None);
    let mut chunk_count = 0usize;
    let mut offset = 0usize;
    for (slice, out) in pool
        .age_ticks
        .chunks_mut(chunk_size)
        .zip(outputs[..num_chunks].iter_mut())
    {
        out.any_expired = false;
        out.deliveries.clear();
        let slice_len = slice.len();
        paired[chunk_count] = Some((offset, slice, out));
        offset += slice_len;
        chunk_count += 1;
    }
    crate::parallel::try_for_each_chunk_mut(&mut paired[..chunk_count], 1, |_, batch| {
        for slot in batch.iter_mut() {
            let (start, age_slice, out) = slot.as_mut().expect("active particle chunk");
            let end = *start + age_slice.len();
            out.any_expired = advance_particles_chunk(
                id,
                source,
                local_frame,
                age_slice,
                &lifetime_ticks[*start..end],
                &serials[*start..end],
                &cohort_indices[*start..end],
                cohorts,
                true,
                &mut out.deliveries,
            )?;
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
        state.expired += state.particles.retain_alive() as u64;
    }
    Ok(())
}

fn step_colliding_emitter_body(
    world: &EngineWorld,
    id: &str,
    source: &ParticleEmitter,
    local_frame: Option<Mat4>,
    state: &mut ParticleState,
    deliveries: &mut Vec<SubDelivery>,
) -> Result<(), String> {
    state.elapsed_ticks = state
        .elapsed_ticks
        .checked_add(1)
        .filter(|n| *n <= engine_core::MAX_TICK)
        .ok_or("Particle clock exhausted")?;
    attached_trails::expire(source, state);
    let has_sub_emitters = !source.sub_emitters.is_empty();
    let mut any_expired = false;
    let mut cached_cohort: Option<(u32, Mat4)> = None;
    let len = state.particles.len();
    for i in 0..len {
        state.particles.age_ticks[i] += 1;
        let lifetime_ticks = state.particles.lifetime_ticks[i];
        let collision = dynamics::advance(
            world,
            id,
            source,
            &mut state.particles.age_ticks[i],
            lifetime_ticks,
            state.particles.motions.get_mut(i),
        )?;
        let age_ticks = state.particles.age_ticks[i];
        let dead = age_ticks >= lifetime_ticks;
        if dead {
            any_expired = true;
        }
        if has_sub_emitters && (collision || dead) {
            let c_idx = state.particles.cohort_idx[i];
            let birth_mat = match cached_cohort {
                Some((prev, mat)) if prev == c_idx => mat,
                _ => {
                    let mat = Mat4::from_cols_array_2d(
                        &state.particles.cohorts[c_idx as usize].birth_frame,
                    );
                    cached_cohort = Some((c_idx, mat));
                    mat
                }
            };
            let (pos, _) = presentation::particle_kinematics_with_frame(
                source,
                state.particles.serial[i],
                age_ticks,
                state.particles.motion(i),
                birth_mat,
                local_frame,
                false,
            )?;
            let position = pos.to_array();
            for child in &source.sub_emitters {
                if (child.trigger == ParticleTrigger::Collision && collision)
                    || (child.trigger == ParticleTrigger::Death && dead)
                {
                    deliveries.push((id.to_owned(), child.clone(), position));
                }
            }
        }
    }
    attached_trails::sample_existing(source, state)?;
    if any_expired {
        state.expired += state.particles.retain_alive() as u64;
    }
    Ok(())
}

fn step_colliding_emitter_body_read(
    world: &ReadWorld<'_>,
    id: &str,
    source: &ParticleEmitter,
    local_frame: Option<Mat4>,
    state: &mut ParticleState,
    deliveries: &mut Vec<SubDelivery>,
) -> Result<(), String> {
    state.elapsed_ticks = state
        .elapsed_ticks
        .checked_add(1)
        .filter(|n| *n <= engine_core::MAX_TICK)
        .ok_or("Particle clock exhausted")?;
    attached_trails::expire(source, state);
    let has_sub_emitters = !source.sub_emitters.is_empty();
    let mut any_expired = false;
    let mut cached_cohort: Option<(u32, Mat4)> = None;
    let len = state.particles.len();
    for i in 0..len {
        state.particles.age_ticks[i] += 1;
        let lifetime_ticks = state.particles.lifetime_ticks[i];
        let collision = dynamics::advance_read(
            world,
            id,
            source,
            &mut state.particles.age_ticks[i],
            lifetime_ticks,
            state.particles.motions.get_mut(i),
        )?;
        let age_ticks = state.particles.age_ticks[i];
        let dead = age_ticks >= lifetime_ticks;
        if dead {
            any_expired = true;
        }
        if has_sub_emitters && (collision || dead) {
            let c_idx = state.particles.cohort_idx[i];
            let birth_mat = match cached_cohort {
                Some((prev, mat)) if prev == c_idx => mat,
                _ => {
                    let mat = Mat4::from_cols_array_2d(
                        &state.particles.cohorts[c_idx as usize].birth_frame,
                    );
                    cached_cohort = Some((c_idx, mat));
                    mat
                }
            };
            let (pos, _) = presentation::particle_kinematics_with_frame(
                source,
                state.particles.serial[i],
                age_ticks,
                state.particles.motion(i),
                birth_mat,
                local_frame,
                false,
            )?;
            let position = pos.to_array();
            for child in &source.sub_emitters {
                if (child.trigger == ParticleTrigger::Collision && collision)
                    || (child.trigger == ParticleTrigger::Death && dead)
                {
                    deliveries.push((id.to_owned(), child.clone(), position));
                }
            }
        }
    }
    attached_trails::sample_existing(source, state)?;
    if any_expired {
        state.expired += state.particles.retain_alive() as u64;
    }
    Ok(())
}

/// Fast-path dormancy predicate for `add_parallel_write_system_when`.
pub(crate) fn is_active(world: &EngineWorld, _: &TickContext) -> bool {
    world.has_component_type::<ParticleEmitter>()
}

/// Disjoint-write parallel-wave particle update matching `update` bit-for-bit.
pub(crate) fn update_parallel(
    world: &ReadWorld<'_>,
    context: &TickContext,
    out: &mut ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    if !world.has_component_type::<ParticleEmitter>() {
        return Ok(());
    }
    validation::validate_population_read(world)?;

    struct ParallelSlot<'w> {
        handle: EntityHandle,
        id: &'w str,
        source: &'w ParticleEmitter,
        state: Option<ParticleState>,
        dirty: bool,
        will_step: bool,
    }

    let mut slots: Vec<ParallelSlot<'_>> = Vec::new();
    let mut active_non_colliding = 0usize;
    let mut any_colliding_active = false;
    let mut any_dirty = false;

    for (handle, source) in world.iter_handles::<ParticleEmitter>()? {
        let id = world
            .entity_id(handle)?
            .ok_or("Particle emitter entity missing")?;
        let active = world.is_entity_active_by_handle(handle)?;
        let (owned_state, playing, dirty) = match world.get_by_handle::<ParticleState>(handle)? {
            Some(existing) => {
                if !validation::particle_source_hash_matches(source, &existing.source_hash)? {
                    return Err("Particle source changed without restart_particles".into());
                }
                let will_step = existing.playing && active;
                (will_step.then(|| existing.clone()), existing.playing, false)
            }
            None => {
                let mut init = initial_state(source, 0)?;
                if source.autoplay && source.burst > 0 {
                    init.pending.push(ParticleBurst {
                        count: source.burst,
                        birth_frame: birth_frame_read(world, id, source, None)?,
                    });
                }
                let playing = init.playing;
                any_dirty = true;
                (Some(init), playing, true)
            }
        };
        let will_step = playing && active;
        if will_step {
            if source.collision.is_some() {
                any_colliding_active = true;
            } else {
                active_non_colliding += 1;
            }
        }
        slots.push(ParallelSlot {
            handle,
            id,
            source,
            state: owned_state,
            dirty: dirty || will_step,
            will_step,
        });
    }

    if slots.is_empty() {
        return Ok(());
    }
    if active_non_colliding == 0 && !any_colliding_active {
        if any_dirty {
            let updates: Vec<(EntityHandle, ParticleState)> = slots
                .into_iter()
                .filter_map(|slot| slot.dirty.then(|| (slot.handle, slot.state.unwrap())))
                .collect();
            if !updates.is_empty() {
                out.set_components_by_handle(updates)?;
            }
        }
        return Ok(());
    }

    let mut deliveries: Vec<SubDelivery> = Vec::new();
    let mut pending_bursts: Vec<ParticleBurst> = Vec::new();

    if active_non_colliding >= PARALLEL_EMITTER_THRESHOLD && crate::parallel::worker_count() > 1 {
        struct ParallelBodyWork<'w> {
            slot_idx: usize,
            id: &'w str,
            source: &'w ParticleEmitter,
            local_frame: Option<Mat4>,
            state: ParticleState,
            deliveries: Vec<SubDelivery>,
        }
        let mut work: Vec<ParallelBodyWork<'_>> = Vec::with_capacity(active_non_colliding);
        for (slot_idx, slot) in slots.iter_mut().enumerate() {
            if !slot.will_step || slot.source.collision.is_some() {
                continue;
            }
            let local_frame = if slot.source.space == ParticleSpace::Local {
                Some(world.world_matrix(slot.id)?)
            } else {
                None
            };
            let state = slot.state.take().expect("stepped slot owns ParticleState");
            work.push(ParallelBodyWork {
                slot_idx,
                id: slot.id,
                source: slot.source,
                local_frame,
                state,
                deliveries: Vec::new(),
            });
        }
        crate::parallel::try_for_each_chunk_mut(&mut work, 1, |_, chunk| {
            for item in chunk.iter_mut() {
                step_non_colliding_emitter_body(
                    item.id,
                    item.source,
                    item.local_frame,
                    &mut item.state,
                    false,
                    &mut item.deliveries,
                    None,
                )?;
            }
            Ok::<(), String>(())
        })?;
        let mut work_iter = work.into_iter().peekable();
        for (slot_idx, slot) in slots.iter_mut().enumerate() {
            if let Some(next_item) = work_iter.peek()
                && next_item.slot_idx == slot_idx
            {
                let mut item = work_iter.next().unwrap();
                deliveries.append(&mut item.deliveries);
                finish_emitter_spawn_read(
                    world,
                    slot.id,
                    slot.source,
                    &mut item.state,
                    context,
                    &mut pending_bursts,
                )?;
                slot.state = Some(item.state);
                slot.dirty = true;
                continue;
            }
            if !slot.will_step || slot.source.collision.is_none() {
                continue;
            }
            let local_frame = if slot.source.space == ParticleSpace::Local {
                Some(world.world_matrix(slot.id)?)
            } else {
                None
            };
            let state = slot
                .state
                .as_mut()
                .expect("stepped slot owns ParticleState");
            step_colliding_emitter_body_read(
                world,
                slot.id,
                slot.source,
                local_frame,
                state,
                &mut deliveries,
            )?;
            finish_emitter_spawn_read(
                world,
                slot.id,
                slot.source,
                state,
                context,
                &mut pending_bursts,
            )?;
            slot.dirty = true;
        }
    } else {
        let mut chunk_outputs: Vec<ParticleChunkOutput> = Vec::new();
        for slot in &mut slots {
            if !slot.will_step {
                continue;
            }
            let local_frame = if slot.source.space == ParticleSpace::Local {
                Some(world.world_matrix(slot.id)?)
            } else {
                None
            };
            let state = slot
                .state
                .as_mut()
                .expect("stepped slot owns ParticleState");
            if slot.source.collision.is_none() {
                step_non_colliding_emitter_body(
                    slot.id,
                    slot.source,
                    local_frame,
                    state,
                    true,
                    &mut deliveries,
                    Some(&mut chunk_outputs),
                )?;
            } else {
                step_colliding_emitter_body_read(
                    world,
                    slot.id,
                    slot.source,
                    local_frame,
                    state,
                    &mut deliveries,
                )?;
            }
            finish_emitter_spawn_read(
                world,
                slot.id,
                slot.source,
                state,
                context,
                &mut pending_bursts,
            )?;
            slot.dirty = true;
        }
    }

    // Apply sub-emitter deliveries in deterministic ascending origin/particle order.
    for (origin, child, position) in deliveries.drain(..) {
        let target_idx = slots
            .binary_search_by_key(&child.target.as_str(), |slot| slot.id)
            .map_err(|_| "Sub-emitter target must be an emitter in the same world".to_owned())?;
        {
            let target_slot = &mut slots[target_idx];
            if target_slot.state.is_none() {
                let existing = world.get_by_handle::<ParticleState>(target_slot.handle)?;
                target_slot.state = Some(match existing {
                    Some(st) => st.clone(),
                    None => {
                        let mut init = initial_state(target_slot.source, 0)?;
                        if target_slot.source.autoplay && target_slot.source.burst > 0 {
                            init.pending.push(ParticleBurst {
                                count: target_slot.source.burst,
                                birth_frame: birth_frame_read(
                                    world,
                                    target_slot.id,
                                    target_slot.source,
                                    None,
                                )?,
                            });
                        }
                        target_slot.dirty = true;
                        init
                    }
                });
            }
            let target_state = target_slot.state.as_mut().unwrap();
            let fits = target_state.pending.len() < MAX_PARTICLE_BURSTS
                && target_state.pending.iter().map(|b| b.count).sum::<u32>() + child.count
                    <= MAX_WORLD_PARTICLES;
            if fits {
                if child.count == 0 || child.count > MAX_WORLD_PARTICLES {
                    return Err("Particle burst count must be 1..8192".into());
                }
                let frame =
                    birth_frame_read(world, target_slot.id, target_slot.source, Some(position))?;
                validation::validate_particle_state(target_state)?;
                target_state.playing = true;
                target_state.pending.push(ParticleBurst {
                    count: child.count,
                    birth_frame: frame,
                });
                target_slot.dirty = true;
            }
            let origin_idx = slots
                .binary_search_by_key(&origin.as_str(), |slot| slot.id)
                .map_err(|_| "Sub-emitter origin missing".to_owned())?;
            let origin_slot = &mut slots[origin_idx];
            let origin_state = origin_slot
                .state
                .as_mut()
                .expect("origin emitter state present");
            let counter = if fits {
                &mut origin_state.sub_emitted
            } else {
                &mut origin_state.sub_dropped
            };
            *counter = counter
                .checked_add(u64::from(child.count))
                .filter(|v| *v <= engine_core::MAX_TICK)
                .ok_or("Particle sub-emission counter exhausted")?;
            origin_slot.dirty = true;
        }
    }

    let updates: Vec<(EntityHandle, ParticleState)> = slots
        .into_iter()
        .filter_map(|slot| {
            slot.dirty
                .then(|| slot.state.map(|state| (slot.handle, state)))
                .flatten()
        })
        .collect();
    if !updates.is_empty() {
        out.set_components_by_handle(updates)?;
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

        // Partition colliding vs non-colliding emitters: whenever >= 4 active playing
        // non-colliding emitters exist, ALWAYS evaluate non-colliding emitters in parallel
        // even if colliding emitters are also active. Then walk all active emitters in
        // ascending UUID order to finish spawns, step colliding emitters, and append
        // sub-emitter deliveries in deterministic UUID order.
        if active_non_colliding >= PARALLEL_EMITTER_THRESHOLD {
            let mut work_len = 0usize;
            for &handle in &scratch.emitter_handles {
                let (is_parallel_non_colliding, local_space) = {
                    let view = world.entity_view_by_handle(handle).unwrap();
                    let source = view.get::<ParticleEmitter>().unwrap();
                    let state = view.get::<ParticleState>().unwrap();
                    (
                        state.playing && view.is_active() && source.collision.is_none(),
                        source.space == ParticleSpace::Local,
                    )
                };
                if !is_parallel_non_colliding {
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
            if !any_colliding_active {
                for item in &mut scratch.work[..work_len] {
                    scratch.deliveries.append(&mut item.deliveries);
                    let result = finish_emitter_spawn(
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
            // Mixed colliding + non-colliding: interleave results in exact ascending UUID order.
            let mut work_cursor = 0usize;
            for &handle in &scratch.emitter_handles {
                if work_cursor < work_len && scratch.work[work_cursor].handle == handle {
                    let item = &mut scratch.work[work_cursor];
                    scratch.deliveries.append(&mut item.deliveries);
                    let result = finish_emitter_spawn(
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
                    work_cursor += 1;
                    if let Err(err) = result {
                        for rem in &mut scratch.work[work_cursor..work_len] {
                            *world
                                .get_mut_by_handle::<ParticleState>(rem.handle)
                                .unwrap() =
                                std::mem::replace(&mut rem.state, empty_particle_state());
                        }
                        return Err(err);
                    }
                    continue;
                }
                let is_active_colliding = {
                    let view = world.entity_view_by_handle(handle).unwrap();
                    let source = view.get::<ParticleEmitter>().unwrap();
                    let state = view.get::<ParticleState>().unwrap();
                    state.playing && view.is_active() && source.collision.is_some()
                };
                if !is_active_colliding {
                    continue;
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
                    step_colliding_emitter_body(
                        world,
                        id,
                        source,
                        local_frame,
                        &mut state,
                        &mut scratch.deliveries,
                    )?;
                    finish_emitter_spawn(
                        world,
                        handle,
                        id,
                        &mut state,
                        context,
                        &mut scratch.pending_bursts,
                    )
                })();
                *world.get_mut_by_handle::<ParticleState>(handle).unwrap() = state;
                if let Err(err) = result {
                    for rem in &mut scratch.work[work_cursor..work_len] {
                        *world
                            .get_mut_by_handle::<ParticleState>(rem.handle)
                            .unwrap() = std::mem::replace(&mut rem.state, empty_particle_state());
                    }
                    return Err(err);
                }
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
                    step_colliding_emitter_body(
                        world,
                        id,
                        source,
                        local_frame,
                        &mut state,
                        &mut scratch.deliveries,
                    )?;
                }
                finish_emitter_spawn(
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

fn finish_emitter_spawn_read(
    world: &ReadWorld<'_>,
    id: &str,
    source: &ParticleEmitter,
    state: &mut ParticleState,
    context: &TickContext,
    pending_bursts: &mut Vec<ParticleBurst>,
) -> Result<(), String> {
    if !state.pending.is_empty() {
        pending_bursts.clear();
        pending_bursts.append(&mut state.pending);
        for burst in pending_bursts.drain(..) {
            spawn(source, state, burst, context.tick + 1)?;
        }
    }
    if state.emitting {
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
            let frame = birth_frame_read(world, id, source, None)?;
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
            .filter(|tick| *tick <= engine_core::MAX_TICK && *tick <= state.elapsed_ticks)
            .ok_or("Particle emission clock exhausted")?;
        state.rate_remainder += source.rate_per_second;
        let count = state.rate_remainder / 60;
        state.rate_remainder %= 60;
        if count > 0 {
            let frame = match cached_birth_frame {
                Some(frame) => frame,
                None => birth_frame_read(world, id, source, None)?,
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
    Ok(())
}

fn finish_emitter_spawn(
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
            .filter(|tick| *tick <= engine_core::MAX_TICK && *tick <= state.elapsed_ticks)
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
    // Trusted `particles::update` preserves all `ParticleState` invariants by
    // construction (clocks, serial ordering, lifetimes, cohort frames, motions,
    // counters, and trails), skipping redundant O(N) live-pool rescans here.
    // Full `validate_particle_state` / `validate_world` validation still runs on
    // restore, external commands, and tick-end runtime component validation.
    Ok(())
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
    if tick > engine_core::MAX_TICK {
        return Err("Particle clock exhausted".into());
    }
    let next = state
        .next_serial
        .checked_add(burst.count)
        .ok_or("Particle serial exhausted; restart the emitter")?;
    let admitted = burst
        .count
        .min(source.capacity - state.particles.len() as u32);
    if admitted > 0 {
        if source.collision.is_some() {
            state.particles.reserve_with_motion(admitted as usize);
        } else {
            state.particles.reserve(admitted as usize);
        }
        let cohort = state
            .particles
            .intern_cohort(tick, state.elapsed_ticks, burst.birth_frame);
        for serial in state.next_serial..state.next_serial + admitted {
            let motion = dynamics::birth_motion(source, serial, burst.birth_frame)?;
            state
                .particles
                .push_with_cohort(serial, 0, lifetime(source, serial), cohort, motion);
        }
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

    #[test]
    fn cohort_soa_wire_serde_roundtrip_and_gc_are_bit_exact() {
        let mut frame_a = Mat4::IDENTITY.to_cols_array_2d();
        frame_a[0][1] = -0.0;
        let frame_b = Mat4::from_translation(Vec3::new(3.5, -1.25, 2.0)).to_cols_array_2d();
        let raw_particles = vec![
            Particle {
                serial: 0,
                born_tick: 1,
                born_elapsed_ticks: 0,
                age_ticks: 2,
                lifetime_ticks: 5,
                motion: None,
                birth_frame: frame_a,
            },
            Particle {
                serial: 1,
                born_tick: 1,
                born_elapsed_ticks: 0,
                age_ticks: 2,
                lifetime_ticks: 10,
                motion: None,
                birth_frame: frame_a,
            },
            Particle {
                serial: 2,
                born_tick: 2,
                born_elapsed_ticks: 1,
                age_ticks: 1,
                lifetime_ticks: 10,
                motion: None,
                birth_frame: frame_b,
            },
        ];

        let pool = ParticlePool::from(raw_particles.clone());
        assert_eq!(pool.len(), 3);
        assert_eq!(pool.cohort_count(), 2);
        assert!(!pool.has_motion_storage());
        assert_eq!(pool, raw_particles);

        // Wire JSON must be 100% bit-identical to Vec<Particle>.
        let expected_json = serde_json::to_string(&raw_particles).unwrap();
        let actual_json = serde_json::to_string(&pool).unwrap();
        assert_eq!(actual_json, expected_json);

        let decoded: ParticlePool = serde_json::from_str(&actual_json).unwrap();
        assert_eq!(decoded.cohort_count(), 2);
        assert!(!decoded.has_motion_storage());
        assert_eq!(
            decoded.get(0).unwrap().birth_frame[0][1].to_bits(),
            (-0.0_f32).to_bits()
        );
        assert_eq!(serde_json::to_string(&decoded).unwrap(), expected_json);

        // Expire first cohort completely and verify cohort GC compacts it away.
        let mut gc_pool = decoded;
        gc_pool.age_ticks[0] = 5;
        gc_pool.age_ticks[1] = 10;
        let expired = gc_pool.retain_alive();
        assert_eq!(expired, 2);
        assert_eq!(gc_pool.len(), 1);
        assert_eq!(gc_pool.cohort_count(), 1);
        assert_eq!(gc_pool.get(0).unwrap(), raw_particles[2]);

        // Colliding pool uses dense motion storage and round-trips bit-exact.
        let colliding_raw = vec![
            Particle {
                serial: 0,
                born_tick: 1,
                born_elapsed_ticks: 0,
                age_ticks: 1,
                lifetime_ticks: 20,
                motion: Some(ParticleMotion {
                    position: [1.0, 2.0, 3.0],
                    velocity: [0.5, -1.0, 0.25],
                    hits: 1,
                }),
                birth_frame: frame_b,
            },
            Particle {
                serial: 1,
                born_tick: 1,
                born_elapsed_ticks: 0,
                age_ticks: 1,
                lifetime_ticks: 20,
                motion: Some(ParticleMotion {
                    position: [-1.0, 4.0, 0.0],
                    velocity: [0.0, -2.0, 0.0],
                    hits: 0,
                }),
                birth_frame: frame_b,
            },
        ];
        let colliding_pool = ParticlePool::from(colliding_raw.clone());
        assert!(colliding_pool.has_motion_storage());
        assert_eq!(colliding_pool.cohort_count(), 1);
        let colliding_json = serde_json::to_string(&colliding_pool).unwrap();
        assert_eq!(
            colliding_json,
            serde_json::to_string(&colliding_raw).unwrap()
        );
        let decoded_colliding: ParticlePool = serde_json::from_str(&colliding_json).unwrap();
        assert_eq!(decoded_colliding, colliding_raw);
    }

    #[test]
    fn partitioned_parallel_mixed_colliding_and_non_colliding_emitters_deterministic() {
        use engine_core::{EngineBuilder, InputState, Transform};
        use engine_model::{EntityDef, Scene, TRANSFORM};
        use serde_json::json;
        use std::collections::BTreeMap;

        const SCENE_ID: &str = "f4600000-0000-4000-8000-000000000000";
        const NON_COLLIDING_IDS: [&str; 5] = [
            "f4600000-0000-4000-8000-000000000001",
            "f4600000-0000-4000-8000-000000000002",
            "f4600000-0000-4000-8000-000000000004",
            "f4600000-0000-4000-8000-000000000005",
            "f4600000-0000-4000-8000-000000000006",
        ];
        // Intentionally placed in the middle of UUID order to exercise interleaved delivery ordering.
        const COLLIDING_ID: &str = "f4600000-0000-4000-8000-000000000003";
        const RECEIVER_ID: &str = "f4600000-0000-4000-8000-000000000009";

        let mut entities = BTreeMap::new();
        for (idx, &id) in NON_COLLIDING_IDS.iter().enumerate() {
            let mut emitter = ParticleEmitter {
                capacity: 64,
                seed: 300 + idx as u32,
                burst: 16,
                rate_per_second: 60,
                lifetime_ticks: [3, 6],
                autoplay: true,
                space: if idx % 2 == 0 {
                    ParticleSpace::World
                } else {
                    ParticleSpace::Local
                },
                ..Default::default()
            };
            emitter.sub_emitters.push(ParticleSubEmitter {
                trigger: ParticleTrigger::Death,
                target: RECEIVER_ID.into(),
                count: 1,
            });
            entities.insert(
                id.into(),
                EntityDef {
                    label: format!("NonColliding{idx}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            TRANSFORM.into(),
                            json!(Transform {
                                translation: [idx as f32, 0.0, 0.0],
                                ..Transform::default()
                            }),
                        ),
                        (PARTICLE_EMITTER.into(), json!(emitter)),
                    ]),
                },
            );
        }

        let mut colliding = ParticleEmitter {
            capacity: 32,
            seed: 400,
            burst: 8,
            rate_per_second: 0,
            lifetime_ticks: [10, 12],
            autoplay: true,
            space: ParticleSpace::World,
            velocity_min: [0.0, -3.0, 0.0],
            velocity_max: [0.0, -3.0, 0.0],
            acceleration: [0.0, -9.8, 0.0],
            collision: Some(ParticleCollision {
                dimension: crate::PerceptionDimension::Xyz,
                response: ParticleCollisionResponse::Bounce,
                restitution: 0.6,
                friction: 0.1,
                max_hits: 3,
                memberships: u32::MAX,
                filter: u32::MAX,
            }),
            ..Default::default()
        };
        colliding.sub_emitters.push(ParticleSubEmitter {
            trigger: ParticleTrigger::Collision,
            target: RECEIVER_ID.into(),
            count: 1,
        });
        entities.insert(
            COLLIDING_ID.into(),
            EntityDef {
                label: "CollidingMiddle".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        TRANSFORM.into(),
                        json!(Transform {
                            translation: [0.0, 0.2, 0.0],
                            ..Transform::default()
                        }),
                    ),
                    (PARTICLE_EMITTER.into(), json!(colliding)),
                ]),
            },
        );

        let receiver = ParticleEmitter {
            capacity: 256,
            seed: 500,
            burst: 0,
            rate_per_second: 0,
            lifetime_ticks: [4, 8],
            autoplay: false,
            ..Default::default()
        };
        entities.insert(
            RECEIVER_ID.into(),
            EntityDef {
                label: "SubReceiver".into(),
                parent: None,
                components: BTreeMap::from([
                    (TRANSFORM.into(), json!(Transform::default())),
                    (PARTICLE_EMITTER.into(), json!(receiver)),
                ]),
            },
        );

        let scene = Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Mixed Partitioned Emitters".into(),
            entities,
        };

        let build = || {
            let mut builder = EngineBuilder::new();
            builder.add_plugin(crate::ParticlesPlugin).unwrap();
            builder
                .register_extension(
                    "test.mixed_particle_query@1",
                    json!({}),
                    ParticleQuery3d {
                        cast: |_, query| {
                            if query.origin[1] > 0.0
                                && query.origin[1] + query.direction[1] * query.distance <= 0.0
                            {
                                let d = (-query.origin[1] / query.direction[1])
                                    .clamp(0.0, query.distance);
                                Ok(Some(ParticleCollisionHit {
                                    distance: d,
                                    normal: [0.0, 1.0, 0.0],
                                }))
                            } else {
                                Ok(None)
                            }
                        },
                    },
                )
                .unwrap();
            builder.build(scene.clone(), 123).unwrap()
        };

        let mut run_a = build();
        let mut run_b = build();
        let mut mid_cp = None;
        for tick in 0..16 {
            run_a.step(InputState::default()).unwrap();
            run_b.step(InputState::default()).unwrap();
            assert_eq!(
                run_a.state_hash().unwrap(),
                run_b.state_hash().unwrap(),
                "mixed partitioned determinism mismatch at tick {tick}"
            );
            assert_eq!(
                extract_particles(run_a.world()).unwrap(),
                extract_particles(run_b.world()).unwrap()
            );
            if tick == 7 {
                mid_cp = Some(run_a.checkpoint().unwrap());
            }
        }

        // Verify cohort deduplication and zero motion storage on non-colliding emitters,
        // and dense motion + collision sub-emission on the colliding emitter.
        for &id in &NON_COLLIDING_IDS {
            let st = run_a.world().get::<ParticleState>(id).unwrap();
            assert!(!st.particles.has_motion_storage());
            assert!(st.particles.cohort_count() <= st.particles.len());
            assert!(st.sub_emitted > 0);
        }
        let col_state = run_a.world().get::<ParticleState>(COLLIDING_ID).unwrap();
        assert!(col_state.particles.has_motion_storage());
        assert!(col_state.sub_emitted > 0);
        let recv_state = run_a.world().get::<ParticleState>(RECEIVER_ID).unwrap();
        assert!(recv_state.emitted > 0);

        // Checkpoint/restore parity across remaining ticks.
        let mut restored = build();
        restored.restore(mid_cp.unwrap()).unwrap();
        for _ in 8..16 {
            restored.step(InputState::default()).unwrap();
        }
        assert_eq!(restored.state_hash().unwrap(), run_a.state_hash().unwrap());
        assert_eq!(restored.checkpoint().unwrap(), run_a.checkpoint().unwrap());
    }

    #[test]
    fn particles_update_parallel_matches_particles_update_bit_exact() {
        use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
        use engine_model::{EntityDef, Scene, TRANSFORM};
        use serde_json::json;
        use std::collections::BTreeMap;

        const SCENE_ID: &str = "f5b00000-0000-4000-8000-000000000000";
        const NON_COLLIDING: [&str; 5] = [
            "f5b00000-0000-4000-8000-000000000001",
            "f5b00000-0000-4000-8000-000000000002",
            "f5b00000-0000-4000-8000-000000000003",
            "f5b00000-0000-4000-8000-000000000004",
            "f5b00000-0000-4000-8000-000000000005",
        ];
        const COLLIDING_ID: &str = "f5b00000-0000-4000-8000-000000000006";
        const RECEIVER_ID: &str = "f5b00000-0000-4000-8000-000000000007";
        const PAUSED_ID: &str = "f5b00000-0000-4000-8000-000000000008";

        let mut entities = BTreeMap::new();
        for (idx, &id) in NON_COLLIDING.iter().enumerate() {
            let mut emitter = ParticleEmitter {
                capacity: 256,
                seed: 200 + idx as u32,
                autoplay: true,
                space: if idx % 2 == 0 {
                    ParticleSpace::World
                } else {
                    ParticleSpace::Local
                },
                burst: 16,
                rate_per_second: 180,
                timed_bursts: vec![
                    ParticleTimedBurst { tick: 2, count: 6 },
                    ParticleTimedBurst { tick: 5, count: 8 },
                ],
                burst_period_ticks: Some(8),
                lifetime_ticks: [3, 6],
                ..Default::default()
            };
            if idx < 2 {
                emitter.sub_emitters.push(ParticleSubEmitter {
                    trigger: ParticleTrigger::Death,
                    target: RECEIVER_ID.into(),
                    count: 1,
                });
            }
            entities.insert(
                id.into(),
                EntityDef {
                    label: format!("NC{idx}"),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            TRANSFORM.into(),
                            json!(Transform {
                                translation: [idx as f32 * 2.0, 1.0, -(idx as f32)],
                                ..Transform::default()
                            }),
                        ),
                        (PARTICLE_EMITTER.into(), json!(emitter)),
                    ]),
                },
            );
        }

        let mut colliding = ParticleEmitter {
            capacity: 64,
            seed: 999,
            autoplay: true,
            burst: 10,
            rate_per_second: 60,
            lifetime_ticks: [8, 12],
            space: ParticleSpace::World,
            velocity_min: [0.0, -4.0, 0.0],
            velocity_max: [0.5, -2.5, 0.5],
            acceleration: [0.0, -9.8, 0.0],
            collision: Some(ParticleCollision {
                dimension: crate::PerceptionDimension::Xyz,
                response: ParticleCollisionResponse::Bounce,
                restitution: 0.5,
                friction: 0.15,
                max_hits: 3,
                memberships: u32::MAX,
                filter: u32::MAX,
            }),
            ..Default::default()
        };
        colliding.sub_emitters.push(ParticleSubEmitter {
            trigger: ParticleTrigger::Collision,
            target: RECEIVER_ID.into(),
            count: 2,
        });
        entities.insert(
            COLLIDING_ID.into(),
            EntityDef {
                label: "Colliding".into(),
                parent: None,
                components: BTreeMap::from([
                    (
                        TRANSFORM.into(),
                        json!(Transform {
                            translation: [0.0, 0.25, 0.0],
                            ..Transform::default()
                        }),
                    ),
                    (PARTICLE_EMITTER.into(), json!(colliding)),
                ]),
            },
        );
        entities.insert(
            RECEIVER_ID.into(),
            EntityDef {
                label: "Receiver".into(),
                parent: None,
                components: BTreeMap::from([
                    (TRANSFORM.into(), json!(Transform::default())),
                    (
                        PARTICLE_EMITTER.into(),
                        json!(ParticleEmitter {
                            capacity: 512,
                            seed: 777,
                            autoplay: false,
                            lifetime_ticks: [3, 6],
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );
        entities.insert(
            PAUSED_ID.into(),
            EntityDef {
                label: "Paused".into(),
                parent: None,
                components: BTreeMap::from([
                    (TRANSFORM.into(), json!(Transform::default())),
                    (
                        PARTICLE_EMITTER.into(),
                        json!(ParticleEmitter {
                            capacity: 32,
                            seed: 12,
                            autoplay: false,
                            ..Default::default()
                        }),
                    ),
                ]),
            },
        );

        let scene = Scene {
            schema_version: 1,
            id: SCENE_ID.into(),
            label: "Parallel Write Buffer Parity".into(),
            entities,
        };

        fn floor_hit(
            query: &ParticleCollisionQuery,
        ) -> Result<Option<ParticleCollisionHit>, String> {
            if query.origin[1] > 0.0 && query.origin[1] + query.direction[1] * query.distance <= 0.0
            {
                let d = (-query.origin[1] / query.direction[1]).clamp(0.0, query.distance);
                Ok(Some(ParticleCollisionHit {
                    distance: d,
                    normal: [0.0, 1.0, 0.0],
                }))
            } else {
                Ok(None)
            }
        }

        let build_trusted = || {
            let mut b = EngineBuilder::new();
            b.add_plugin(crate::ParticlesPlugin).unwrap();
            b.register_extension(
                "test.par_parity_3d@1",
                json!({}),
                ParticleQuery3d {
                    cast: |_, q| {
                        if q.origin[1] > 0.0 && q.origin[1] + q.direction[1] * q.distance <= 0.0 {
                            let d = (-q.origin[1] / q.direction[1]).clamp(0.0, q.distance);
                            Ok(Some(ParticleCollisionHit {
                                distance: d,
                                normal: [0.0, 1.0, 0.0],
                            }))
                        } else {
                            Ok(None)
                        }
                    },
                },
            )
            .unwrap();
            b.build(scene.clone(), 42).unwrap()
        };

        let build_parallel = || {
            let mut b = EngineBuilder::new();
            b.add_plugin(crate::ParticlesTypesPlugin).unwrap();
            b.add_startup_system(
                SystemDescriptor::new("particles.init").writes(PARTICLE_STATE),
                initialize,
            )
            .unwrap();
            b.add_parallel_write_system_when(
                SystemDescriptor::new("features.particles")
                    .reads(engine_core::system_access::ENTITIES)
                    .reads(PARTICLE_EMITTER)
                    .reads(engine_model::TRANSFORM)
                    .writes(PARTICLE_STATE),
                crate::__particles_internal::particles_is_active,
                crate::__particles_internal::particles_update_parallel,
            )
            .unwrap();
            b.register_extension(
                "test.par_parity_3d_init@1",
                json!({}),
                ParticleQuery3d {
                    cast: |_, q| floor_hit(q),
                },
            )
            .unwrap();
            b.register_extension(
                "test.par_parity_3d_read@1",
                json!({}),
                ParticleQueryRead3d {
                    cast: |_, q| floor_hit(q),
                },
            )
            .unwrap();
            b.build(scene.clone(), 42).unwrap()
        };
        let _ = floor_hit;

        let mut trusted = build_trusted();
        let mut parallel = build_parallel();
        assert!(crate::__particles_internal::particles_is_active(
            parallel.world(),
            &TickContext {
                tick: 0,
                dt: 1.0 / 60.0,
                input: InputState::default(),
            }
        ));

        for tick in 0..24 {
            trusted.step(InputState::default()).unwrap();
            parallel.step(InputState::default()).unwrap();
            assert_eq!(
                trusted.state_hash().unwrap(),
                parallel.state_hash().unwrap(),
                "particles_update_parallel state hash diverged from particles_update at tick {tick}"
            );
            assert_eq!(
                extract_particles(trusted.world()).unwrap(),
                extract_particles(parallel.world()).unwrap(),
                "extracted particles diverged at tick {tick}"
            );
        }
        // Confirm real particle activity happened across all categories.
        assert!(
            parallel
                .world()
                .get::<ParticleState>(RECEIVER_ID)
                .unwrap()
                .emitted
                > 0
        );
        assert!(
            parallel
                .world()
                .get::<ParticleState>(COLLIDING_ID)
                .unwrap()
                .sub_emitted
                > 0
        );
    }
}
