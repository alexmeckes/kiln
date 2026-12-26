use super::*;
use engine_core::{EngineWorld, MAX_TICK, Transform};
use engine_model::{Diagnostic, ValidationContext};
use glam::{Mat4, Vec3};

static TRAIL_SOURCE_HASH_CACHE: crate::SourceHashCache<TrailEmitter> =
    crate::SourceHashCache::new();

fn compute_trail_source_hash(source: &TrailEmitter) -> Result<String, String> {
    engine_core::canonical_hash(&("engine-trails-v1", source))
}
pub fn trail_source_hash(source: &TrailEmitter) -> Result<String, String> {
    TRAIL_SOURCE_HASH_CACHE.get_or_compute(
        source,
        |cached, s| cached == s,
        Clone::clone,
        compute_trail_source_hash,
    )
}
pub(super) fn trail_source_hash_matches(
    source: &TrailEmitter,
    expected: &str,
) -> Result<bool, String> {
    TRAIL_SOURCE_HASH_CACHE.matches_hash(
        source,
        expected,
        |cached, s| cached == s,
        Clone::clone,
        compute_trail_source_hash,
    )
}
pub(super) fn bounded(values: &[f32], limit: f32) -> bool {
    values
        .iter()
        .all(|value| value.is_finite() && value.abs() <= limit)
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
pub fn validate_trail_emitter(source: &TrailEmitter) -> Result<(), String> {
    if !source.soft_distance.is_finite()
        || !(0. ..=100.).contains(&source.soft_distance)
        || (source.soft_distance > 0. && source.dimension != TrailDimension::Billboard)
    {
        return Err("Soft trails require billboards and a finite fade distance 0..100".into());
    }
    if !(2..=MAX_TRAIL_POINTS_PER_EMITTER).contains(&source.capacity)
        || !(2..=3600).contains(&source.lifetime_ticks)
        || !(1..=60).contains(&source.sample_interval_ticks)
        || source.sample_interval_ticks >= source.lifetime_ticks
    {
        return Err("Trail capacity must be 2..128, lifetime 2..3600 and interval 1..60 strictly below lifetime".into());
    }
    if !bounded(&source.sample_offset, 1000.)
        || !source.min_distance.is_finite()
        || !(0.0..=1000.).contains(&source.min_distance)
        || !source.break_distance.is_finite()
        || source.break_distance <= source.min_distance
        || source.break_distance > 100000.
    {
        return Err("Trail offset, distance or break threshold is outside finite bounds".into());
    }
    if !curve_times(source.width.iter().map(|key| key.time))
        || source
            .width
            .iter()
            .any(|key| !key.value.is_finite() || !(0.0..=100.).contains(&key.value))
        || !curve_times(source.color.iter().map(|key| key.time))
        || source.color.iter().any(|key| {
            key.value
                .iter()
                .any(|v| !v.is_finite() || !(0.0..=1.).contains(v))
        })
    {
        return Err("Trail width/color require 2..16 increasing keys spanning 0..1; width 0..100 and RGBA 0..1".into());
    }
    if !(-10000..=10000).contains(&source.layer)
        || source
            .texture
            .as_ref()
            .is_some_and(|asset| !crate::asset_id(asset))
        || source
            .sample_target
            .as_ref()
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_err())
    {
        return Err("Trail layer, texture SHA256 or target UUID is invalid".into());
    }
    Ok(())
}

/// Validate source-independent history before any source-derived arithmetic.
pub fn validate_trail_state(state: &TrailState) -> Result<(), String> {
    if !crate::asset_id(&state.source_hash)
        || state.admitted_tick > MAX_TICK
        || state.elapsed_ticks > MAX_TICK
        || state.emission_ticks > state.elapsed_ticks
        || state.sample_attempts > state.emission_ticks
        // Empty history always accepts its first due sample. Controls can keep
        // the initial break pending, but only recording may clear that flag.
        || (state.recorded == 0 && (state.sample_attempts != 0 || !state.break_pending))
        || state.points.len() > MAX_TRAIL_POINTS_PER_EMITTER as usize
        || state.recorded != u64::from(state.next_serial)
        || state.recorded.checked_add(state.skipped) != Some(state.sample_attempts)
        || state
            .expired
            .checked_add(state.trimmed)
            .and_then(|n| n.checked_add(state.points.len() as u64))
            != Some(state.recorded)
    {
        return Err("Trail state identity, clock, population or accounting is invalid".into());
    }
    let first_serial = state
        .next_serial
        .checked_sub(state.points.len() as u32)
        .ok_or("Trail retained serial suffix underflows")?;
    let mut previous: Option<&TrailPoint> = None;
    for (index, point) in state.points.iter().enumerate() {
        if point.serial != first_serial + index as u32
            || point.strip_serial > point.serial
            || point.strip_serial >= state.next_serial
            || point.born_tick >= MAX_TICK
            || point.born_elapsed_tick == 0
            || point.born_elapsed_tick > state.elapsed_ticks
            || point.born_emission_tick >= state.emission_ticks
            || point.born_emission_tick >= point.born_elapsed_tick
            || !bounded(&point.position, 10000000.)
            || previous.is_some_and(|last| {
                last.born_tick >= point.born_tick
                    || last.born_elapsed_tick >= point.born_elapsed_tick
                    || last.born_emission_tick >= point.born_emission_tick
                    || (point.strip_serial != last.strip_serial
                        && point.strip_serial != point.serial)
            })
        {
            return Err(
                "Trail retained point serial, strip, birth clock or position is invalid".into(),
            );
        }
        previous = Some(point);
    }
    Ok(())
}

