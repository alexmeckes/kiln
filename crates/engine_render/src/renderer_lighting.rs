//! Bounded light extraction from the same composed presentation matrices as meshes.
use engine_core::{LightKind, RenderEntity};
use glam::Vec3;

pub(super) const MAX_LIGHTS: usize = 16;
pub(super) use crate::tiled_lighting::LocalLightUniform as LightUniform;

fn build_light_uniform(
    entity: &RenderEntity,
    light: &engine_core::RenderLight,
) -> Result<LightUniform, String> {
    light.validate()?;
    let matrix = super::transform::entity_matrix(entity);
    let position = matrix.transform_point3(Vec3::ZERO);
    // Point lights have no orientation: a collapsed unused basis must not
    // reject an otherwise finite world-space emitter position.
    let direction = if light.kind != LightKind::Point {
        matrix.transform_vector3(Vec3::NEG_Z).normalize_or_zero()
    } else {
        Vec3::NEG_Z
    };
    if !position.is_finite() || !direction.is_finite() || direction.length_squared() < 0.5 {
        return Err(format!(
            "Light {} has an invalid composed transform",
            entity.id
        ));
    }
    let (area_x, area_y) = area_axes(matrix, light.area_size, light.kind)?;
    Ok(LightUniform {
        position_range: position.extend(light.range).to_array(),
        color_intensity: [
            light.color[0],
            light.color[1],
            light.color[2],
            light.intensity,
        ],
        direction_outer: direction.extend(light.outer_cone.cos()).to_array(),
        area_x: area_x.extend(light.shadow_bias).to_array(),
        area_y: area_y.extend(light.shadow_normal_bias).to_array(),
        inner_kind: [
            light.inner_cone.cos(),
            match light.kind {
                LightKind::Point => 0.,
                LightKind::Spot => 1.,
                LightKind::Rect => 2.,
            },
            0.,
            0.,
        ],
    })
}

/// Extract enabled local lights and their local shadow atlas projections in a single pass.
pub(super) fn extract_with_local_plan(
    entities: &[RenderEntity],
) -> Result<
    (
        [LightUniform; MAX_LIGHTS],
        usize,
        super::local_shadows::Plan,
    ),
    String,
> {
    let mut lights = [LightUniform::default(); MAX_LIGHTS];
    let mut plan = super::local_shadows::Plan {
        projections: [glam::Mat4::IDENTITY.to_cols_array_2d(); super::local_shadows::MAX_FACES],
        faces: 0,
    };
    let mut count = 0;
    for entity in entities.iter().filter(|entity| entity.active) {
        let Some(light) = entity.light.as_ref().filter(|light| light.enabled) else {
            continue;
        };
        if count == MAX_LIGHTS {
            return Err("Renderer exceeds 16 enabled local lights".into());
        }
        lights[count] = build_light_uniform(entity, light)?;
        super::local_shadows::append_light_faces(entity, light, count, &mut lights, &mut plan)?;
        count += 1;
    }
    Ok((lights, count, plan))
}

/// Extract up to `max_lights` (capped at `MAX_TILED_LIGHTS = 256`) deterministic sorted
/// local lights and their bounded 12-face local shadow atlas plan for Tiled Forward+.
pub(super) fn extract_tiled_with_local_plan(
    entities: &[RenderEntity],
    max_lights: usize,
) -> Result<(Vec<LightUniform>, super::local_shadows::Plan), String> {
    let limit = max_lights.min(crate::tiled_lighting::MAX_TILED_LIGHTS);
    let mut active_lights: Vec<(&RenderEntity, &engine_core::RenderLight)> = Vec::new();
    for entity in entities.iter().filter(|entity| entity.active) {
        let Some(light) = entity.light.as_ref().filter(|light| light.enabled) else {
            continue;
        };
        if active_lights.len() == limit {
            return Err(format!("Renderer exceeds {limit} enabled local lights"));
        }
        active_lights.push((entity, light));
    }
    // Deterministic stable ordering by entity ID independent of input slice permutation.
    active_lights.sort_by(|a, b| a.0.id.cmp(&b.0.id));

    let mut lights = Vec::with_capacity(active_lights.len());
    let mut plan = super::local_shadows::Plan {
        projections: [glam::Mat4::IDENTITY.to_cols_array_2d(); super::local_shadows::MAX_FACES],
        faces: 0,
    };
    for (index, (entity, light)) in active_lights.into_iter().enumerate() {
        lights.push(build_light_uniform(entity, light)?);
        super::local_shadows::append_light_faces(entity, light, index, &mut lights, &mut plan)?;
    }
    Ok((lights, plan))
}

