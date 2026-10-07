//! Bounded light extraction from the same composed presentation matrices as meshes.
use engine_runtime::{LightKind, RenderEntity};
use glam::Vec3;

pub(super) const MAX_LIGHTS: usize = 16;

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[cfg_attr(target_arch = "wasm32", derive(bytemuck::Pod, bytemuck::Zeroable))]
pub(super) struct LightUniform {
    pub position_range: [f32; 4],
    pub color_intensity: [f32; 4],
    pub direction_outer: [f32; 4],
    pub inner_kind: [f32; 4],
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
            return Err("Renderer exceeds 16 enabled point/spot lights".into());
        }
        let matrix = super::transform::entity_matrix(entity);
        let position = matrix.transform_point3(Vec3::ZERO);
        // Point lights have no orientation: a collapsed unused basis must not
        // reject an otherwise finite world-space emitter position.
        let direction = if light.kind == LightKind::Spot {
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
            inner_kind: [
                light.inner_cone.cos(),
                if light.kind == LightKind::Spot {
                    1.
                } else {
                    0.
                },
                0.,
                0.,
            ],
        };
        count += 1;
    }
    Ok((lights, count))
}
