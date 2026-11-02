//! Presentation-only orthographic camera quantization. Always derive from the
//! unsnapped camera so repeated draws cannot accumulate rounding error.
use super::camera::Camera;
use glam::{DVec3, Vec3};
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

/// Pixel mode's snap state: the receipt string and the residual `r = (a - round(a),
/// b - round(b))` in internal texels, zero unless the camera is snapped.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PixelSnap {
    pub state: &'static str,
    pub residual: [f64; 2],
}
impl PixelSnap {
    /// Source-image texel offset of compose, the same convention as `compensation`:
    /// X follows camera right, Y has a top-left origin.
    pub fn compose_offset(&self) -> [f32; 2] {
        [self.residual[0] as f32, -self.residual[1] as f32]
    }
}

/// The camera's right and up vectors in f64, from the same yaw and pitch the f32
/// `Camera::eye` uses.
fn basis(yaw: f32, pitch: f32) -> (DVec3, DVec3) {
    let (yaw, pitch) = (f64::from(yaw), f64::from(pitch));
    let back = DVec3::new(
        yaw.sin() * pitch.cos(),
        pitch.sin(),
        yaw.cos() * pitch.cos(),
    );
    let forward = -back;
    let right = forward.cross(DVec3::Y).normalize();
    (right, right.cross(forward).normalize())
}

/// The frozen pixel-mode snap (`docs/pixel-presentation.md`, "Snapped camera"): the
/// target moves within the view plane onto the lattice of `step` metres anchored at
/// the world origin. Returns `t'` and the residual `r`, with `t = t' + r.x·s·R + r.y·s·U`.
pub(super) fn snap_pixel(target: DVec3, right: DVec3, up: DVec3, step: f64) -> (DVec3, [f64; 2]) {
    let (a, b) = (target.dot(right) / step, target.dot(up) / step);
    let (da, db) = (a.round() - a, b.round() - b);
    (target + right * (da * step) + up * (db * step), [-da, -db])
}

/// Pixel-mode counterpart of `resolve_presentation`, derived from the unsnapped
/// camera on every call. Only the final camera narrows to f32. As in `resolve`, a
/// disabled flag wins over the projection: a perspective camera is `off` when snapping
/// is disabled and `unsupported_perspective` (not snapped) when it is enabled.
pub(super) fn resolve_pixel(camera: &Camera, step: f64, enabled: bool) -> (Camera, PixelSnap) {
    if !enabled || camera.perspective {
        let state = if enabled {
            "unsupported_perspective"
        } else {
            "off"
        };
        return (
            *camera,
            PixelSnap {
                state,
                residual: [0.; 2],
            },
        );
    }
    let (right, up) = basis(camera.yaw, camera.pitch);
    let (target, residual) = snap_pixel(camera.target.as_dvec3(), right, up, step);
    let mut snapped = *camera;
    snapped.target = target.as_vec3();
    (
        snapped,
        PixelSnap {
            state: "snapped",
            residual,
        },
    )
}
impl Receipt {
    /// The `viewport_mapping_json` `camera_snap` entry for pixel mode.
    pub fn pixel(source: &Camera, effective: &Camera, snap: &PixelSnap, step: f64) -> Self {
        let applied = snap.state == "snapped";
        Self {
            enabled: snap.state != "off",
            applied,
            reason: match snap.state {
                "snapped" => "orthographic",
                "off" => "disabled",
                _ => "unsupported_projection",
            },
            world_step: applied.then_some(step as f32),
            offset: (effective.target - source.target).to_array(),
        }
    }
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
    #[test]
    fn pixel_snap_reconstructs_the_target_with_the_residual_in_f64() {
        // A fixed-seed xorshift keeps the targets reproducible without a dependency.
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut worst: f64 = 0.;
        for _ in 0..10_000 {
            let yaw = (next() * 2. - 1.) * std::f64::consts::PI;
            let pitch = (next() * 2. - 1.) * 1.54;
            let step = 0.0001 + next() * 0.5;
            let target = DVec3::new(next() - 0.5, next() - 0.5, next() - 0.5) * 2000.;
            let (right, up) = basis(yaw as f32, pitch as f32);
            let (snapped, r) = snap_pixel(target, right, up, step);
            assert!(r.iter().all(|v| v.abs() <= 0.5), "{r:?}");
            let rebuilt = snapped + right * (r[0] * step) + up * (r[1] * step);
            worst = worst.max((target - rebuilt).abs().max_element());
            // The snapped target sits on the lattice and depth is untouched.
            let (a, b) = (snapped.dot(right) / step, snapped.dot(up) / step);
            assert!((a - a.round()).abs() < 1e-6 && (b - b.round()).abs() < 1e-6);
            let forward = right.cross(up);
            assert!((snapped - target).dot(forward).abs() < 1e-9 * (1. + step));
        }
        eprintln!("largest reconstruction error {worst:e}");
        assert!(worst <= 1e-9, "largest reconstruction error {worst}");
    }
    #[test]
    fn pixel_snap_leaves_perspective_and_disabled_cameras_alone() {
        let ortho = Camera {
            perspective: false,
            target: Vec3::new(0.3, 0.2, -0.1),
            ..Camera::default()
        };
        let (snapped, snap) = resolve_pixel(&ortho, 0.0260417, true);
        assert_eq!(snap.state, "snapped");
        assert!(snap.residual.iter().all(|v| v.abs() <= 0.5));
        assert_ne!(snapped.target, ortho.target);
        let (off, snap) = resolve_pixel(&ortho, 0.0260417, false);
        assert_eq!(
            (off.target, snap.state, snap.residual),
            (ortho.target, "off", [0.; 2])
        );
        let perspective = Camera {
            perspective: true,
            ..ortho
        };
        let (same, snap) = resolve_pixel(&perspective, 0.0260417, true);
        assert_eq!(
            (same.target, snap.state),
            (perspective.target, "unsupported_perspective")
        );
        let receipt = serde_json::to_value(Receipt::pixel(&perspective, &same, &snap, 0.0260417));
        assert_eq!(
            receipt.unwrap(),
            serde_json::json!({"enabled": true, "applied": false, "reason": "unsupported_projection",
                "world_step": null, "offset": [0., 0., 0.]})
        );
        // A disabled flag wins over the projection, as in main's `resolve`: the
        // mapping's camera_snap and the capabilities receipt both read "off".
        let (same, snap) = resolve_pixel(&perspective, 0.0260417, false);
        assert_eq!(
            (same.target, snap.state, snap.residual),
            (perspective.target, "off", [0.; 2])
        );
        let receipt = serde_json::to_value(Receipt::pixel(&perspective, &same, &snap, 0.0260417));
        assert_eq!(
            receipt.unwrap(),
            serde_json::json!({"enabled": false, "applied": false, "reason": "disabled",
                "world_step": null, "offset": [0., 0., 0.]})
        );
        assert_eq!(
            serde_json::to_value(resolve(&perspective, 48, false).1).unwrap()["reason"],
            "disabled"
        );
        let settings: engine_model::PixelSettings = serde_json::from_value(serde_json::json!({
            "pixel_world_size": 0.0260417, "min_internal": [240, 480], "max_internal": [420, 760],
            "snap_camera": false, "subpixel_compensation": false
        }))
        .unwrap();
        settings.validate().unwrap();
        let capabilities =
            super::super::pixel::receipt([1080, 1920], Some(&settings), false, 0, &snap);
        assert_eq!(
            (&capabilities["snap"], &capabilities["residual"]),
            (&serde_json::json!("off"), &serde_json::json!([0., 0.]))
        );
    }
}