pub(super) fn validate_frame_matrix(matrix: Mat4) -> Result<Mat4, String> {
    let values = matrix.to_cols_array();
    if !bounded(&values, 100000.)
        || values[3] != 0.
        || values[7] != 0.
        || values[11] != 0.
        || values[15] != 1.
        || !matrix.determinant().is_finite()
        || matrix.determinant().abs() < 0.00000001
        || !matrix.inverse().is_finite()
    {
        return Err("Trail frames must be bounded, finite, affine and invertible".into());
    }
    Ok(matrix)
}
pub(super) fn validate_frames_matrices(
    owner: Mat4,
    target: Mat4,
    source: &TrailEmitter,
) -> Result<(Mat4, Mat4), String> {
    let owner = validate_frame_matrix(owner)?;
    let target = validate_frame_matrix(target)?;
    let sample = target.transform_point3(Vec3::from_array(source.sample_offset));
    if !bounded(&sample.to_array(), 10000000.) {
        return Err("Trail sample exceeds finite position bounds".into());
    }
    Ok((owner, target))
}

pub(super) fn frame(world: &EngineWorld, id: &str) -> Result<Mat4, String> {
    if world.get::<Transform>(id).is_none() {
        return Err("Trail owner and sample target require Transform".into());
    }
    let matrix = world.world_matrix(id)?;
    let values = matrix.to_cols_array();
    if !bounded(&values, 100000.)
        || values[3] != 0.
        || values[7] != 0.
        || values[11] != 0.
        || values[15] != 1.
        || !matrix.determinant().is_finite()
        || matrix.determinant().abs() < 0.00000001
        || !matrix.inverse().is_finite()
    {
        return Err("Trail frames must be bounded, finite, affine and invertible".into());
    }
    Ok(matrix)
}
pub(super) fn frames(
    world: &EngineWorld,
    id: &str,
    source: &TrailEmitter,
) -> Result<(Mat4, Mat4), String> {
    let owner = frame(world, id)?;
    let target = source
        .sample_target
        .as_deref()
        .map(|id| frame(world, id))
        .transpose()?
        .unwrap_or(owner);
    let sample = target.transform_point3(Vec3::from_array(source.sample_offset));
    if !bounded(&sample.to_array(), 10000000.) {
        return Err("Trail sample exceeds finite position bounds".into());
    }
    Ok((owner, target))
}
pub(super) fn validate_population(world: &EngineWorld) -> Result<(), String> {
    if !world.has_component_type::<TrailEmitter>()
        && !world.has_component_type::<crate::ParticleEmitter>()
    {
        return Ok(());
    }
    let mut count = 0usize;
    let mut capacity = if world.has_component_type::<crate::ParticleEmitter>() {
        crate::particles::attached_trails::world_capacity(world)
    } else {
        0
    };
    if world.has_component_type::<TrailEmitter>() {
        for (_, emitter) in world.iter::<TrailEmitter>() {
            count += 1;
            capacity += u64::from(emitter.capacity);
        }
    }
    if count > MAX_TRAIL_EMITTERS || capacity > u64::from(MAX_WORLD_TRAIL_POINTS) {
        return Err(
            "Trail world exceeds 32 standalone emitters or 4096 combined reserved trail points"
                .into(),
        );
    }
    Ok(())
}
pub(crate) fn validate_scene(context: &ValidationContext<'_>) -> Vec<Diagnostic> {
    let scene = context.scene();
    let mut errors = Vec::new();
    let mut count = 0;
    let mut capacity = 0u64;
    // Attached and standalone trails draw from the same point budget. Reuse
    // the particle validator's decode even when no standalone trail exists.
    for (id, entity) in &scene.entities {
        if entity.components.contains_key(crate::PARTICLE_EMITTER)
            && let Ok(Some(source)) =
                context.decode::<crate::ParticleEmitter>(id, crate::PARTICLE_EMITTER)
        {
            capacity += crate::particles::attached_trails::reserved(&source);
        }
        let path = || format!("/entities/{id}/components/{TRAIL_EMITTER}");
        if let Some(value) = entity.components.get(TRAIL_EMITTER) {
            count += 1;
            if !entity.components.contains_key("engine.transform3d@1") {
                errors.push(Diagnostic::new(
                    "trail_transform",
                    path(),
                    "Trail owner requires Transform",
                ));
            }
            if let Ok(source) = <TrailEmitter as serde::Deserialize>::deserialize(value) {
                capacity += u64::from(source.capacity);
                if let Some(state) = entity.components.get(TRAIL_STATE)
                    && let Ok(state) = <TrailState as serde::Deserialize>::deserialize(state)
                    && let Err(error) = validate_source_state(&source, &state)
                {
                    errors.push(Diagnostic::new("trail_source_state", path(), error));
                }
                if let Some(target) = source.sample_target
                    && scene.entities.get(&target).is_none_or(|target| {
                        !target.components.contains_key("engine.transform3d@1")
                    })
                {
                    errors.push(Diagnostic::new(
                        "trail_target",
                        path(),
                        "Live trail target requires an existing Transform, including while dormant",
                    ));
                }
            }
        } else if entity.components.contains_key(TRAIL_STATE) {
            errors.push(Diagnostic::new(
                "trail_dependency",
                path(),
                "Trail state requires an emitter",
            ));
        }
    }
    if count > MAX_TRAIL_EMITTERS || capacity > u64::from(MAX_WORLD_TRAIL_POINTS) {
        errors.push(Diagnostic::new(
            "trail_capacity",
            "/entities",
            "At most 32 standalone trail emitters and 4096 combined reserved trail points",
        ));
    }
    errors
}

