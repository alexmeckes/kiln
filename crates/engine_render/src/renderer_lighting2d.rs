//! Bounded flat lighting extraction. Shared by every camera and both GPU backends.
use engine_core::RenderEntity;
use engine_model::{MAX_LIGHTS2D, MAX_OCCLUDER_EDGES2D, MAX_OCCLUDERS2D};
use glam::Vec3;

#[repr(C)]
#[derive(Clone, Copy, Default)]
#[cfg_attr(
    any(target_arch = "wasm32", feature = "native"),
    derive(bytemuck::Pod, bytemuck::Zeroable)
)]
pub(super) struct LightUniform {
    pub position_radius: [f32; 4],
    pub color_intensity: [f32; 4],
    pub masks_layers: [f32; 4],
    pub shape: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
#[cfg_attr(
    any(target_arch = "wasm32", feature = "native"),
    derive(bytemuck::Pod, bytemuck::Zeroable)
)]
pub(super) struct EdgeUniform {
    pub endpoints: [f32; 4],
    pub mask: [u32; 4],
}
#[repr(C)]
#[derive(Clone, Copy)]
#[cfg_attr(
    any(target_arch = "wasm32", feature = "native"),
    derive(bytemuck::Pod, bytemuck::Zeroable)
)]
pub(super) struct Uniforms {
    pub ambient_count: [f32; 4],
    pub counts: [u32; 4],
    pub lights: [LightUniform; MAX_LIGHTS2D],
    pub edges: [EdgeUniform; MAX_OCCLUDER_EDGES2D],
}
impl Default for Uniforms {
    fn default() -> Self {
        Self {
            ambient_count: [0.1, 0.1, 0.1, 0.],
            counts: [0; 4],
            lights: [LightUniform::default(); MAX_LIGHTS2D],
            edges: [EdgeUniform::default(); MAX_OCCLUDER_EDGES2D],
        }
    }
}

/// Fast-path extraction: returns `Ok(None)` without zero-initializing the 20+ KiB
/// `Uniforms` struct when no active entity carries 2D lighting, occluder, receiver,
/// or environment components.
pub(super) fn extract_if_active(entities: &[RenderEntity]) -> Result<Option<Uniforms>, String> {
    let any_active = entities.iter().any(|entity| {
        entity.active
            && (entity.light2d_environment.is_some()
                || entity.light2d.is_some()
                || entity.light2d_occluder.is_some()
                || entity.light2d_receiver.is_some())
    });
    if !any_active {
        return Ok(None);
    }
    extract(entities).map(Some)
}

pub(super) fn extract(entities: &[RenderEntity]) -> Result<Uniforms, String> {
    let mut result = Uniforms::default();
    let (mut lights, mut edges, mut occluders, mut environments) = (0, 0, 0, 0);
    for entity in entities.iter().filter(|entity| entity.active) {
        if let Some(environment) = &entity.light2d_environment {
            environment.validate()?;
            environments += 1;
            if environments > 1 {
                return Err("Renderer permits one active 2D lighting environment".into());
            }
            result.ambient_count[..3].copy_from_slice(&environment.ambient);
        }
        if entity.light2d.is_none()
            && entity.light2d_occluder.is_none()
            && entity.light2d_receiver.is_none()
        {
            continue;
        }
        let matrix = super::transform::entity_matrix(entity);
        engine_model::validate_lighting2d_matrix(matrix.to_cols_array_2d())?;
        if let Some(receiver) = &entity.light2d_receiver {
            receiver.validate()?;
        }
        if entity.light2d_receiver.is_some() && entity.sprite.is_none() && entity.tilemap.is_none()
        {
            return Err(format!(
                "2D receiver {} needs a sprite or tilemap",
                entity.id
            ));
        }
        if let Some(light) = &entity.light2d {
            light.validate()?;
            if light.enabled {
                if lights == MAX_LIGHTS2D {
                    return Err(format!("Renderer exceeds {MAX_LIGHTS2D} active 2D lights"));
                }
                let p = matrix.transform_point3(Vec3::ZERO);
                result.lights[lights] = LightUniform {
                    position_radius: [p.x, p.y, light.radius, 0.],
                    shape: [light.height, light.soft_radius, 0., 0.],
                    color_intensity: [
                        light.color[0],
                        light.color[1],
                        light.color[2],
                        light.intensity,
                    ],
                    masks_layers: [
                        light.receiver_mask as f32,
                        light.shadow_mask as f32,
                        light.min_layer as f32,
                        light.max_layer as f32,
                    ],
                };
                lights += 1;
            }
        }
        if let Some(occluder) = &entity.light2d_occluder {
            occluder.validate()?;
            if !occluder.enabled {
                continue;
            }
            occluders += 1;
            if occluders > MAX_OCCLUDERS2D || edges + occluder.vertices.len() > MAX_OCCLUDER_EDGES2D
            {
                return Err(format!(
                    "Renderer exceeds {MAX_OCCLUDERS2D} 2D occluders or {MAX_OCCLUDER_EDGES2D} polygon edges"
                ));
            }
            let points =
                engine_model::lighting2d_occluder_vertices(occluder, matrix.to_cols_array_2d())?;
            for (a, b) in points
                .iter()
                .zip(points.iter().cycle().skip(1))
                .take(points.len())
            {
                result.edges[edges] = EdgeUniform {
                    endpoints: [a[0], a[1], b[0], b[1]],
                    mask: [occluder.mask as u32, 0, 0, 0],
                };
                edges += 1;
            }
        }
    }
    result.ambient_count[3] = lights as f32;
    result.counts = [edges as u32, occluders as u32, 0, 0];
    Ok(result)
}
