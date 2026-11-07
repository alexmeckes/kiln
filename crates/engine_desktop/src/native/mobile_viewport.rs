//! Convert a mobile safe-area rectangle into bounded logical UI pixels.
use crate::Result;
#[derive(Debug, PartialEq)]
pub(super) struct UiViewport {
    pub origin: [u32; 2],
    pub size: [u32; 2],
}
pub(super) fn ui_viewport(
    full: [u32; 2],
    scale: f64,
    rect: [i32; 4],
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
    Ok((width > 0 && height > 0).then_some(UiViewport {
        origin: [x, y],
        size: [width, height],
    }))
}
/// The window rectangle minus `[left, top, right, bottom]` insets, never inverted.
#[cfg(any(target_os = "android", test))]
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
            ui_viewport([411, 862], 2.625, [0, 0, 1080, 2201]).unwrap(),
            Some(UiViewport {
                origin: [0, 0],
                size: [411, 838]
            })
        );
        assert_eq!(
            ui_viewport([800, 400], 2., [40, 20, 1560, 760]).unwrap(),
            Some(UiViewport {
                origin: [20, 10],
                size: [760, 370]
            })
        );
        assert_eq!(ui_viewport([800, 400], 2., [0, 0, 0, 0]).unwrap(), None);
        assert!(ui_viewport([4096, 4096], 1., [0, 0, 4096, 4096]).is_err());
        assert!(ui_viewport([800, 400], f64::NAN, [0, 0, 1, 1]).is_err());
    }
}
