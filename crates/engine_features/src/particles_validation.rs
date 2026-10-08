use super::*;
use engine_core::EngineWorld;
use engine_model::{Diagnostic, Scene};
use glam::Mat4;

pub fn particle_source_hash(source: &ParticleEmitter) -> Result<String, String> {
    engine_core::canonical_hash(&("engine-particles-v1", source))
}
fn vector_bounded(value: &[f32], bound: f32) -> bool {
    value.iter().all(|v| v.is_finite() && v.abs() <= bound)
}
fn range(min: &[f32], max: &[f32], bound: f32) -> bool {
    vector_bounded(min, bound)
        && vector_bounded(max, bound)
        && min.iter().zip(max).all(|(a, b)| a <= b)
}
fn curve_times(times: impl Iterator<Item = f32>) -> bool {
    let values: Vec<_> = times.collect();
    (2..=16).contains(&values.len())
        && values[0] == 0.
        && values[values.len() - 1] == 1.
        && values.windows(2).all(|p| p[0].is_finite() && p[0] < p[1])
}
pub fn validate_particle_emitter(source: &ParticleEmitter) -> Result<(), String> {
    if source.capacity == 0
        || source.capacity > MAX_PARTICLES_PER_EMITTER
        || source.rate_per_second > 12000
        || source.burst > MAX_WORLD_PARTICLES
    {
        return Err("Particle capacity must be 1..2048, rate 0..12000/s, burst 0..8192".into());
    }
    if source.lifetime_ticks[0] == 0
        || source.lifetime_ticks[0] > source.lifetime_ticks[1]
        || source.lifetime_ticks[1] > MAX_PARTICLE_LIFETIME
    {
        return Err("Particle lifetime range must be ordered within 1..3600 ticks".into());
    }
    if !range(&source.position_min, &source.position_max, 1000.)
        || !range(&source.velocity_min, &source.velocity_max, 100.)
        || !vector_bounded(&source.acceleration, 100.)
        || !range(&source.rotation[..1], &source.rotation[1..], 1000.)
        || !range(
            &source.angular_velocity[..1],
            &source.angular_velocity[1..],
            100.,
        )
    {
        return Err("Particle distributions must be finite, ordered and bounded (position 1000, velocity/acceleration 100, rotation 1000, angular velocity 100)".into());
    }
    if !curve_times(source.size.iter().map(|k| k.time))
        || source
            .size
            .iter()
            .any(|k| !k.value.is_finite() || !(0.0..=100.).contains(&k.value))
        || !curve_times(source.color.iter().map(|k| k.time))
        || source.color.iter().any(|k| {
            k.value
                .iter()
                .any(|v| !v.is_finite() || !(0.0..=1.).contains(v))
        })
    {
        return Err("Particle size/color require 2..16 increasing keys spanning 0..1; sizes 0..100 and linear RGBA 0..1".into());
    }
    if !(-10000..=10000).contains(&source.layer) {
        return Err("Particle layer must be -10000..10000".into());
    }
    if let Some(texture) = &source.texture
        && (!crate::asset_id(&texture.asset)
            || !(1..=64).contains(&texture.columns)
            || !(1..=64).contains(&texture.rows)
            || !(1..=MAX_PARTICLE_LIFETIME).contains(&texture.frame_ticks))
    {
        return Err(
            "Particle texture requires SHA256, 1..64 columns/rows and 1..3600 frame ticks".into(),
        );
    }
    Ok(())
}
pub(super) fn validate_frame(frame: &[[f32; 4]; 4]) -> Result<(), String> {
    if frame
        .iter()
        .flatten()
        .any(|v| !v.is_finite() || v.abs() > 100000.)
        || frame[0][3] != 0.
        || frame[1][3] != 0.
        || frame[2][3] != 0.
        || frame[3][3] != 1.
    {
        return Err("Particle frame must be a bounded finite affine matrix".into());
    }
    let matrix = Mat4::from_cols_array_2d(frame);
    if !matrix.determinant().is_finite()
        || matrix.determinant().abs() < 0.00000001
        || !matrix.inverse().is_finite()
    {
        return Err("Particle frame must be invertible".into());
    }
    Ok(())
}
pub fn validate_particle_state(state: &ParticleState) -> Result<(), String> {
    if !crate::asset_id(&state.source_hash)
        || state.elapsed_ticks > engine_core::MAX_TICK
        || state.rate_remainder >= 60
        || state.particles.len() > MAX_PARTICLES_PER_EMITTER as usize
        || state.pending.len() > MAX_PARTICLE_BURSTS
    {
        return Err("Particle state identity, clock or collection bounds are invalid".into());
    }
    if state.emitted.checked_add(state.dropped) != Some(u64::from(state.next_serial))
        || state.expired.checked_add(state.particles.len() as u64) != Some(state.emitted)
    {
        return Err("Particle counters disagree with admitted, dropped and live births".into());
    }
    let mut last = None;
    let mut validated_frame = None;
    for particle in &state.particles {
        if particle.serial >= state.next_serial
            || last.is_some_and(|v| v >= particle.serial)
            || particle.lifetime_ticks == 0
            || particle.lifetime_ticks > MAX_PARTICLE_LIFETIME
            || particle.age_ticks >= particle.lifetime_ticks
            || u64::from(particle.age_ticks) > state.elapsed_ticks
            || particle.born_tick > engine_core::MAX_TICK
            || particle.born_elapsed_ticks > state.elapsed_ticks
            || state.elapsed_ticks - particle.born_elapsed_ticks != u64::from(particle.age_ticks)
        {
            return Err("Particle birth ordering, serial, age or lifetime is invalid".into());
        }
        // Bursts share a captured frame. Equality against the last admitted
        // frame retains exact validation while avoiding thousands of identical
        // determinant/inverse calculations for an otherwise valid large pool.
        if validated_frame != Some(&particle.birth_frame) {
            validate_frame(&particle.birth_frame)?;
            validated_frame = Some(&particle.birth_frame);
        }
        last = Some(particle.serial);
    }
    let mut pending = 0u32;
    for burst in &state.pending {
        if burst.count == 0 || burst.count > MAX_WORLD_PARTICLES {
            return Err("Particle pending count outside 1..8192".into());
        }
        pending = pending
            .checked_add(burst.count)
            .ok_or("Particle pending counter overflow")?;
        if validated_frame != Some(&burst.birth_frame) {
            validate_frame(&burst.birth_frame)?;
            validated_frame = Some(&burst.birth_frame);
        }
    }
    if pending > MAX_WORLD_PARTICLES {
        return Err("Particle pending births exceed 8192".into());
    }
    Ok(())
}
pub(crate) fn validate_scene(scene: &Scene) -> Vec<Diagnostic> {
    let mut errors = Vec::new();
    let mut capacity = 0u64;
    let mut count = 0;
    for (id, entity) in &scene.entities {
        if let Some(value) = entity.components.get(PARTICLE_EMITTER) {
            count += 1;
            if let Ok(source) = serde_json::from_value::<ParticleEmitter>(value.clone()) {
                capacity += u64::from(source.capacity);
            }
            if !entity.components.contains_key("engine.transform3d@1") {
                errors.push(Diagnostic::new(
                    "particle_transform",
                    format!("/entities/{id}/components/{PARTICLE_EMITTER}"),
                    "Particle emitters require a transform",
                ));
            }
        } else if entity.components.contains_key(PARTICLE_STATE) {
            errors.push(Diagnostic::new(
                "particle_dependency",
                format!("/entities/{id}/components/{PARTICLE_STATE}"),
                "Particle state requires an emitter on the same entity",
            ));
        }
    }
    if count > MAX_PARTICLE_EMITTERS || capacity > u64::from(MAX_WORLD_PARTICLES) {
        errors.push(Diagnostic::new(
            "particle_capacity",
            "/entities",
            "At most 64 emitters and 8192 reserved particle slots per world",
        ));
    }
    errors
}
pub(super) fn validate_population(world: &EngineWorld) -> Result<(), String> {
    let ids = world.query::<ParticleEmitter>();
    let capacity: u64 = ids
        .iter()
        .map(|id| u64::from(world.get::<ParticleEmitter>(id).unwrap().capacity))
        .sum();
    if ids.len() > MAX_PARTICLE_EMITTERS || capacity > u64::from(MAX_WORLD_PARTICLES) {
        return Err("Particle world exceeds 64 emitters or 8192 reserved slots".into());
    }
    Ok(())
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    validate_population(world)?;
    for id in world.query::<ParticleState>() {
        let source = world
            .get::<ParticleEmitter>(&id)
            .ok_or("Particle state has no emitter")?;
        let state = world.get::<ParticleState>(&id).unwrap();
        validate_particle_emitter(source)?;
        validate_particle_state(state)?;
        if state.source_hash != particle_source_hash(source)?
            || state.particles.len() > source.capacity as usize
            || state.elapsed_ticks > world.tick()
        {
            return Err("Particle source, reserved capacity or clock disagrees with world".into());
        }
        let local_frame = if source.space == ParticleSpace::Local {
            world.world_matrix(&id)?
        } else {
            Mat4::IDENTITY
        };
        for particle in &state.particles {
            if particle.lifetime_ticks != runtime::lifetime(source, particle.serial)
                || particle.born_tick > world.tick()
                || u64::from(particle.age_ticks) > world.tick() - particle.born_tick
            {
                return Err(
                    "Particle seed-derived lifetime or birth age disagrees with world".into(),
                );
            }
            presentation::particle_position(source, particle, local_frame)?;
        }
    }
    Ok(())
}
