//! Convert a mobile safe-area rectangle into bounded logical UI points: whole points, or the exact
//! physical rectangle for a grid scene, whose pixels must reach the safe area's edges.
use crate::Result;
#[derive(Debug, PartialEq)]
pub(super) struct UiViewport {
    pub origin: [f64; 2],
    pub size: [f64; 2],
}
pub(super) fn ui_viewport(
    full: [u32; 2],
    scale: f64,
    rect: [i32; 4],
    grid: bool,
) -> Result<Option<UiViewport>> {
    if !scale.is_finite()
        || scale <= 0.
        || full.contains(&0)
        || full.iter().any(|value| *value > 4096)
        || u64::from(full[0]) * u64::from(full[1]) > 8 * 1024 * 1024
    {
        return Err("Mobile viewport exceeds native UI bounds".into());
    }
    let axis = |start: i32, end: i32, bound: u32| {
        let start = (f64::from(start.max(0)) / scale)
            .ceil()
            .min(f64::from(bound)) as u32;
        let end = (f64::from(end.max(0)) / scale)
            .floor()
            .min(f64::from(bound)) as u32;
        (start, end.saturating_sub(start))
    };
    let (x, width) = axis(rect[0], rect[2], full[0]);
    let (y, height) = axis(rect[1], rect[3], full[1]);
    if width == 0 || height == 0 {
        return Ok(None);
    }
    if !grid {
        return Ok(Some(UiViewport {
            origin: [x, y].map(f64::from),
            size: [width, height].map(f64::from),
        }));
    }
    // Dividing by the scale round-trips: `points * scale` gives the pixels back once rounded.
    let origin = |axis: usize| f64::from(rect[axis].max(0)) / scale;
    let size = |axis: usize| f64::from(rect[axis + 2].max(0) - rect[axis].max(0)) / scale;
    Ok(Some(UiViewport {
        origin: [origin(0), origin(1)],
        size: [size(0), size(1)],
    }))
}
/// The window rectangle minus `[left, top, right, bottom]` insets, never inverted.
#[cfg(any(feature = "mobile", test))]
pub(super) fn rect_minus_insets(width: i32, height: i32, insets: [i32; 4]) -> [i32; 4] {
    let left = insets[0].clamp(0, width);
    let top = insets[1].clamp(0, height);
    [
        left,
        top,
        (width - insets[2].max(0)).max(left),
        (height - insets[3].max(0)).max(top),
    ]
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn insets_shrink_the_window_rectangle_without_inverting_it() {
        assert_eq!(
            rect_minus_insets(1080, 2400, [0, 118, 0, 63]),
            [0, 118, 1080, 2337]
        );
        assert_eq!(
            rect_minus_insets(2400, 1080, [126, 0, 63, 0]),
            [126, 0, 2337, 1080]
        );
        assert_eq!(rect_minus_insets(100, 100, [-5, 0, 0, 0]), [0, 0, 100, 100]);
        assert_eq!(
            rect_minus_insets(100, 100, [90, 90, 90, 90]),
            [90, 90, 90, 90]
        );
    }
    #[test]
    fn visible_content_excludes_system_bars_and_handles_empty_resizes() {
        assert_eq!(
            ui_viewport([411, 862], 2.625, [0, 0, 1080, 2201], false).unwrap(),
            Some(UiViewport {
                origin: [0., 0.],
                size: [411., 838.]
            })
        );
        assert_eq!(
            ui_viewport([800, 400], 2., [40, 20, 1560, 760], false).unwrap(),
            Some(UiViewport {
                origin: [20., 10.],
                size: [760., 370.]
            })
        );
        assert_eq!(
            ui_viewport([800, 400], 2., [0, 0, 0, 0], false).unwrap(),
            None
        );
        assert!(ui_viewport([4096, 4096], 1., [0, 0, 4096, 4096], false).is_err());
        assert!(ui_viewport([800, 400], f64::NAN, [0, 0, 1, 1], false).is_err());
    }
    #[test]
    fn a_grid_scene_takes_the_exact_safe_area() {
        let view = |full, rect, grid| {
            ui_viewport(full, 2.625, rect, grid)
                .unwrap()
                .map(|view| (view.origin, view.size))
        };
        // 1080 x 2400 px with a status and a navigation bar: 411.43 points wide.
        let portrait = [0, 132, 1080, 2337];
        assert_eq!(
            view([411, 914], portrait, false),
            Some(([0., 51.], [411., 839.]))
        );
        assert_eq!(
            view([411, 914], portrait, true),
            Some(([0., 132. / 2.625], [1080. / 2.625, 2205. / 2.625]))
        );
        // The same phone rotated, with its cutout at the left.
        let landscape = [132, 0, 2400, 1080];
        assert_eq!(
            view([914, 411], landscape, false),
            Some(([51., 0.], [863., 411.]))
        );
        assert_eq!(
            view([914, 411], landscape, true),
            Some(([132. / 2.625, 0.], [2268. / 2.625, 1080. / 2.625]))
        );
    }
}
