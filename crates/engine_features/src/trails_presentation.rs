use super::*;
use engine_core::EngineWorld;
use glam::{Mat4, Vec3};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TrailInspection {
    pub emitter: String,
    pub source_hash: String,
    pub generation: u32,
    pub admitted_tick: u64,
    pub sample_target: Option<String>,
    pub texture: Option<String>,
    pub playing: bool,
    pub emitting: bool,
    pub break_pending: bool,
    pub live_points: u32,
    /// Retained connected groups, including single points with no triangles.
    pub live_strips: u32,
    pub elapsed_ticks: u64,
    pub emission_ticks: u64,
    pub sample_attempts: u64,
    pub recorded: u64,
    pub skipped: u64,
    pub expired: u64,
    pub trimmed: u64,
}
pub fn inspect_trails(world: &EngineWorld) -> Result<Vec<TrailInspection>, String> {
    validate_world(world)?;
    if !world.has_component_type::<TrailState>() {
        return Ok(Vec::new());
    }
    Ok(world
        .iter::<TrailState>()
        .map(|(id, state)| {
            let source = world.get::<TrailEmitter>(id).unwrap();
            let live_strips = u32::from(!state.points.is_empty())
                + state
                    .points
                    .windows(2)
                    .filter(|pair| pair[0].strip_serial != pair[1].strip_serial)
                    .count() as u32;
            TrailInspection {
                source_hash: state.source_hash.clone(),
                generation: state.generation,
                admitted_tick: state.admitted_tick,
                sample_target: source.sample_target.clone(),
                texture: source.texture.clone(),
                live_strips,
                emitter: id.to_owned(),
                playing: state.playing,
                emitting: state.emitting,
                break_pending: state.break_pending,
                live_points: state.points.len() as u32,
                elapsed_ticks: state.elapsed_ticks,
                emission_ticks: state.emission_ticks,
                sample_attempts: state.sample_attempts,
                recorded: state.recorded,
                skipped: state.skipped,
                expired: state.expired,
                trimmed: state.trimmed,
            }
        })
        .collect())
}
/// Include dormant dependencies; visibility and current point count do not own assets.
pub fn trail_texture_ids(world: &EngineWorld) -> Vec<String> {
    if !world.has_component_type::<TrailEmitter>()
        && !world.has_component_type::<crate::ParticleEmitter>()
    {
        return Vec::new();
    }
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    if world.has_component_type::<TrailEmitter>() {
        for (_, emitter) in world.iter::<TrailEmitter>() {
            if let Some(texture) = &emitter.texture {
                ids.insert(texture.as_str());
            }
        }
    }
    if world.has_component_type::<crate::ParticleEmitter>() {
        for (_, emitter) in world.iter::<crate::ParticleEmitter>() {
            if let Some(texture) = emitter.trail.as_ref().and_then(|s| s.texture.as_ref()) {
                ids.insert(texture.as_str());
            }
        }
    }
    ids.into_iter().map(str::to_owned).collect()
}
pub(super) fn position(
    source: &TrailEmitter,
    point: &TrailPoint,
    owner: Mat4,
) -> Result<Vec3, String> {
    let position = Vec3::from_array(point.position);
    let position = match source.space {
        TrailSpace::World => position,
        TrailSpace::Local => owner.transform_point3(position),
    };
    if !validation::bounded(&position.to_array(), 10000000.) {
        return Err("Trail position exceeds finite presentation bounds".into());
    }
    Ok(position)
}
/// Immutable, camera-independent projection in stable emitter/strip/point order.
pub fn extract_trails(world: &EngineWorld) -> Result<Vec<TrailRenderStrip>, String> {
    if !world.has_component_type::<TrailEmitter>()
        && !world.has_component_type::<TrailState>()
        && !world.has_component_type::<crate::ParticleEmitter>()
    {
        return Ok(Vec::new());
    }
    validate_world(world)?;
    let mut output = Vec::new();
    if world.has_component_type::<TrailEmitter>() {
        for (id, source) in world.iter::<TrailEmitter>() {
            let Some(state) = world.get::<TrailState>(id) else {
                continue;
            };
            let owner = world.world_matrix(id)?;
            let mut cursor = 0;
            while cursor < state.points.len() {
                let strip_serial = state.points[cursor].strip_serial;
                let mut points: Vec<TrailRenderPoint> = Vec::new();
                let mut length = 0.;
                while cursor < state.points.len()
                    && state.points[cursor].strip_serial == strip_serial
                {
                    let point = &state.points[cursor];
                    cursor += 1;
                    let world_position = position(source, point, owner)?;
                    if let Some(last) = points.last() {
                        let distance = world_position.distance(Vec3::from_array(last.position));
                        if distance == 0. {
                            continue;
                        }
                        length += distance;
                    }
                    let phase = (state.elapsed_ticks - point.born_elapsed_tick) as f32
                        / source.lifetime_ticks as f32;
                    points.push(TrailRenderPoint {
                        serial: point.serial,
                        position: world_position.to_array(),
                        width: width_at(&source.width, phase),
                        color: color_at(&source.color, phase),
                        u: length,
                    });
                }
                if points.len() < 2 {
                    continue;
                }
                for point in &mut points {
                    point.u /= length;
                }
                output.push(TrailRenderStrip {
                    emitter: id.to_owned(),
                    strip_serial,
                    particle_serial: None,
                    dimension: source.dimension,
                    texture: source.texture.clone(),
                    soft_distance: source.soft_distance,
                    blend: source.blend,
                    layer: source.layer,
                    points,
                });
            }
        }
    }
    if world.has_component_type::<crate::ParticleEmitter>() {
        output.extend(crate::particles::attached_trails::extract(world)?);
    }
    Ok(output)
}
pub(crate) fn width_at(keys: &[TrailWidthKey], phase: f32) -> f32 {
    let next = keys
        .iter()
        .position(|key| key.time >= phase)
        .unwrap_or(keys.len() - 1)
        .max(1);
    let (a, b) = (&keys[next - 1], &keys[next]);
    let blend = ((phase - a.time) / (b.time - a.time)).clamp(0., 1.);
    a.value + (b.value - a.value) * blend
}
pub(crate) fn color_at(keys: &[TrailColorKey], phase: f32) -> [f32; 4] {
    let next = keys
        .iter()
        .position(|key| key.time >= phase)
        .unwrap_or(keys.len() - 1)
        .max(1);
    let (a, b) = (&keys[next - 1], &keys[next]);
    let blend = ((phase - a.time) / (b.time - a.time)).clamp(0., 1.);
    std::array::from_fn(|i| a.value[i] + (b.value[i] - a.value[i]) * blend)
}
