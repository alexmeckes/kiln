//! Presentation-only orthographic camera quantization. Always derive from the
//! unsnapped camera so repeated draws cannot accumulate rounding error.
use super::camera::Camera;
use glam::Vec3;
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct Receipt {
    enabled: bool,
    applied: bool,
    reason: &'static str,
    world_step: Option<f32>,
    offset: [f32; 3],
}

pub(super) fn resolve(camera: &Camera, height: u32, enabled: bool) -> (Camera, Receipt) {
    let mut effective = *camera;
    let reason = if !enabled {
        "disabled"
    } else if camera.perspective {
        "unsupported_projection"
    } else {
        "orthographic"
    };
    let applied = enabled && !camera.perspective;
    let step = camera.ortho_height / height.max(1) as f32;
    let mut offset = Vec3::ZERO;
    if applied {
        let forward = (camera.target - camera.eye()).normalize();
        let right = forward.cross(Vec3::Y).normalize();
        let up = right.cross(forward).normalize();
        // World-origin anchored view-plane grid. Camera depth is untouched;
        // rotations and zoom intentionally establish a different grid.
        let x = camera.target.dot(right);
        let y = camera.target.dot(up);
        offset = right * ((x / step).round() * step - x) + up * ((y / step).round() * step - y);
        effective.target += offset;
    }
    (
        effective,
        Receipt {
            enabled,
            applied,
            reason,
            world_step: applied.then_some(step),
            offset: offset.to_array(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;
    #[test]
    fn snapping_is_derived_and_motion_projection_and_rays_agree() {
        let mut source = Camera {
            perspective: false,
            yaw: 0.,
            pitch: 0.,
            target: Vec3::new(0.02, -0.02, 0.),
            ortho_height: 4.,
            ..Camera::default()
        };
        let original = source.json();
        let (effective, receipt) = resolve(&source, 48, true);
        assert!(receipt.applied);
        assert_eq!(effective.target, Vec3::ZERO);
        assert_eq!(source.json(), original);
        assert_eq!(
            effective.matrix(1.),
            resolve(&source, 48, true).0.matrix(1.)
        );
        let stationary = Vec3::ZERO;
        source.target.x = 0.09;
        let (moved, _) = resolve(&source, 48, true);
        let before = effective.matrix(1.).project_point3(stationary);
        let after = moved.matrix(1.).project_point3(stationary);
        assert!(((after.x - before.x) * 24. + 1.).abs() < 0.0001);
        let object = Vec3::new(0.25, 0.125, 0.);
        let projection = moved.matrix(1.).project_point3(object);
        let (origin, direction) = moved.ray(1., projection.x * 0.5 + 0.5, 0.5 - projection.y * 0.5);
        let hit = origin + direction * ((object.z - origin.z) / direction.z);
        assert!(hit.distance(object) < 0.0001);
        let object_after = moved
            .matrix(1.)
            .project_point3(object + Vec3::X * (4. / 48.));
        assert!(((object_after.x - projection.x) * 24. - 1.).abs() < 0.0001);
        // Resize changes the device lattice, not the source camera.
        let resized = resolve(&source, 96, true).0;
        assert!((resized.target.x - 0.083333336).abs() < 0.00001);
        assert_eq!(source.target.x, 0.09);
    }
    #[test]
    fn rotated_grid_preserves_depth_and_default_and_perspective_are_exact() {
        let source = Camera {
            perspective: false,
            target: Vec3::new(0.21, -0.17, 0.13),
            ortho_height: 4.,
            ..Camera::default()
        };
        assert_eq!(resolve(&source, 60, false).0.matrix(1.), source.matrix(1.));
        let (effective, _) = resolve(&source, 60, true);
        let forward = (source.target - source.eye()).normalize();
        assert!((effective.target - source.target).dot(forward).abs() < 0.00001);
        assert!(effective.target.distance(source.target) <= 4. / 60. * 0.708);
        let perspective = Camera {
            perspective: true,
            ..source
        };
        let (unchanged, receipt) = resolve(&perspective, 60, true);
        assert!(!receipt.applied);
        assert_eq!(receipt.reason, "unsupported_projection");
        assert_eq!(unchanged.json(), perspective.json());
    }
}
