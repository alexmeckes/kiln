//! Bounded triangle clipping in projector space, independent of any runtime.
use super::{camera::Camera, particles::ParticleQuad, sprites, transform};
use engine_core::RenderEntity;
use glam::{Mat4, Vec3};
pub(super) const MAX_INPUT: usize = 131072;
pub(super) const MAX_OUTPUT: usize = 8192;
#[path = "renderer_decal_clip.rs"]
mod clip;
pub(super) use clip::Scratch;

/// Conservative world-space AABB of a decal's oriented projector box (including surface offset).
/// Returns `None` on missing decal or non-finite transform/size/offset so callers never cull it.
pub(super) fn world_aabb(entity: &RenderEntity) -> Option<(Vec3, Vec3)> {
    let source = entity.decal.as_ref()?;
    let frame = transform::entity_matrix(entity);
    if !frame.is_finite() || !source.offset.is_finite() {
        return None;
    }
    let size = Vec3::from_array(source.size);
    if !size.is_finite() {
        return None;
    }
    let half = size.abs() * 0.5;
    let direction = frame.z_axis.truncate().normalize_or_zero();
    let offset_vec = direction * source.offset;
    if !offset_vec.is_finite() {
        return None;
    }
    let center = frame.w_axis.truncate() + offset_vec;
    let extent = frame.x_axis.truncate().abs() * half.x
        + frame.y_axis.truncate().abs() * half.y
        + frame.z_axis.truncate().abs() * half.z;
    if !center.is_finite() || !extent.is_finite() {
        return None;
    }
    Some((center - extent, center + extent))
}