/// Extract up to `max_lights` (capped at `MAX_TILED_LIGHTS = 256`) deterministic sorted
/// point/spot/rect lights for Tiled Forward+ storage buffers.
#[cfg(test)]
pub(super) fn extract_tiled(
    entities: &[RenderEntity],
    max_lights: usize,
) -> Result<Vec<LightUniform>, String> {
    let limit = max_lights.min(crate::tiled_lighting::MAX_TILED_LIGHTS);
    let mut active_lights: Vec<(&RenderEntity, &engine_core::RenderLight)> = Vec::new();
    for entity in entities.iter().filter(|entity| entity.active) {
        let Some(light) = entity.light.as_ref().filter(|light| light.enabled) else {
            continue;
        };
        if active_lights.len() == limit {
            return Err(format!("Renderer exceeds {limit} enabled local lights"));
        }
        active_lights.push((entity, light));
    }
    active_lights.sort_by(|a, b| a.0.id.cmp(&b.0.id));

    let mut lights = Vec::with_capacity(active_lights.len());
    for (entity, light) in active_lights {
        lights.push(build_light_uniform(entity, light)?);
    }
    Ok(lights)
}

#[cfg(test)]
pub(super) fn extract(
    entities: &[RenderEntity],
) -> Result<([LightUniform; MAX_LIGHTS], usize), String> {
    let mut lights = [LightUniform::default(); MAX_LIGHTS];
    let mut count = 0;
    for entity in entities.iter().filter(|entity| entity.active) {
        let Some(light) = entity.light.as_ref().filter(|light| light.enabled) else {
            continue;
        };
        if count == MAX_LIGHTS {
            return Err("Renderer exceeds 16 enabled local lights".into());
        }
        lights[count] = build_light_uniform(entity, light)?;
        count += 1;
    }
    Ok((lights, count))
}

fn area_axes(matrix: glam::Mat4, size: [f32; 2], kind: LightKind) -> Result<(Vec3, Vec3), String> {
    if kind != LightKind::Rect {
        return Ok((Vec3::ZERO, Vec3::ZERO));
    }
    let x = matrix.transform_vector3(Vec3::X).normalize_or_zero();
    let y = matrix.transform_vector3(Vec3::Y).normalize_or_zero();
    let z = matrix.transform_vector3(Vec3::Z).normalize_or_zero();
    if !x.is_finite()
        || !y.is_finite()
        || !z.is_finite()
        || x.length_squared() < 0.5
        || y.length_squared() < 0.5
        || z.length_squared() < 0.5
        || x.dot(y).abs() > 0.0001
        || x.cross(y).dot(z) < 0.9999
    {
        return Err("Rect lights require a nonsheared positive composed basis".into());
    }
    // Two-point Gauss quadrature on each rectangular axis, constant area average.
    let factor = 0.5 / 3_f32.sqrt();
    Ok((x * size[0] * factor, y * size[1] * factor))
}
pub(super) fn area_sample(light: &LightUniform, sample: usize) -> Vec3 {
    Vec3::from_slice(&light.position_range)
        + Vec3::from_slice(&light.area_x) * if sample & 1 == 0 { -1. } else { 1. }
        + Vec3::from_slice(&light.area_y) * if sample & 2 == 0 { -1. } else { 1. }
}
