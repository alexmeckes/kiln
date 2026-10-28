//! Authored pixel presentation (`render_pipeline.pixel`, see `docs/pixel-presentation.md`).
//! The block describes how a scene is rendered at a small internal resolution and
//! upscaled by an integer factor. Every number is bounded here, so the renderer only
//! reads validated values. The fit itself (scale, origin) is device state computed by
//! `engine_render` from these settings and the surface size.
use serde::{Deserialize, Serialize};

pub const PIXEL_WORLD_SIZE_RANGE: (f64, f64) = (1e-4, 100.);
pub const MIN_INTERNAL_SIDE: u32 = 64;
pub const MAX_INTERNAL_SIDE: u32 = 1024;
pub const MAX_OVERSCAN: u32 = 4;

/// What fills the surface where the internal image does not (see "Integer fit").
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PixelFallback {
    /// Integer scale with bars of `backdrop` where `max_internal` clamps.
    #[default]
    Letterbox,
    /// Scale by `min(W/w, H/h)` with sharp-bilinear filtering.
    SharpBilinear,
}
/// Neighbourhood of the one-pixel outline pass (`cross` is 4 neighbours, `square` 8).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OutlineKernel {
    #[default]
    Cross,
    Square,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct PixelOutlineSettings {
    pub enabled: bool,
    /// Metres of view depth.
    pub depth_threshold: f64,
    pub depth_slope: f64,
    /// Threshold on `1 - dot(n_p, n_q)`.
    pub normal_threshold: f64,
    pub kernel: OutlineKernel,
}
impl Default for PixelOutlineSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            depth_threshold: 0.6,
            depth_slope: 0.0067,
            normal_threshold: 0.6,
            kernel: OutlineKernel::Cross,
        }
    }
}
impl PixelOutlineSettings {
    pub fn validate(&self) -> Result<(), String> {
        if !in_range(self.depth_threshold, 0., 100.)
            || !in_range(self.depth_slope, 0., 1.)
            || !in_range(self.normal_threshold, 0., 2.)
        {
            return Err("Pixel outlines require depth_threshold 0..100, depth_slope 0..1 and normal_threshold 0..2".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PixelSettings {
    /// Metres per internal pixel.
    pub pixel_world_size: f64,
    pub min_internal: [u32; 2],
    pub max_internal: [u32; 2],
    #[serde(default)]
    pub fallback: PixelFallback,
    /// sRGB colour of the letterbox bars.
    #[serde(default)]
    pub backdrop: [f64; 3],
    /// Extra internal pixels rendered around the visible image, per edge.
    #[serde(default = "default_overscan")]
    pub overscan: u32,
    #[serde(default = "enabled")]
    pub snap_camera: bool,
    #[serde(default = "enabled")]
    pub subpixel_compensation: bool,
    #[serde(default)]
    pub outlines: PixelOutlineSettings,
}
fn default_overscan() -> u32 {
    1
}
fn enabled() -> bool {
    true
}
fn in_range(value: f64, low: f64, high: f64) -> bool {
    value.is_finite() && (low..=high).contains(&value)
}
impl PixelSettings {
    pub fn validate(&self) -> Result<(), String> {
        if !in_range(
            self.pixel_world_size,
            PIXEL_WORLD_SIZE_RANGE.0,
            PIXEL_WORLD_SIZE_RANGE.1,
        ) {
            return Err("pixel_world_size requires 0.0001..100 metres per internal pixel".into());
        }
        let sides = self.min_internal.iter().chain(&self.max_internal);
        if sides
            .clone()
            .any(|side| !(MIN_INTERNAL_SIDE..=MAX_INTERNAL_SIDE).contains(side))
            || self
                .min_internal
                .iter()
                .zip(&self.max_internal)
                .any(|(min, max)| max < min)
        {
            return Err(format!(
                "min_internal and max_internal require integer sides {MIN_INTERNAL_SIDE}..{MAX_INTERNAL_SIDE} with max at least min on each axis"
            ));
        }
        if self.backdrop.iter().any(|v| !in_range(*v, 0., 1.)) {
            return Err("backdrop requires sRGB channels 0..1".into());
        }
        if self.overscan > MAX_OVERSCAN {
            return Err(format!("overscan requires an integer 0..{MAX_OVERSCAN}"));
        }
        if self.subpixel_compensation && (!self.snap_camera || self.overscan < 1) {
            return Err(
                "subpixel_compensation requires snap_camera and overscan of at least 1".into(),
            );
        }
        self.outlines.validate()
    }
}

/// Bounds of a view's `pixel_rect` `[x, y, w, h]`, in internal pixels from the top
/// left of the visible image: `w`, `h` equal the view's `size`, and the rectangle
/// lies inside `min_internal`, so the view is visible on every device.
pub fn validate_pixel_rect(
    rect: [u32; 4],
    view_size: [u32; 2],
    min_internal: [u32; 2],
) -> Result<(), String> {
    if rect[2] != view_size[0] || rect[3] != view_size[1] {
        return Err("pixel_rect width and height must equal the view size".into());
    }
    let (right, bottom) = (
        u64::from(rect[0]) + u64::from(rect[2]),
        u64::from(rect[1]) + u64::from(rect[3]),
    );
    if right > u64::from(min_internal[0]) || bottom > u64::from(min_internal[1]) {
        return Err(
            "pixel_rect must lie inside min_internal so the view is visible on every device".into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn settings(edit: impl FnOnce(&mut Value)) -> Result<PixelSettings, String> {
        let mut value = json!({
            "pixel_world_size": 0.0260417,
            "min_internal": [240, 480],
            "max_internal": [420, 760]
        });
        edit(&mut value);
        let settings: PixelSettings = serde_json::from_value(value).map_err(|e| e.to_string())?;
        settings.validate()?;
        Ok(settings)
    }

    #[test]
    fn pixel_defaults_match_the_contract() {
        let settings = settings(|_| {}).unwrap();
        assert_eq!(settings.fallback, PixelFallback::Letterbox);
        assert_eq!(settings.backdrop, [0.; 3]);
        assert_eq!(settings.overscan, 1);
        assert!(settings.snap_camera && settings.subpixel_compensation);
        assert_eq!(
            settings.outlines,
            PixelOutlineSettings {
                enabled: false,
                depth_threshold: 0.6,
                depth_slope: 0.0067,
                normal_threshold: 0.6,
                kernel: OutlineKernel::Cross
            }
        );
        let full = settings.clone();
        let roundtrip: PixelSettings =
            serde_json::from_value(serde_json::to_value(&full).unwrap()).unwrap();
        assert_eq!(roundtrip, full);
    }

    #[test]
    fn pixel_required_fields_and_unknown_fields_are_rejected() {
        for missing in ["pixel_world_size", "min_internal", "max_internal"] {
            assert!(
                settings(|v| {
                    v.as_object_mut().unwrap().remove(missing);
                })
                .is_err(),
                "{missing}"
            );
        }
        assert!(settings(|v| v["extra"] = json!(1)).is_err());
        assert!(settings(|v| v["outlines"] = json!({"extra": 1})).is_err());
        assert!(settings(|v| v["fallback"] = json!("stretch")).is_err());
        assert!(settings(|v| v["outlines"] = json!({"kernel": "diamond"})).is_err());
    }

    #[test]
    fn pixel_world_size_is_bounded() {
        for ok in [1e-4, 0.0260417, 100.] {
            assert!(
                settings(|v| v["pixel_world_size"] = json!(ok)).is_ok(),
                "{ok}"
            );
        }
        for bad in [0., 0.99e-4, 100.01, -1.] {
            assert!(
                settings(|v| v["pixel_world_size"] = json!(bad)).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn pixel_internal_sides_are_integers_in_range_with_max_at_least_min() {
        assert!(
            settings(|v| {
                v["min_internal"] = json!([64, 64]);
                v["max_internal"] = json!([1024, 1024]);
            })
            .is_ok()
        );
        for (min, max) in [
            ([63, 480], [420, 760]),
            ([240, 63], [420, 760]),
            ([240, 480], [420, 1025]),
            ([240, 480], [1025, 760]),
            ([240, 480], [239, 760]),
            ([240, 480], [420, 479]),
        ] {
            assert!(
                settings(|v| {
                    v["min_internal"] = json!(min);
                    v["max_internal"] = json!(max);
                })
                .is_err(),
                "{min:?} {max:?}"
            );
        }
        // Equal min and max is a fixed internal size.
        assert!(settings(|v| v["max_internal"] = json!([240, 480])).is_ok());
        for bad in [
            json!([240.5, 480]),
            json!([-1, 480]),
            json!([240]),
            json!("240"),
        ] {
            assert!(
                settings(|v| v["min_internal"] = bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn pixel_backdrop_channels_are_srgb_unit_range() {
        assert!(settings(|v| v["backdrop"] = json!([0, 0.5, 1])).is_ok());
        for bad in [
            json!([1.01, 0, 0]),
            json!([0, -0.01, 0]),
            json!([0, 0]),
            json!([0, 0, 0, 0]),
        ] {
            assert!(settings(|v| v["backdrop"] = bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn pixel_overscan_is_an_integer_up_to_four() {
        for overscan in 0..=MAX_OVERSCAN {
            assert!(
                settings(|v| {
                    v["overscan"] = json!(overscan);
                    v["subpixel_compensation"] = json!(false);
                })
                .is_ok(),
                "{overscan}"
            );
        }
        for bad in [json!(5), json!(-1), json!(1.5)] {
            assert!(settings(|v| v["overscan"] = bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn pixel_subpixel_compensation_requires_snap_and_overscan() {
        assert!(settings(|v| v["overscan"] = json!(0)).is_err());
        assert!(settings(|v| v["snap_camera"] = json!(false)).is_err());
        assert!(
            settings(|v| {
                v["overscan"] = json!(0);
                v["snap_camera"] = json!(false);
                v["subpixel_compensation"] = json!(false);
            })
            .is_ok()
        );
        assert!(
            settings(|v| {
                v["snap_camera"] = json!(true);
                v["overscan"] = json!(1);
                v["subpixel_compensation"] = json!(true);
            })
            .is_ok()
        );
        assert!(settings(|v| v["subpixel_compensation"] = json!("yes")).is_err());
    }

    #[test]
    fn pixel_outline_thresholds_are_bounded() {
        let outline = |field: &str, value: f64| {
            settings(|v| v["outlines"] = json!({"enabled": true, field: value}))
        };
        for (field, low, high) in [
            ("depth_threshold", 0., 100.),
            ("depth_slope", 0., 1.),
            ("normal_threshold", 0., 2.),
        ] {
            assert!(outline(field, low).is_ok(), "{field} low");
            assert!(outline(field, high).is_ok(), "{field} high");
            assert!(outline(field, low - 0.001).is_err(), "{field} below");
            assert!(outline(field, high + 0.001).is_err(), "{field} above");
        }
        assert!(settings(|v| v["outlines"] = json!({"kernel": "square"})).is_ok());
    }

    #[test]
    fn pixel_rect_matches_the_view_and_lies_inside_the_minimum_image() {
        let min = [240, 480];
        assert!(validate_pixel_rect([8, 8, 96, 96], [96, 96], min).is_ok());
        assert!(validate_pixel_rect([144, 384, 96, 96], [96, 96], min).is_ok());
        for (rect, size) in [
            ([8, 8, 96, 95], [96, 96]),
            ([8, 8, 95, 96], [96, 96]),
            ([145, 8, 96, 96], [96, 96]),
            ([8, 385, 96, 96], [96, 96]),
            ([u32::MAX, 8, 96, 96], [96, 96]),
        ] {
            assert!(validate_pixel_rect(rect, size, min).is_err(), "{rect:?}");
        }
    }
}