fn clock_delta(previous: (u64, u64, u64), current: (u64, u64, u64)) -> Result<(), String> {
    let world = current
        .0
        .checked_sub(previous.0)
        .ok_or("Trail world birth clock regressed")?;
    let elapsed = current
        .1
        .checked_sub(previous.1)
        .ok_or("Trail playing birth clock regressed")?;
    let emission = current
        .2
        .checked_sub(previous.2)
        .ok_or("Trail emission birth clock regressed")?;
    if emission > elapsed || elapsed > world {
        return Err("Trail clock deltas exceed available playing/world updates".into());
    }
    Ok(())
}
/// Shared model/runtime admission. Authoring must reject an incompatible saved
/// state before isolating an emitter; stripping state must not hide source drift.
/// The returned clocks are the last completed birth, or the admission origin.
fn validate_source_state(
    source: &TrailEmitter,
    state: &TrailState,
) -> Result<(u64, u64, u64), String> {
    validate_trail_emitter(source)?;
    validate_trail_state(state)?;
    if !trail_source_hash_matches(source, &state.source_hash)?
        || state.points.len() > source.capacity as usize
    {
        return Err("Trail source drift requires restart; history must fit source capacity".into());
    }
    let interval = u64::from(source.sample_interval_ticks);
    let attempts =
        state.emission_ticks / interval + u64::from(!state.emission_ticks.is_multiple_of(interval));
    if attempts != state.sample_attempts {
        return Err("Trail emission clock disagrees with sampling attempts".into());
    }
    // Trimming requires filling the pool once. Every later trim accompanies a
    // new record, so it cannot account for that initial capacity of births.
    if state.trimmed > 0
        && state
            .trimmed
            .checked_add(u64::from(source.capacity))
            .is_none_or(|minimum| minimum > state.recorded)
    {
        return Err(
            "Trail trimmed count requires more recorded births to fill source capacity".into(),
        );
    }
    if state.expired > 0 {
        // The Nth expired point has accepted serial at least N-1, and therefore
        // cannot be born before emitting tick (N-1)*interval. Playing tick one
        // is the earliest first birth; stops/pauses can only delay later births.
        let earliest_expiry = (state.expired - 1)
            .checked_mul(interval)
            .and_then(|birth| birth.checked_add(1))
            .and_then(|birth| birth.checked_add(u64::from(source.lifetime_ticks)))
            .ok_or("Trail expiry accounting overflow")?;
        if state.elapsed_ticks < earliest_expiry {
            return Err(
                "Trail expired count exceeds source lifetime and birth opportunities".into(),
            );
        }
    }
    let mut previous = (state.admitted_tick, 0, 0);
    for point in &state.points {
        let current = (
            point.born_tick + 1,
            point.born_elapsed_tick,
            point.born_emission_tick + 1,
        );
        clock_delta(previous, current)?;
        if point.born_emission_tick % interval != 0
            || u64::from(point.serial) > point.born_emission_tick / interval
            || state.elapsed_ticks - point.born_elapsed_tick >= u64::from(source.lifetime_ticks)
        {
            return Err("Trail sample ordinal, phase or retained lifetime is invalid".into());
        }
        previous = current;
    }
    if state.emission_ticks - previous.2 > state.elapsed_ticks - previous.1 {
        return Err("Trail remaining emission delta exceeds playing updates".into());
    }
    Ok(previous)
}
pub(super) fn validate_history(
    source: &TrailEmitter,
    state: &TrailState,
    tick: u64,
) -> Result<(), String> {
    let previous = validate_source_state(source, state)?;
    clock_delta(previous, (tick, state.elapsed_ticks, state.emission_ticks))
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    validate_population(world)?;
    if !world.has_component_type::<TrailEmitter>() && !world.has_component_type::<TrailState>() {
        return Ok(());
    }
    for (id, state) in world.iter::<TrailState>() {
        let source = world
            .get::<TrailEmitter>(id)
            .ok_or("Trail state has no emitter")?;
        validate_history(source, state, world.tick())?;
        let (owner, _) = frames(world, id, source)?;
        for point in &state.points {
            presentation::position(source, point, owner)?;
        }
    }
    // Newly authored/spawned sources also need frame admission before first sampling.
    for (id, source) in world.iter::<TrailEmitter>() {
        validate_trail_emitter(source)?;
        frames(world, id, source)?;
    }
    Ok(())
}

