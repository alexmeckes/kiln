use super::*;
use engine_core::{EngineWorld, TickContext};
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

type SubDelivery = (String, ParticleSubEmitter, [f32; 3]);

fn advance_particles_chunk(
    id: &str,
    source: &ParticleEmitter,
    local_frame: Option<Mat4>,
    particles: &mut [Particle],
    has_death_sub: bool,
) -> Result<(bool, Vec<SubDelivery>), String> {
    let mut any_expired = false;
    let mut deliveries = Vec::new();
    if !has_death_sub {
        for particle in particles {
            particle.age_ticks += 1;
            if particle.age_ticks >= particle.lifetime_ticks {
                any_expired = true;
            }
        }
        return Ok((any_expired, deliveries));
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
    Ok((any_expired, deliveries))
}

fn advance_non_colliding_particles(
    id: &str,
    source: &ParticleEmitter,
    local_frame: Option<Mat4>,
    particles: &mut [Particle],
    allow_parallel: bool,
) -> Result<(bool, Vec<SubDelivery>), String> {
    let has_death_sub = source
        .sub_emitters
        .iter()
        .any(|child| child.trigger == ParticleTrigger::Death);
    if !allow_parallel || particles.len() < PARALLEL_PARTICLE_THRESHOLD {
        return advance_particles_chunk(id, source, local_frame, particles, has_death_sub);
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
        return Ok((expired.into_inner(), Vec::new()));
    }
    // Split into bounded deterministic chunks so death sub-emitter deliveries
    // and errors preserve exact ascending particle order.
    type ChunkOutcome = (bool, Vec<SubDelivery>);
    let chunk_size = (particles.len().div_ceil(crate::parallel::worker_count())).max(256);
    let num_chunks = particles.len().div_ceil(chunk_size);
    let mut chunk_outputs: Vec<Option<ChunkOutcome>> = vec![None; num_chunks];
    let mut slices: Vec<&mut [Particle]> = particles.chunks_mut(chunk_size).collect();
    let mut paired: Vec<(&mut [Particle], &mut Option<ChunkOutcome>)> = slices
        .iter_mut()
        .map(|s| &mut **s)
        .zip(chunk_outputs.iter_mut())
        .collect();
    crate::parallel::try_for_each_chunk_mut(&mut paired, 1, |_, batch| {
        for (slice, out) in batch.iter_mut() {
            **out = Some(advance_particles_chunk(
                id,
                source,
                local_frame,
                slice,
                true,
            )?);
        }
        Ok::<(), String>(())
    })?;
    let mut any_expired = false;
    let mut deliveries = Vec::new();
    for (exp, mut sub) in chunk_outputs.into_iter().flatten() {
        any_expired |= exp;
        deliveries.append(&mut sub);
    }
    Ok((any_expired, deliveries))
}

fn step_non_colliding_emitter_body(
    id: &str,
    source: &ParticleEmitter,
    local_frame: Option<Mat4>,
    state: &mut ParticleState,
    allow_particle_parallel: bool,
) -> Result<Vec<SubDelivery>, String> {
    state.elapsed_ticks = state
        .elapsed_ticks
        .checked_add(1)
        .filter(|n| *n <= engine_core::MAX_TICK)
        .ok_or("Particle clock exhausted")?;
    attached_trails::expire(source, state);
    let (any_expired, deliveries) = advance_non_colliding_particles(
        id,
        source,
        local_frame,
        &mut state.particles,
        allow_particle_parallel,
    )?;
    attached_trails::sample_existing(source, state)?;
    if any_expired {
        let before = state.particles.len();
        state.particles.retain(|p| p.age_ticks < p.lifetime_ticks);
        state.expired += (before - state.particles.len()) as u64;
    }
    Ok(deliveries)
}

pub(crate) fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    if !world.has_component_type::<ParticleEmitter>() {
        return Ok(());
    }
    // Capacity is reserved by the complete authored population. An emitter cannot
    // steal another emitter's reservation; despawning it releases the reservation.
    validation::validate_population(world)?;
    let emitter_ids = world.query::<ParticleEmitter>();
    let mut deliveries = Vec::new();

    // Fast multi-emitter parallel path when >= 4 active playing non-colliding
    // emitters exist: integrate particle lifetimes/trails across disjoint emitter
    // states in parallel, then run strictly sequential RNG spawns and sub-emitter
    // deliveries in deterministic UUID order.
    let mut active_non_colliding = 0usize;
    let mut any_colliding_active = false;
    for id in &emitter_ids {
        ensure_state(world, id)?;
        let view = world.entity_view(id).unwrap();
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

    if !any_colliding_active && active_non_colliding >= PARALLEL_EMITTER_THRESHOLD {
        struct EmitterWork {
            id: String,
            local_frame: Option<Mat4>,
            state: ParticleState,
            deliveries: Vec<SubDelivery>,
        }
        let mut work = Vec::with_capacity(active_non_colliding);
        for id in emitter_ids {
            let (active_playing, local_space) = {
                let view = world.entity_view(&id).unwrap();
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
                Some(world.world_matrix(&id)?)
            } else {
                None
            };
            let state = std::mem::replace(
                world.get_mut::<ParticleState>(&id).unwrap(),
                empty_particle_state(),
            );
            work.push(EmitterWork {
                id,
                local_frame,
                state,
                deliveries: Vec::new(),
            });
        }
        // Borrow immutable &ParticleEmitter references (Sync) across the parallel pass.
        let sources: Vec<&ParticleEmitter> = work
            .iter()
            .map(|item| world.get::<ParticleEmitter>(&item.id).unwrap())
            .collect();
        let parallel_result =
            crate::parallel::try_for_each_chunk_mut(&mut work, 1, |start, chunk| {
                for (offset, item) in chunk.iter_mut().enumerate() {
                    let source = sources[start + offset];
                    item.deliveries = step_non_colliding_emitter_body(
                        &item.id,
                        source,
                        item.local_frame,
                        &mut item.state,
                        false,
                    )?;
                }
                Ok::<(), String>(())
            });
        if let Err(err) = parallel_result {
            for item in work {
                *world.get_mut::<ParticleState>(&item.id).unwrap() = item.state;
            }
            return Err(err);
        }
        for mut item in work {
            deliveries.append(&mut item.deliveries);
            let result =
                finish_emitter_spawn_and_validate(world, &item.id, &mut item.state, context);
            *world.get_mut::<ParticleState>(&item.id).unwrap() = item.state;
            result?;
        }
        return apply_deliveries(world, deliveries);
    }

    for id in emitter_ids {
        {
            let view = world.entity_view(&id).unwrap();
            let state = view.get::<ParticleState>().unwrap();
            if !state.playing || !view.is_active() {
                continue;
            }
        }
        let mut state = std::mem::replace(
            world.get_mut::<ParticleState>(&id).unwrap(),
            empty_particle_state(),
        );
        let result = (|| -> Result<(), String> {
            let source = world.get::<ParticleEmitter>(&id).unwrap();
            let local_frame = if source.space == ParticleSpace::Local {
                Some(world.world_matrix(&id)?)
            } else {
                None
            };
            if source.collision.is_none() {
                let mut sub =
                    step_non_colliding_emitter_body(&id, source, local_frame, &mut state, true)?;
                deliveries.append(&mut sub);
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
                    let collision = dynamics::advance(world, &id, source, particle)?;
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
                                deliveries.push((id.clone(), child.clone(), position));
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
            finish_emitter_spawn_and_validate(world, &id, &mut state, context)
        })();
        *world.get_mut::<ParticleState>(&id).unwrap() = state;
        result?;
    }
    apply_deliveries(world, deliveries)
}

fn finish_emitter_spawn_and_validate(
    world: &EngineWorld,
    id: &str,
    state: &mut ParticleState,
    context: &TickContext,
) -> Result<(), String> {
    let source = world.get::<ParticleEmitter>(id).unwrap();
    if !state.pending.is_empty() {
        let pending = std::mem::take(&mut state.pending);
        for burst in pending {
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

fn apply_deliveries(world: &mut EngineWorld, deliveries: Vec<SubDelivery>) -> Result<(), String> {
    // Delivery after every emitter has updated makes the latency independent of UUID order.
    // Queue saturation is expected VFX loss, never a trusted-system failure.
    for (origin, child, position) in deliveries {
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
            for _ in 0..4 {
                let seq = advance_non_colliding_particles(
                    id,
                    &source,
                    None,
                    &mut seq_state.particles,
                    false,
                )
                .unwrap();
                let par = advance_non_colliding_particles(
                    id,
                    &source,
                    None,
                    &mut par_state.particles,
                    true,
                )
                .unwrap();
                assert_eq!(par, seq);
                assert_eq!(par_state.particles, seq_state.particles);
            }
        }
    }
}