/// Conservative frustum visibility test for a 3D decal projector box.
/// Returns `true` whenever `frustum` is `None` or bounds are non-finite.
pub(super) fn is_visible(
    entity: &RenderEntity,
    frustum: Option<&super::gpu_bounds::FrustumPlanes>,
) -> bool {
    let Some(frustum) = frustum else {
        return true;
    };
    let Some((min, max)) = world_aabb(entity) else {
        return true;
    };
    frustum.intersects_aabb(min, max)
}
pub(super) fn project_into<'a>(
    entity: &'a RenderEntity,
    triangles: &[[Vec3; 3]],
    camera: &Camera,
    scratch: &mut Scratch,
    output: &mut Vec<ParticleQuad<'a>>,
) -> Result<usize, String> {
    let source = entity.decal.as_ref().ok_or("Missing decal source")?;
    source.validate()?;
    if triangles.len() > MAX_INPUT {
        return Err("Decal input triangle budget exceeded".into());
    }
    let frame = transform::entity_matrix(entity);
    let inverse = frame.inverse();
    if !frame.is_finite() || !inverse.is_finite() || frame.determinant().abs() < 1e-8 {
        return Err("Decal projector needs a finite invertible transform".into());
    }
    let direction = frame.z_axis.truncate().normalize();
    let size = Vec3::from_array(source.size);
    let half = size * 0.5;
    let neg_half = -half;
    let eye = camera.eye();
    let forward = (camera.target - eye).normalize();
    let offset_vec = direction * source.offset;
    let mut emitted = 0usize;
    for triangle in triangles {
        if triangle
            .iter()
            .any(|p| !p.is_finite() || p.abs().max_element() > 10000000.)
        {
            return Err("Decal receiver geometry exceeds finite bounds".into());
        }
        let normal = (triangle[1] - triangle[0])
            .cross(triangle[2] - triangle[0])
            .normalize_or_zero();
        if normal == Vec3::ZERO || normal.dot(direction) < source.normal_cos {
            continue;
        }
        let local = [
            inverse.transform_point3(triangle[0]),
            inverse.transform_point3(triangle[1]),
            inverse.transform_point3(triangle[2]),
        ];
        let min = local[0].min(local[1]).min(local[2]);
        let max = local[0].max(local[1]).max(local[2]);
        if min.cmpgt(half).any() || max.cmplt(neg_half).any() {
            continue;
        }
        let polygon = scratch.clip(local, half);
        for index in 1..polygon.len().saturating_sub(1) {
            if emitted >= MAX_OUTPUT {
                return Err("Decal output exceeds 8192 triangles".into());
            }
            let points = [polygon[0], polygon[index], polygon[index + 1]];
            let uv = points.map(|p| [p.x / size.x + 0.5, 0.5 - p.y / size.y]);
            let world = points.map(|p| frame.transform_point3(p) + offset_vec);
            let x = world[1] - world[0];
            let y = world[2] - world[0];
            if x.cross(y).length_squared() < 1e-16 {
                continue;
            }
            let model = Mat4::from_cols(
                x.extend(0.),
                y.extend(0.),
                normal.extend(0.),
                world[0].extend(1.),
            );
            let center = (world[0] + world[1] + world[2]) / 3.;
            output.push(ParticleQuad {
                depth: (center - eye).dot(forward),
                quad: sprites::Quad {
                    entity: &entity.id,
                    texture: Some(&source.texture),
                    surface: None,
                    normal_texture: None,
                    emissive_texture: None,
                    receiver_material: sprites::SpriteReceiverMaterial::default(),
                    additive: false,
                    linear: true,
                    layer: 0,
                    depth: center.z,
                    index: emitted,
                    instance: sprites::Instance {
                        model: model.to_cols_array_2d(),
                        uv_rect: [0., 0., 1., 1.],
                        tint: source.color,
                        lighting: [0.; 4],
                        triangle_uv01: [uv[0][0], uv[0][1], uv[1][0], uv[1][1]],
                        triangle_uv2: [uv[2][0], uv[2][1], 1., 0.],
                        pixel: [0.; 4],
                    },
                },
            });
            emitted += 1;
        }
    }
    Ok(emitted)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipping_preserves_box_bounds_and_surface_intersections() {
        let mut scratch = Scratch::default();
        let clipped = scratch.clip(
            [
                Vec3::new(-2., -2., 0.2),
                Vec3::new(2., -2., 0.2),
                Vec3::new(0., 2., 0.2),
            ],
            Vec3::splat(0.5),
        );
        assert!(clipped.len() >= 4);
        for p in clipped {
            assert!(p.abs().max_element() <= 0.500001);
            assert!((p.z - 0.2).abs() < 1e-6);
        }
        assert!(
            scratch
                .clip(
                    [Vec3::splat(2.), Vec3::splat(3.), Vec3::new(3., 2., 2.)],
                    Vec3::splat(0.5)
                )
                .is_empty()
        );
    }

    #[test]
    fn aabb_early_reject_matches_full_clip_and_appends_directly() {
        let mut entity: RenderEntity = serde_json::from_value(serde_json::json!({
            "id": "decal-1",
            "label": "Decal",
            "kind": "none",
            "translation": [0, 0, 0],
            "rotation": [0, 0, 0, 1],
            "scale": [1, 1, 1],
            "color": [1, 1, 1],
            "role": "object",
            "active": true
        }))
        .unwrap();
        entity.decal = Some(Box::new(engine_model::DecalDefinition {
            receiver: "64000000-0000-4000-8000-000000000001".into(),
            texture: "a".repeat(64),
            size: [1., 1., 1.],
            offset: 0.01,
            color: [1., 1., 1., 1.],
            normal_cos: 0.5,
        }));
        let triangles = [
            // Completely outside +X: rejected by AABB before clip.
            [
                Vec3::new(2., -0.2, 0.),
                Vec3::new(3., -0.2, 0.),
                Vec3::new(2.5, 0.2, 0.),
            ],
            // Completely outside -Z: rejected by AABB before clip.
            [
                Vec3::new(-0.2, -0.2, -2.),
                Vec3::new(0.2, -0.2, -2.),
                Vec3::new(0., 0.2, -2.),
            ],
            // Intersects projector box with +Z normal: clipped and emitted.
            [
                Vec3::new(-2., -2., 0.1),
                Vec3::new(2., -2., 0.1),
                Vec3::new(0., 2., 0.1),
            ],
        ];
        let camera = Camera::default();
        let mut scratch = Scratch::default();
        let mut output = Vec::new();
        let emitted =
            project_into(&entity, &triangles, &camera, &mut scratch, &mut output).unwrap();
        assert_eq!(emitted, output.len());
        assert!(emitted >= 2);
        for (i, quad) in output.iter().enumerate() {
            assert_eq!(quad.quad.index, i);
        }
    }
}
