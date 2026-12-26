use super::*;
use engine_core::EngineWorld;
use engine_model::{Diagnostic, ValidationContext};
use glam::Mat4;
use serde::Deserialize;

const WIRE_SAFE_INT: u64 = 9_007_199_254_740_991;
const WIRE_SAFE_FLOAT: f64 = 9_007_199_254_740_991.0;

#[inline]
fn wire_f32(value: f32) -> bool {
    value.is_finite() && f64::from(value).abs() <= WIRE_SAFE_FLOAT
}

#[inline]
fn wire_frame(frame: &[[f32; 4]; 4]) -> bool {
    frame.iter().flatten().all(|&value| wire_f32(value))
}

/// Wire-eligibility guard for live `ParticleState` validation: returns `true` only when
/// JSON encoding cannot produce non-finite numbers or unsafe JS integers.
pub(super) fn particle_state_wire_eligible(state: &ParticleState) -> bool {
    let ParticleState {
        source_hash: _,
        playing: _,
        emitting: _,
        generation: _,
        elapsed_ticks,
        emission_ticks,
        rate_remainder: _,
        next_serial: _,
        emitted,
        dropped,
        expired,
        sub_emitted,
        sub_dropped,
        particles,
        pending,
        trails,
    } = state;
    if *elapsed_ticks > WIRE_SAFE_INT
        || *emission_ticks > WIRE_SAFE_INT
        || *emitted > WIRE_SAFE_INT
        || *dropped > WIRE_SAFE_INT
        || *expired > WIRE_SAFE_INT
        || *sub_emitted > WIRE_SAFE_INT
        || *sub_dropped > WIRE_SAFE_INT
    {
        return false;
    }
    for cohort in &particles.cohorts {
        if cohort.born_tick > WIRE_SAFE_INT
            || cohort.born_elapsed_ticks > WIRE_SAFE_INT
            || !wire_frame(&cohort.birth_frame)
        {
            return false;
        }
    }
    match &particles.motions {
        pool::ParticleMotionStorage::None => {}
        pool::ParticleMotionStorage::Dense(motions) => {
            for ParticleMotion {
                position,
                velocity,
                hits: _,
            } in motions
            {
                if !position.iter().all(|&v| wire_f32(v)) || !velocity.iter().all(|&v| wire_f32(v))
                {
                    return false;
                }
            }
        }
        pool::ParticleMotionStorage::Sparse(motions) => {
            for motion in motions {
                if let Some(ParticleMotion {
                    position,
                    velocity,
                    hits: _,
                }) = motion
                    && (!position.iter().all(|&v| wire_f32(v))
                        || !velocity.iter().all(|&v| wire_f32(v)))
                {
                    return false;
                }
            }
        }
    }
    let mut checked_frame: Option<&[[f32; 4]; 4]> = None;
    for burst in pending {
        let ParticleBurst {
            count: _,
            birth_frame,
        } = burst;
        if checked_frame != Some(birth_frame) {
            if !wire_frame(birth_frame) {
                return false;
            }
            checked_frame = Some(birth_frame);
        }
    }
    if let Some(ParticleTrails {
        dropped,
        retired,
        histories,
    }) = trails
    {
        if *dropped > WIRE_SAFE_INT || *retired > WIRE_SAFE_INT {
            return false;
        }
        for history in histories {
            let ParticleTrailHistory {
                particle_serial: _,
                born_elapsed_ticks,
                died_elapsed_ticks,
                points,
            } = history;
            if *born_elapsed_ticks > WIRE_SAFE_INT
                || died_elapsed_ticks.is_some_and(|tick| tick > WIRE_SAFE_INT)
            {
                return false;
            }
            for point in points {
                let ParticleTrailPoint {
                    age_ticks: _,
                    strip_age_ticks: _,
                    position,
                } = point;
                if !position.iter().all(|&v| wire_f32(v)) {
                    return false;
                }
            }
        }
    }
    true
}

static PARTICLE_SOURCE_HASH_CACHE: crate::SourceHashCache<ParticleEmitter> =
    crate::SourceHashCache::new();

