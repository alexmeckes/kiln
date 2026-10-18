//! Bounded triangle clipping in projector space, independent of any runtime.
use super::{camera::Camera, particles::ParticleQuad, sprites, transform};
use engine_core::RenderEntity;
use glam::{Mat4, Vec3};
pub(super) const MAX_INPUT: usize = 131072;
pub(super) const MAX_OUTPUT: usize = 8192;
/// Sutherland-Hodgman against six box planes. Convex triangle input yields at most nine vertices.
fn clip(mut polygon: Vec<Vec3>, half: Vec3) -> Vec<Vec3> {
    for axis in 0..3 {
        for sign in [-1., 1.] {
            let input = std::mem::take(&mut polygon);
            if input.is_empty() {
                return polygon;
            }
            let mut previous = *input.last().unwrap();
            let mut a = half[axis] - sign * previous[axis];
            for current in input {
                let b = half[axis] - sign * current[axis];
                if (a >= 0.) != (b >= 0.) {
                    polygon.push(previous + (current - previous) * (a / (a - b)));
                }
                if b >= 0. {
                    polygon.push(current);
                }
                previous = current;
                a = b;
            }
        }
    }
    polygon
}
pub(super) fn project<'a>(
    entity: &'a RenderEntity,
    triangles: &[[Vec3; 3]],
    camera: &Camera,
) -> Result<Vec<ParticleQuad<'a>>, String> {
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
    let forward = (camera.target - camera.eye()).normalize();
    let mut output = Vec::new();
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
        let polygon = clip(triangle.map(|p| inverse.transform_point3(p)).to_vec(), half);
        for index in 1..polygon.len().saturating_sub(1) {
            if output.len() >= MAX_OUTPUT {
                return Err("Decal output exceeds 8192 triangles".into());
            }
            let points = [polygon[0], polygon[index], polygon[index + 1]];
            let uv = points.map(|p| [p.x / size.x + 0.5, 0.5 - p.y / size.y]);
            let world = points.map(|p| frame.transform_point3(p) + direction * source.offset);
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
                depth: (center - camera.eye()).dot(forward),
                quad: sprites::Quad {
                    entity: &entity.id,
                    texture: Some(&source.texture),
                    surface: None,
                    normal_texture: None,
                    additive: false,
                    linear: true,
                    layer: 0,
                    depth: center.z,
                    index: output.len(),
                    instance: sprites::Instance {
                        model: model.to_cols_array_2d(),
                        uv_rect: [0., 0., 1., 1.],
                        tint: source.color,
                        lighting: [0.; 4],
                        triangle_uv01: [uv[0][0], uv[0][1], uv[1][0], uv[1][1]],
                        triangle_uv2: [uv[2][0], uv[2][1], 1., 0.],
                    },
                },
            });
        }
    }
    Ok(output)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipping_preserves_box_bounds_and_surface_intersections() {
        let clipped = clip(
            vec![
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
            clip(
                vec![Vec3::splat(2.), Vec3::splat(3.), Vec3::new(3., 2., 2.)],
                Vec3::splat(0.5)
            )
            .is_empty()
        );
    }
}
