//! World-anchored UI projections (H9): where `UiWorldAnchor` targets sit on the screen.
use super::core::UiViewport;
use crate::{Result, native_capture::world_ui_projections};
use engine_core::Engine;
use engine_render::SceneRenderer;

/// Screen positions of `UiWorldAnchor` targets, observations only (never saved).
pub(crate) use engine_features::UiWorldProjections;

/// H9: runs after the scene camera is set. The painter lays an anchor out as `point × viewport`,
/// so the renderer's surface-normalized points become safe-area-normalized ones. A clipped point
/// stays `None`. The mobile host presents `presentation_ref()` without interpolation, hence no
/// matrices.
pub(crate) fn project(
    renderer: &SceneRenderer,
    engine: &Engine,
    view: &UiViewport,
) -> Result<UiWorldProjections> {
    let mut projections = world_ui_projections(renderer, engine, None)?;
    to_safe_area_all(&mut projections, view);
    Ok(projections)
}

fn to_safe_area_all(projections: &mut UiWorldProjections, view: &UiViewport) {
    for point in projections.values_mut() {
        *point = point.map(|n| to_safe_area(n, view));
    }
}

/// A surface-normalized point as a fraction of the safe area:
/// `(n × surface_px / scale − origin_pt) / size_pt`.
pub(crate) fn to_safe_area(n: [f32; 2], view: &UiViewport) -> [f32; 2] {
    std::array::from_fn(|axis| {
        let pt = f64::from(n[axis]) * f64::from(view.surface_px[axis]) / view.scale;
        ((pt - view.origin_pt[axis]) / view.size_pt[axis]) as f32
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_converts_to_safe_area_points() {
        // 1170 x 2532 px at scale 3 is 390 x 844 pt; the safe area starts 47 pt down and is 763 pt high.
        let view = UiViewport {
            surface_px: [1170, 2532],
            scale: 3.,
            origin_pt: [0., 47.],
            size_pt: [390., 763.],
        };
        // Surface centre: 195 pt across, 422 pt down, which is (422 - 47) / 763 into the safe area.
        let [x, y] = to_safe_area([0.5, 0.5], &view);
        assert!(
            (x - 0.5).abs() < 1e-6 && (y - 375. / 763.).abs() < 1e-6,
            "{x} {y}"
        );
        // The safe area's own corners map to 0 and 1.
        let top = to_safe_area([0., 47. / 844.], &view);
        let bottom = to_safe_area([1., 810. / 844.], &view);
        assert!(
            top[1].abs() < 1e-6 && (bottom[1] - 1.).abs() < 1e-6 && (bottom[0] - 1.).abs() < 1e-6
        );
        // A non-zero horizontal origin shifts x as well.
        let landscape = UiViewport {
            surface_px: [2532, 1170],
            origin_pt: [47., 0.],
            size_pt: [763., 390.],
            ..view
        };
        assert!(to_safe_area([47. / 844., 0.5], &landscape)[0].abs() < 1e-6);
        // A grid scene's exact safe area: x = 1078 of 1080 px is the centre of column 269 of 270.
        let exact = UiViewport {
            surface_px: [1080, 2400],
            scale: 2.625,
            origin_pt: [0., 132. / 2.625],
            size_pt: [1080. / 2.625, 2205. / 2.625],
        };
        let column = to_safe_area([1078. / 1080., 0.5], &exact)[0] * 270.;
        assert!((column - 269.5).abs() < 1e-3, "{column}");
        // A clipped point stays clipped.
        let mut projections = UiWorldProjections::new();
        projections.insert("clipped".into(), None);
        projections.insert("visible".into(), Some([0.5, 0.5]));
        to_safe_area_all(&mut projections, &view);
        assert_eq!(projections["clipped"], None);
        assert!(projections["visible"].is_some_and(|p| (p[0] - x).abs() < 1e-6));
    }
}