fn compute_particle_source_hash(source: &ParticleEmitter) -> Result<String, String> {
    engine_core::canonical_hash(&("engine-particles-v1", source))
}
pub fn particle_source_hash(source: &ParticleEmitter) -> Result<String, String> {
    PARTICLE_SOURCE_HASH_CACHE.get_or_compute(
        source,
        |cached, s| cached == s,
        Clone::clone,
        compute_particle_source_hash,
    )
}
pub(super) fn particle_source_hash_matches(
    source: &ParticleEmitter,
    expected: &str,
) -> Result<bool, String> {
    PARTICLE_SOURCE_HASH_CACHE.matches_hash(
        source,
        expected,
        |cached, s| cached == s,
        Clone::clone,
        compute_particle_source_hash,
    )
}
fn vector_bounded(value: &[f32], bound: f32) -> bool {
    value.iter().all(|v| v.is_finite() && v.abs() <= bound)
}
fn range(min: &[f32], max: &[f32], bound: f32) -> bool {
    vector_bounded(min, bound)
        && vector_bounded(max, bound)
        && min.iter().zip(max).all(|(a, b)| a <= b)
}
fn curve_times(mut times: impl Iterator<Item = f32>) -> bool {
    let Some(first) = times.next() else {
        return false;
    };
    if first != 0. {
        return false;
    }
    let mut prev = first;
    let mut count = 1usize;
    for next in times {
        count += 1;
        if count > 16 || !prev.is_finite() || !next.is_finite() || prev >= next {
            return false;
        }
        prev = next;
    }
    count >= 2 && prev == 1.
}
pub fn validate_particle_emitter(source: &ParticleEmitter) -> Result<(), String> {
    if source.capacity == 0
        || source.capacity > MAX_PARTICLES_PER_EMITTER
        || source.rate_per_second > 12000
        || source.burst > MAX_WORLD_PARTICLES
    {
        return Err("Particle capacity must be 1..2048, rate 0..12000/s, burst 0..8192".into());
    }
    if let Some(trail) = &source.trail {
        attached_trails::validate_source(trail)?;
        if trail.soft_distance > 0. && source.dimension != ParticleDimension::Billboard {
            return Err("Soft particle trails require billboard dimension".into());
        }
    }
    if let Some(billboard) = &source.billboard {
        if source.mesh.is_some() {
            return Err(
                "Particle billboard geometry is only supported for quads, not mesh particles"
                    .into(),
            );
        }
        billboard.validate(
            source
                .size
                .iter()
                .fold(0.0_f32, |peak, key| peak.max(key.value)),
        )?;
    }
    if !source.soft_distance.is_finite()
        || !(0. ..=100.).contains(&source.soft_distance)
        || (source.soft_distance > 0. && source.dimension != ParticleDimension::Billboard)
    {
        return Err("Soft particles require billboards and fade distance 0..100".into());
    }
    if let Some(mesh) = &source.mesh
        && (!crate::asset_id(mesh)
            || source.texture.is_some()
            || source.blend != ParticleBlend::Alpha
            || source.soft_distance != 0.)
    {
        return Err(
            "Mesh particles require a SHA256 GLB, alpha blending, no atlas and no soft fade".into(),
        );
    }
    if let Some(c) = &source.collision
        && (source.space != ParticleSpace::World
            || !(1..=16).contains(&c.max_hits)
            || !c.restitution.is_finite()
            || !(0. ..=1.).contains(&c.restitution)
            || !c.friction.is_finite()
            || !(0. ..=1.).contains(&c.friction))
    {
        return Err(
            "Particle collisions require world space, max_hits 1..16 and restitution/friction 0..1"
                .into(),
        );
    }
    if source.sub_emitters.len() > 2
        || source
            .sub_emitters
            .iter()
            .any(|s| !(1..=16).contains(&s.count) || uuid::Uuid::parse_str(&s.target).is_err())
    {
        return Err(
            "Particles allow at most two sub-emitters with UUID targets and count 1..16".into(),
        );
    }
    validate_shapes(source)?;
    validate_timed_bursts(source)?;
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
            k.value.iter().enumerate().any(|(index, value)| {
                !value.is_finite() || !(0.0..=if index == 3 { 1. } else { 64. }).contains(value)
            })
        })
    {
        return Err("Particle size/color require 2..16 increasing keys spanning 0..1; sizes 0..100, linear RGB 0..64 and alpha 0..1".into());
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

fn validate_shapes(source: &ParticleEmitter) -> Result<(), String> {
    const DEFAULT_POSITION_MIN: [f32; 3] = [0.; 3];
    const DEFAULT_POSITION_MAX: [f32; 3] = [0.; 3];
    const DEFAULT_VELOCITY_MIN: [f32; 3] = [-1., 0., -1.];
    const DEFAULT_VELOCITY_MAX: [f32; 3] = [1., 2., 1.];
    source.shape.validate()?;
    source.velocity_shape.validate()?;
    if !source.shape.is_box()
        && (source.position_min != DEFAULT_POSITION_MIN
            || source.position_max != DEFAULT_POSITION_MAX)
    {
        return Err("Disk/sphere particle shapes require default position_min/max; move the emitter transform to offset the shape".into());
    }
    if !source.velocity_shape.is_box()
        && (source.velocity_min != DEFAULT_VELOCITY_MIN
            || source.velocity_max != DEFAULT_VELOCITY_MAX)
    {
        return Err("Cone particle velocity requires default velocity_min/max; use cone speed and axis for velocity".into());
    }
    Ok(())
}

fn validate_timed_bursts(source: &ParticleEmitter) -> Result<(), String> {
    if source.timed_bursts.len() > MAX_PARTICLE_TIMED_BURSTS
        || source.timed_bursts.iter().any(|burst| {
            burst.tick >= MAX_PARTICLE_BURST_PERIOD
                || burst.count == 0
                || burst.count > MAX_WORLD_PARTICLES
        })
        || source
            .timed_bursts
            .windows(2)
            .any(|pair| pair[0].tick >= pair[1].tick)
        || source
            .timed_bursts
            .iter()
            .map(|burst| u64::from(burst.count))
            .sum::<u64>()
            > u64::from(MAX_WORLD_PARTICLES)
    {
        return Err("Particle timed bursts require at most 32 strictly increasing ticks within 0..3599, counts 1..8192 and sum at most 8192".into());
    }
    if let Some(period) = source.burst_period_ticks
        && (period == 0
            || period > MAX_PARTICLE_BURST_PERIOD
            || source
                .timed_bursts
                .last()
                .is_none_or(|burst| burst.tick >= period))
    {
        return Err(
            "Particle burst period must be 1..3600 and exceed the last tick of a nonempty schedule"
                .into(),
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
    let det = matrix.determinant();
    if !det.is_finite() || det.abs() < 0.00000001 || !matrix.inverse().is_finite() {
        return Err("Particle frame must be invertible".into());
    }
    Ok(())
}
pub fn validate_particle_state(state: &ParticleState) -> Result<(), String> {
    attached_trails::validate_state(state)?;
    if !crate::asset_id(&state.source_hash)
        || state.elapsed_ticks > engine_core::MAX_TICK
        || state.emission_ticks > state.elapsed_ticks
        || state.sub_emitted > engine_core::MAX_TICK
        || state.sub_dropped > engine_core::MAX_TICK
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
    let mut validated_frame: Option<&[[f32; 4]; 4]> = None;
    let pool = &state.particles;
    // Validate each deduplicated cohort once instead of per-particle matrix checks.
    for cohort in &pool.cohorts {
        if cohort.born_tick > engine_core::MAX_TICK
            || cohort.born_elapsed_ticks > state.elapsed_ticks
        {
            return Err("Particle birth ordering, serial, age or lifetime is invalid".into());
        }
        if validated_frame != Some(&cohort.birth_frame) {
            validate_frame(&cohort.birth_frame)?;
            validated_frame = Some(&cohort.birth_frame);
        }
    }
    let mut last = None;
    for i in 0..pool.len() {
        if let Some(motion) = pool.motion(i) {
            dynamics::validate_motion(motion)?;
        }
        let serial = pool.serial[i];
        let age_ticks = pool.age_ticks[i];
        let lifetime_ticks = pool.lifetime_ticks[i];
        let cohort_idx = pool.cohort_idx[i] as usize;
        if cohort_idx >= pool.cohorts.len() {
            return Err("Particle birth ordering, serial, age or lifetime is invalid".into());
        }
        let cohort = &pool.cohorts[cohort_idx];
        if serial >= state.next_serial
            || last.is_some_and(|v| v >= serial)
            || lifetime_ticks == 0
            || lifetime_ticks > MAX_PARTICLE_LIFETIME
            || age_ticks >= lifetime_ticks
            || u64::from(age_ticks) > state.elapsed_ticks
            || state.elapsed_ticks - cohort.born_elapsed_ticks != u64::from(age_ticks)
        {
            return Err("Particle birth ordering, serial, age or lifetime is invalid".into());
        }
        last = Some(serial);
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
pub(crate) fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    let scene = context.scene();
    let mut errors = Vec::new();
    let mut capacity = 0u64;
    let mut count = 0;
    let mut sources = std::collections::BTreeMap::new();
    for (id, entity) in &scene.entities {
        if entity.components.contains_key(PARTICLE_EMITTER) {
            count += 1;
            if let Ok(Some(source)) = context.decode::<ParticleEmitter>(id, PARTICLE_EMITTER) {
                capacity += u64::from(source.capacity);
                sources.insert(id.as_str(), source);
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
    if !sources.is_empty() {
        for (&id, source) in &sources {
            if let Some(state) = context.runtime_component::<ParticleState>(id, PARTICLE_STATE) {
                if (source.trail.is_some() || state.trails.is_some())
                    && let Err(error) = attached_trails::validate_source_state(source, state)
                {
                    errors.push(Diagnostic::new(
                        "particle_trails",
                        format!("/entities/{id}/components/{PARTICLE_STATE}"),
                        error,
                    ));
                }
            } else if let Some(value) = scene.entities[id].components.get(PARTICLE_STATE)
                && (source.trail.is_some() || value.get("trails").is_some_and(|v| !v.is_null()))
                && let Ok(state) = ParticleState::deserialize(value)
                && let Err(error) = attached_trails::validate_source_state(source, &state)
            {
                errors.push(Diagnostic::new(
                    "particle_trails",
                    format!("/entities/{id}/components/{PARTICLE_STATE}"),
                    error,
                ));
            }
        }
        if let Err(error) = validate_graph(&sources) {
            errors.push(Diagnostic::new("particle_links", "/entities", error));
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
    if !world.has_component_type::<ParticleEmitter>() {
        return Ok(());
    }
    let mut count = 0usize;
    let mut capacity = 0u64;
    let mut mesh_capacity = 0u64;
    let mut collision_capacity = 0u64;
    let mut any_sub_emitters = false;
    for (_, source) in world.iter::<ParticleEmitter>() {
        count += 1;
        let cap = u64::from(source.capacity);
        capacity += cap;
        if source.mesh.is_some() {
            mesh_capacity += cap;
        }
        if let Some(c) = &source.collision {
            collision_capacity += cap;
            dynamics::adapter(world, c)?;
        }
        if !source.sub_emitters.is_empty() {
            any_sub_emitters = true;
        }
    }
    if count == 0 {
        return Ok(());
    }
    if count > MAX_PARTICLE_EMITTERS || capacity > u64::from(MAX_WORLD_PARTICLES) {
        return Err("Particle world exceeds 64 emitters or 8192 reserved slots".into());
    }
    if mesh_capacity > 256 {
        return Err("At most 256 reserved mesh particle slots per world".into());
    }
    if collision_capacity > 512 {
        return Err("At most 512 reserved colliding particle slots per world".into());
    }
    if any_sub_emitters {
        let sources: std::collections::BTreeMap<&str, &ParticleEmitter> =
            world.iter::<ParticleEmitter>().collect();
        validate_sub_emitter_graph(&sources)?;
    }
    Ok(())
}
pub(super) fn validate_population_read(world: &engine_core::ReadWorld<'_>) -> Result<(), String> {
    if !world.has_component_type::<ParticleEmitter>() {
        return Ok(());
    }
    let mut count = 0usize;
    let mut capacity = 0u64;
    let mut mesh_capacity = 0u64;
    let mut collision_capacity = 0u64;
    let mut any_sub_emitters = false;
    for (_, source) in world.iter::<ParticleEmitter>()? {
        count += 1;
        let cap = u64::from(source.capacity);
        capacity += cap;
        if source.mesh.is_some() {
            mesh_capacity += cap;
        }
        if let Some(c) = &source.collision {
            collision_capacity += cap;
            dynamics::has_adapter_read(world, c)?;
        }
        if !source.sub_emitters.is_empty() {
            any_sub_emitters = true;
        }
    }
    if count == 0 {
        return Ok(());
    }
    if count > MAX_PARTICLE_EMITTERS || capacity > u64::from(MAX_WORLD_PARTICLES) {
        return Err("Particle world exceeds 64 emitters or 8192 reserved slots".into());
    }
    if mesh_capacity > 256 {
        return Err("At most 256 reserved mesh particle slots per world".into());
    }
    if collision_capacity > 512 {
        return Err("At most 512 reserved colliding particle slots per world".into());
    }
    if any_sub_emitters {
        let sources: std::collections::BTreeMap<&str, &ParticleEmitter> =
            world.iter::<ParticleEmitter>()?.collect();
        validate_sub_emitter_graph(&sources)?;
    }
    Ok(())
}
fn validate_graph<S: std::borrow::Borrow<ParticleEmitter>>(
    sources: &std::collections::BTreeMap<&str, S>,
) -> Result<(), String> {
    let mut mesh_capacity = 0u64;
    let mut collision_capacity = 0u64;
    let mut any_sub_emitters = false;
    for entry in sources.values() {
        let source = entry.borrow();
        let cap = u64::from(source.capacity);
        if source.mesh.is_some() {
            mesh_capacity += cap;
        }
        if source.collision.is_some() {
            collision_capacity += cap;
        }
        if !source.sub_emitters.is_empty() {
            any_sub_emitters = true;
        }
    }
    if mesh_capacity > 256 {
        return Err("At most 256 reserved mesh particle slots per world".into());
    }
    if collision_capacity > 512 {
        return Err("At most 512 reserved colliding particle slots per world".into());
    }
    if any_sub_emitters {
        validate_sub_emitter_graph(sources)?;
    }
    Ok(())
}
fn validate_sub_emitter_graph<S: std::borrow::Borrow<ParticleEmitter>>(
    sources: &std::collections::BTreeMap<&str, S>,
) -> Result<(), String> {
    fn visit<'a, S: std::borrow::Borrow<ParticleEmitter>>(
        id: &'a str,
        sources: &'a std::collections::BTreeMap<&'a str, S>,
        path: &mut Vec<&'a str>,
    ) -> Result<(), String> {
        if path.contains(&id) {
            return Err("Sub-emitter graph contains a cycle".into());
        }
        if path.len() >= 8 {
            return Err("Sub-emitter graph exceeds depth 8".into());
        }
        let source = sources
            .get(id)
            .ok_or("Sub-emitter target must be an emitter in the same world")?
            .borrow();
        path.push(id);
        for child in &source.sub_emitters {
            visit(&child.target, sources, path)?;
        }
        path.pop();
        Ok(())
    }
    let mut path = Vec::new();
    for (&id, entry) in sources {
        if !entry.borrow().sub_emitters.is_empty() {
            visit(id, sources, &mut path)?;
        }
    }
    Ok(())
}
/// The emission clock accounts for every automatic request, including capacity
/// drops. Manual/startup bursts may increase serials but cannot reduce this lower
/// bound. This checks arithmetic consistency, not historical command provenance.
fn validate_emission_accounting(
    source: &ParticleEmitter,
    state: &ParticleState,
) -> Result<(), String> {
    let rate = u64::from(source.rate_per_second);
    let remainder_numerator = (state.emission_ticks % 60) * rate;
    if u64::from(state.rate_remainder) != remainder_numerator % 60 {
        return Err("Particle emission clock disagrees with continuous-rate remainder".into());
    }
    let exhausted = || "Particle automatic births exceed the serial counter domain".to_owned();
    // Divide the clock before multiplying. Checked arithmetic also covers the
    // repeating schedule at MAX_TICK, where a valid source can exceed u64 births.
    let continuous = (state.emission_ticks / 60)
        .checked_mul(rate)
        .and_then(|whole| whole.checked_add(remainder_numerator / 60))
        .ok_or_else(exhausted)?;
    let (cycles, prefix_ticks) =
        source
            .burst_period_ticks
            .map_or((0, state.emission_ticks), |period| {
                (
                    state.emission_ticks / u64::from(period),
                    state.emission_ticks % u64::from(period),
                )
            });
    let per_cycle: u64 = source
        .timed_bursts
        .iter()
        .map(|burst| u64::from(burst.count))
        .sum();
    let prefix: u64 = source
        .timed_bursts
        .iter()
        .filter(|burst| u64::from(burst.tick) < prefix_ticks)
        .map(|burst| u64::from(burst.count))
        .sum();
    let automatic = cycles
        .checked_mul(per_cycle)
        .and_then(|complete| complete.checked_add(prefix))
        .and_then(|scheduled| scheduled.checked_add(continuous))
        .ok_or_else(exhausted)?;
    if automatic > u64::from(state.next_serial) {
        return Err(
            "Particle serial counter is smaller than source-derived automatic births".into(),
        );
    }
    Ok(())
}

pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<ParticleEmitter>()
        && !world.has_component_type::<ParticleState>()
    {
        return Ok(());
    }
    validate_population(world)?;
    if !world.has_component_type::<ParticleState>() {
        return Ok(());
    }
    let world_tick = world.tick();
    for (view, state) in world.iter_views_with::<ParticleState>() {
        let source = view
            .get::<ParticleEmitter>()
            .ok_or("Particle state has no emitter")?;
        validate_particle_emitter(source)?;
        validate_particle_state(state)?;
        if !particle_source_hash_matches(source, &state.source_hash)?
            || state.particles.len() > source.capacity as usize
            || state.elapsed_ticks > world_tick
        {
            return Err("Particle source, reserved capacity or clock disagrees with world".into());
        }
        validate_emission_accounting(source, state)?;
        attached_trails::validate_source_state(source, state)?;
        let local_frame = if source.space == ParticleSpace::Local {
            Some(world.world_matrix(view.id())?)
        } else {
            None
        };
        if let Some(tails) = &state.trails {
            for history in &tails.histories {
                for point in &history.points {
                    let point_pos = glam::Vec3::from_array(point.position);
                    let position = match local_frame {
                        Some(frame) => frame.transform_point3(point_pos),
                        None => point_pos,
                    };
                    if !position.is_finite() || position.abs().max_element() > 10_000_000. {
                        return Err("Particle trail exceeds presentation bounds".into());
                    }
                }
            }
        }
        let need_velocity = source.billboard.is_some();
        let mut cached_cohort: Option<(u32, Mat4)> = None;
        let pool = &state.particles;
        for i in 0..pool.len() {
            let serial = pool.serial[i];
            let age_ticks = pool.age_ticks[i];
            let lifetime_ticks = pool.lifetime_ticks[i];
            let motion = pool.motion(i);
            let c_idx = pool.cohort_idx[i];
            let cohort = &pool.cohorts[c_idx as usize];
            match (&source.collision, motion) {
                (None, None) => {}
                (Some(c), Some(m)) if m.hits < c.max_hits && m.hits <= age_ticks => {
                    if age_ticks == 0
                        && dynamics::birth_motion(source, serial, cohort.birth_frame)?.as_ref()
                            != Some(m)
                    {
                        return Err("Newborn particle motion disagrees with sampled birth".into());
                    }
                }
                _ => return Err("Particle physical motion disagrees with source or age".into()),
            }
            if lifetime_ticks != runtime::lifetime(source, serial)
                || cohort.born_tick > world_tick
                || u64::from(age_ticks) > world_tick - cohort.born_tick
            {
                return Err(
                    "Particle seed-derived lifetime or birth age disagrees with world".into(),
                );
            }
            let birth_mat = match cached_cohort {
                Some((prev, mat)) if prev == c_idx => mat,
                _ => {
                    let mat = Mat4::from_cols_array_2d(&cohort.birth_frame);
                    cached_cohort = Some((c_idx, mat));
                    mat
                }
            };
            presentation::particle_kinematics_with_frame(
                source,
                serial,
                age_ticks,
                motion,
                birth_mat,
                local_frame,
                need_velocity,
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn particle_state_wire_eligible_rejects_non_finite_and_unsafe_integers() {
        let mut state = ParticleState {
            source_hash: "a".repeat(64),
            playing: true,
            emitting: false,
            generation: 0,
            elapsed_ticks: 10,
            emission_ticks: 0,
            rate_remainder: 0,
            next_serial: 1,
            emitted: 1,
            dropped: 0,
            expired: 0,
            sub_emitted: 0,
            sub_dropped: 0,
            particles: ParticlePool::from(vec![Particle {
                serial: 0,
                born_tick: 1,
                born_elapsed_ticks: 1,
                age_ticks: 9,
                lifetime_ticks: 60,
                motion: None,
                birth_frame: Mat4::IDENTITY.to_cols_array_2d(),
            }]),
            pending: Vec::new(),
            trails: None,
        };
        assert!(particle_state_wire_eligible(&state));
        state.particles.cohorts[0].birth_frame[0][0] = f32::NAN;
        assert!(!particle_state_wire_eligible(&state));
        state.particles.cohorts[0].birth_frame[0][0] = 1.;
        state.elapsed_ticks = WIRE_SAFE_INT + 1;
        assert!(!particle_state_wire_eligible(&state));
    }

    #[test]
    fn withheld_live_particle_state_still_reports_particle_trails_in_world_validate() {
        use engine_core::{EngineBuilder, Transform};
        use engine_model::{EntityDef, Scene};
        use std::collections::{BTreeMap, BTreeSet};

        const EMITTER_ID: &str = "98000000-0000-4000-8000-000000000001";
        let mut builder = EngineBuilder::new();
        builder.add_plugin(crate::ParticlesTypesPlugin).unwrap();

        let present = BTreeSet::from([engine_model::TRANSFORM, PARTICLE_EMITTER, PARTICLE_STATE]);
        let live = builder
            .model_registry()
            .runtime_validation_components(&present);
        assert!(
            live.contains(PARTICLE_STATE),
            "ParticleState should be withheld from JSON projection during runtime validation"
        );
        assert!(
            live.contains(engine_model::TRANSFORM),
            "Transform should remain withheld alongside ParticleState"
        );

        let emitter = ParticleEmitter {
            trail: Some(ParticleTrail::default()),
            ..Default::default()
        };
        let valid_state = ParticleState {
            source_hash: particle_source_hash(&emitter).unwrap(),
            playing: true,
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
            trails: Some(ParticleTrails::default()),
        };
        let scene = Scene {
            schema_version: 1,
            id: "98000000-0000-4000-8000-000000000000".into(),
            label: "Withheld particle state trail validation".into(),
            entities: BTreeMap::from([(
                EMITTER_ID.into(),
                EntityDef {
                    label: "Emitter".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            engine_model::TRANSFORM.into(),
                            serde_json::to_value(Transform::default()).unwrap(),
                        ),
                        (
                            PARTICLE_EMITTER.into(),
                            serde_json::to_value(&emitter).unwrap(),
                        ),
                        (
                            PARTICLE_STATE.into(),
                            serde_json::to_value(&valid_state).unwrap(),
                        ),
                    ]),
                },
            )]),
        };
        let engine = builder.build(scene, 0).unwrap();
        // Valid live state passes raw EngineWorld::validate() with ParticleState withheld.
        engine.world().validate().unwrap();

        // Removing trails from live ParticleState while source.trail is Some must still be
        // caught by raw EngineWorld::validate() (no restore validators installed) via
        // ValidationContext::runtime_component.
        let err = engine
            .edited_candidate(|world| {
                world.get_mut::<ParticleState>(EMITTER_ID).unwrap().trails = None;
                Ok(())
            })
            .err()
            .expect("Expected particle_trails diagnostic with withheld ParticleState");
        assert!(
            err.contains("particle_trails"),
            "Expected particle_trails diagnostic, got: {err}"
        );
    }
}