pub(super) fn frame_read(world: &engine_core::ReadWorld<'_>, id: &str) -> Result<Mat4, String> {
    if world.get::<Transform>(id)?.is_none() {
        return Err("Trail owner and sample target require Transform".into());
    }
    let matrix = world.world_matrix(id)?;
    let values = matrix.to_cols_array();
    if !bounded(&values, 100000.)
        || values[3] != 0.
        || values[7] != 0.
        || values[11] != 0.
        || values[15] != 1.
        || !matrix.determinant().is_finite()
        || matrix.determinant().abs() < 0.00000001
        || !matrix.inverse().is_finite()
    {
        return Err("Trail frames must be bounded, finite, affine and invertible".into());
    }
    Ok(matrix)
}

pub(super) fn frames_read(
    world: &engine_core::ReadWorld<'_>,
    id: &str,
    source: &TrailEmitter,
) -> Result<(Mat4, Mat4), String> {
    let owner = frame_read(world, id)?;
    let target = source
        .sample_target
        .as_deref()
        .map(|id| frame_read(world, id))
        .transpose()?
        .unwrap_or(owner);
    let sample = target.transform_point3(Vec3::from_array(source.sample_offset));
    if !bounded(&sample.to_array(), 10000000.) {
        return Err("Trail sample exceeds finite position bounds".into());
    }
    Ok((owner, target))
}

pub(super) fn validate_population_read(world: &engine_core::ReadWorld<'_>) -> Result<(), String> {
    if !world.has_component_type::<TrailEmitter>()
        && !world.has_component_type::<crate::ParticleEmitter>()
    {
        return Ok(());
    }
    let mut count = 0usize;
    let mut capacity: u64 = if world.has_component_type::<crate::ParticleEmitter>() {
        world
            .iter::<crate::ParticleEmitter>()?
            .map(|(_, emitter)| crate::particles::attached_trails::reserved(emitter))
            .sum()
    } else {
        0
    };
    if world.has_component_type::<TrailEmitter>() {
        for (_, emitter) in world.iter::<TrailEmitter>()? {
            count += 1;
            capacity += u64::from(emitter.capacity);
        }
    }
    if count > MAX_TRAIL_EMITTERS || capacity > u64::from(MAX_WORLD_TRAIL_POINTS) {
        return Err(
            "Trail world exceeds 32 standalone emitters or 4096 combined reserved trail points"
                .into(),
        );
    }
    Ok(())
}

pub(crate) fn validate_world_read(world: &engine_core::ReadWorld<'_>) -> Result<(), String> {
    validate_population_read(world)?;
    if !world.has_component_type::<TrailEmitter>() && !world.has_component_type::<TrailState>() {
        return Ok(());
    }
    for (id, state) in world.iter::<TrailState>()? {
        let source = world
            .get::<TrailEmitter>(id)?
            .ok_or("Trail state has no emitter")?;
        validate_history(source, state, world.tick())?;
        let (owner, _) = frames_read(world, id, source)?;
        for point in &state.points {
            presentation::position(source, point, owner)?;
        }
    }
    for (id, source) in world.iter::<TrailEmitter>()? {
        validate_trail_emitter(source)?;
        frames_read(world, id, source)?;
    }
    Ok(())
}
