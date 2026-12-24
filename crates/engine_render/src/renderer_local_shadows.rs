//! Bounded local shadow atlas planning. Allocation follows presentation order;
//! authored capacity errors are repeated at the renderer boundary for raw hosts.
use super::{lighting, transform};
use engine_core::{LightKind, RenderEntity};
use glam::{Mat4, Vec3};
pub(super) const MAX_FACES: usize = 12;
pub(super) const ATLAS_COLUMNS: u32 = 4;
#[derive(Clone)]
pub(super) struct Plan {
    pub projections: [[[f32; 4]; 4]; MAX_FACES],
    pub faces: usize,
}
#[cfg(test)]
pub(super) fn plan(
    entities: &[RenderEntity],
    lights: &mut [lighting::LightUniform; lighting::MAX_LIGHTS],
) -> Result<Plan, String> {
    let mut plan = Plan {
        projections: [Mat4::IDENTITY.to_cols_array_2d(); MAX_FACES],
        faces: 0,
    };
    let mut index = 0;
    for entity in entities.iter().filter(|entity| entity.active) {
        let Some(light) = entity.light.as_ref().filter(|light| light.enabled) else {
            continue;
        };
        if index >= lighting::MAX_LIGHTS {
            return Err("Local light capacity exceeded".into());
        }
        append_light_faces(entity, light, index, lights, &mut plan)?;
        index += 1;
    }
    Ok(plan)
}

/// Append local shadow atlas projections for one already-validated active light entity.
pub(super) fn append_light_faces(
    entity: &RenderEntity,
    light: &engine_core::RenderLight,
    index: usize,
    lights: &mut [lighting::LightUniform; lighting::MAX_LIGHTS],
    plan: &mut Plan,
) -> Result<(), String> {
    if !light.cast_shadows {
        return Ok(());
    }
    light.validate()?;
    let count = match light.kind {
        LightKind::Point => 6,
        LightKind::Spot => 1,
        LightKind::Rect => 4,
    };
    if plan.faces + count > MAX_FACES {
        return Err("Local shadow atlas exceeds twelve faces (point=6, spot=1, rect=4)".into());
    }
    lights[index].inner_kind[2] = (plan.faces + 1) as f32;
    lights[index].inner_kind[3] = count as f32;
    let matrix = transform::entity_matrix(entity);
    let position = matrix.transform_point3(Vec3::ZERO);
    let near = (light.range * 0.001).max(0.0001);
    for face in 0..count {
        let position = if light.kind == LightKind::Rect {
            lighting::area_sample(&lights[index], face)
        } else {
            position
        };
        let (direction, up, angle) = if light.kind == LightKind::Point {
            let (direction, up) = cube_face(face);
            (direction, up, std::f32::consts::FRAC_PI_2)
        } else {
            let direction = matrix.transform_vector3(Vec3::NEG_Z).normalize();
            let up = if direction.y.abs() > 0.98 {
                Vec3::Z
            } else {
                Vec3::Y
            };
            (
                direction,
                up,
                if light.kind == LightKind::Rect {
                    3.10
                } else {
                    light.outer_cone * 2.
                },
            )
        };
        plan.projections[plan.faces + face] = (Mat4::perspective_rh(angle, 1., near, light.range)
            * Mat4::look_at_rh(position, position + direction, up))
        .to_cols_array_2d();
    }
    plan.faces += count;
    Ok(())
}
pub(super) fn cube_face(face: usize) -> (Vec3, Vec3) {
    match face {
        0 => (Vec3::X, Vec3::NEG_Y),
        1 => (Vec3::NEG_X, Vec3::NEG_Y),
        2 => (Vec3::Y, Vec3::Z),
        3 => (Vec3::NEG_Y, Vec3::NEG_Z),
        4 => (Vec3::Z, Vec3::NEG_Y),
        _ => (Vec3::NEG_Z, Vec3::NEG_Y),
    }
}
