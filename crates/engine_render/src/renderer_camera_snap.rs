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

/// Compensation must use the actual representable camera displacement. At
/// large world coordinates a float ULP can exceed an internal texel: preserving
/// the source camera is safer than sampling beyond the admitted guard band.
pub(super) fn resolve_presentation(
    camera: &Camera,
    height: u32,
    snap: bool,
    compensate: bool,
) -> (Camera, Receipt) {
    let (effective, mut receipt) = resolve(camera, height, snap);
    if !compensate || !receipt.applied {
        return (effective, receipt);
    }
    let step = camera.ortho_height / height.max(1) as f32;
    let forward = (camera.target - camera.eye()).normalize();
    let right = forward.cross(Vec3::Y).normalize();
    let up = right.cross(forward).normalize();
    let actual = effective.target - camera.target;
    let residual = [-actual.dot(right) / step, actual.dot(up) / step];
    let depth_drift = actual.dot(forward) / step;
    if !depth_drift.is_finite()
        || depth_drift.abs() > 0.0001
        || residual.iter().any(|v| !v.is_finite() || v.abs() > 0.5001)
    {
        receipt.applied = false;
        receipt.reason = "precision_limit";
        receipt.offset = [0.; 3];
        receipt.world_step = None;
        return (*camera, receipt);
    }
    receipt.offset = actual.to_array();
    (effective, receipt)
}
/// Source-image texel offset; X follows camera right, Y has top-left origin.
pub(super) fn compensation(camera: &Camera, height: u32, enabled: bool) -> [f32; 2] {
    if !enabled || camera.perspective {
        return [0.; 2];
    }
    let (_, receipt) = resolve_presentation(camera, height, true, true);
    if !receipt.applied {
        return [0.; 2];
    }
    let step = camera.ortho_height / height.max(1) as f32;
    let forward = (camera.target - camera.eye()).normalize();
    let right = forward.cross(Vec3::Y).normalize();
    let up = right.cross(forward).normalize();
    let offset = Vec3::from_array(receipt.offset);
    [-offset.dot(right) / step, offset.dot(up) / step]
}
pub(super) fn padded_camera(mut camera: Camera, visible: [u32; 2], target: [u32; 2]) -> Camera {
    if !camera.perspective && target != visible {
        camera.ortho_height *= target[1] as f32 / visible[1] as f32;
    }
    camera
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;
    #[test]
    fn compensation_crop_matches_source_projection_on_both_axes_and_rotated_views() {
        let visible = [64, 48];
        let target = [66, 50];
        for (yaw, pitch) in [(0., 0.), (0.62, 0.65)] {
            for motion in [-0.09, -0.02, 0.02, 0.09] {
                let source = Camera {
                    perspective: false,
                    yaw,
                    pitch,
                    target: Vec3::new(motion, -motion * 0.7, 0.013),
                    ortho_height: 4.,
                    ..Default::default()
                };
                let original = source.json();
                let (snapped, receipt) = resolve_presentation(&source, 48, true, true);
                assert!(receipt.applied);
                let offset = compensation(&source, 48, true);
                assert!(offset.iter().all(|v| v.abs() <= 0.5001));
                let raster = padded_camera(snapped, visible, target);
                for point in [Vec3::ZERO, Vec3::new(0.23, 0.19, 0.)] {
                    let p = raster.matrix(66. / 50.).project_point3(point);
                    let cropped = glam::Vec2::new(
                        ((p.x * 0.5 + 0.5) * 66. - 1. - offset[0]) / 64.,
                        ((0.5 - p.y * 0.5) * 50. - 1. - offset[1]) / 48.,
                    );
                    let expected = source.matrix(64. / 48.).project_point3(point);
                    let screen = glam::Vec2::new(expected.x * 0.5 + 0.5, 0.5 - expected.y * 0.5);
                    assert!(
                        cropped.distance(screen) < 0.00001,
                        "{cropped:?} != {screen:?}"
                    );
                    let (origin, direction) = source.ray(64. / 48., screen.x, screen.y);
                    assert!((point - origin).cross(direction).length() < 0.0001);
                }
                assert_eq!(source.json(), original);
            }
        }
    }
    #[test]
    fn compensation_precision_fallback_does_not_change_legacy_snap_or_perspective() {
        let source = Camera {
            perspective: false,
            yaw: 0.,
            pitch: 0.,
            target: Vec3::new(99999., 0., 0.),
            ortho_height: 0.11,
            ..Default::default()
        };
        assert!(compensation(&source, 180, true).iter().all(|v| *v == 0.));
        let (safe, receipt) = resolve_presentation(&source, 180, true, true);
        assert_eq!(safe.json(), source.json());
        assert_eq!(receipt.reason, "precision_limit");
        assert!(!receipt.applied);
        assert_eq!(
            resolve_presentation(&source, 180, true, false).0.json(),
            resolve(&source, 180, true).0.json()
        );
        let perspective = Camera {
            perspective: true,
            ..source
        };
        assert_eq!(
            padded_camera(perspective, [48, 48], [50, 50]).json(),
            perspective.json()
        );
        assert_eq!(compensation(&perspective, 48, true), [0.; 2]);
        assert_eq!(
            resolve_presentation(&perspective, 48, true, true).1.reason,
            "unsupported_projection"
        );
    }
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
