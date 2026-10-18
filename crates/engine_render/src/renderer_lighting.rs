//! Bounded light extraction from the same composed presentation matrices as meshes.
use engine_core::{LightKind, RenderEntity};
use glam::Vec3;

pub(super) const MAX_LIGHTS: usize = 16;

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[cfg_attr(
    any(target_arch = "wasm32", feature = "native"),
    derive(bytemuck::Pod, bytemuck::Zeroable)
)]
pub(super) struct LightUniform {
    pub position_range: [f32; 4],
    pub color_intensity: [f32; 4],
    pub direction_outer: [f32; 4],
    pub inner_kind: [f32; 4],
    pub area_x: [f32; 4],
    pub area_y: [f32; 4],
}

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
        lights[count] = LightUniform {
            position_range: position.extend(light.range).to_array(),
            color_intensity: [
                light.color[0],
                light.color[1],
                light.color[2],
                light.intensity,
            ],
            direction_outer: direction.extend(light.outer_cone.cos()).to_array(),
            area_x: area_axis(matrix, Vec3::X, light.area_size[0], light.kind)?
                .extend(0.)
                .to_array(),
            area_y: area_axis(matrix, Vec3::Y, light.area_size[1], light.kind)?
                .extend(0.)
                .to_array(),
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
        };
        count += 1;
    }
    Ok((lights, count))
}

fn area_axis(matrix: glam::Mat4, axis: Vec3, size: f32, kind: LightKind) -> Result<Vec3, String> {
    if kind != LightKind::Rect {
        return Ok(Vec3::ZERO);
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
    Ok(matrix.transform_vector3(axis).normalize() * size * (0.5 / 3_f32.sqrt()))
}
pub(super) fn area_sample(light: &LightUniform, sample: usize) -> Vec3 {
    Vec3::from_slice(&light.position_range)
        + Vec3::from_slice(&light.area_x) * if sample & 1 == 0 { -1. } else { 1. }
        + Vec3::from_slice(&light.area_y) * if sample & 2 == 0 { -1. } else { 1. }
}
