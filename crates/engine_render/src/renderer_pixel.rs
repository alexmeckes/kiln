//! Pixel mode: the integer fit, target sizes and the receipt. The fit is device state
//! computed from the surface size and the authored `render_pipeline.pixel` block
//! (`docs/pixel-presentation.md`, "Integer fit"); nothing here is saved or compared
//! between native and Wasm. Compose reads the fit (`renderer_compose.rs`) and
//! allocation reads the internal size (`renderer_post.rs`).
use super::camera_snap::PixelSnap;
use engine_model::{
    OutlineKernel, PixelFallback, PixelSettings, ResolutionFilter, ResolvedResolution,
};
use serde_json::{Value, json};

/// How the internal image meets the surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FitKind {
    /// `max_internal` did not clamp: nearest ×k, less than half an internal pixel
    /// cropped per edge by the `ceil` rounding.
    Integer,
    /// `max_internal` clamped one axis: bars of `backdrop` (letterbox) or sharp-bilinear.
    Clamped,
    /// The surface is smaller than `min_internal` at k = 1: shown scaled down.
    BelowMinimum,
}
impl FitKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Integer => "integer",
            Self::Clamped => "clamped",
            Self::BelowMinimum => "below_minimum",
        }
    }
}

/// The settings that decide the internal size, kept in the allocation key so a
/// resized surface can recompute it without the configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct FitInputs {
    pub min: [u32; 2],
    pub max: [u32; 2],
    pub overscan: u32,
}
impl From<&PixelSettings> for FitInputs {
    fn from(settings: &PixelSettings) -> Self {
        Self {
            min: settings.min_internal,
            max: settings.max_internal,
            overscan: settings.overscan,
        }
    }
}
impl FitInputs {
    /// Size of the primary view target: the visible internal image plus overscan.
    pub fn target_size(&self, surface: [u32; 2]) -> [u32; 2] {
        let (internal, ..) = solve(surface, self);
        internal.map(|side| side + 2 * self.overscan)
    }
}

/// One fit of a surface. `PixelFit::k` is 1 for `BelowMinimum` (the nominal scale);
/// `scale` is the real factor and `sharp` says compose filters with sharp-bilinear.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PixelFit {
    pub k: u32,
    /// Visible internal image, without overscan.
    pub internal: [u32; 2],
    /// Surface pixel of the visible image's top left corner (floor of the exact offset).
    pub origin: [i32; 2],
    pub overscan: u32,
    pub fit: FitKind,
    pub scale: [f64; 2],
    pub sharp: bool,
}

/// `(visible internal size, k, kind)`; `k` is 0 when even k = 1 fails.
fn solve(surface: [u32; 2], inputs: &FitInputs) -> ([u32; 2], u32, FitKind) {
    // ceil(extent/k) >= min  <=>  extent > (min - 1)·k  <=>  k <= (extent - 1) / (min - 1).
    // `FitInputs` sides are at least 64, so the divisor is never zero.
    let axis = |extent: u32, min: u32| extent.saturating_sub(1) / (min - 1);
    let k = axis(surface[0], inputs.min[0]).min(axis(surface[1], inputs.min[1]));
    if k == 0 {
        return (inputs.min, 0, FitKind::BelowMinimum);
    }
    let wanted = surface.map(|extent| extent.div_ceil(k));
    let internal = [wanted[0].min(inputs.max[0]), wanted[1].min(inputs.max[1])];
    let kind = if internal == wanted {
        FitKind::Integer
    } else {
        FitKind::Clamped
    };
    (internal, k, kind)
}

/// The fit of `surface` for `settings`.
pub(super) fn fit(surface: [u32; 2], settings: &PixelSettings) -> PixelFit {
    let inputs = FitInputs::from(settings);
    let (internal, k, fit) = solve(surface, &inputs);
    let sharp = match fit {
        FitKind::Integer => false,
        FitKind::Clamped => settings.fallback == PixelFallback::SharpBilinear,
        FitKind::BelowMinimum => true,
    };
    let (scale, origin) = if sharp {
        let scale = (f64::from(surface[0]) / f64::from(internal[0]))
            .min(f64::from(surface[1]) / f64::from(internal[1]));
        let origin = std::array::from_fn(|axis| {
            // The epsilon absorbs `internal * (surface / internal)` landing a rounding
            // error below `surface` when the scale is exactly the tighter axis.
            ((f64::from(surface[axis]) - f64::from(internal[axis]) * scale) / 2. + 1e-9).floor()
                as i32
        });
        ([scale; 2], origin)
    } else {
        let origin = std::array::from_fn(|axis| {
            (i64::from(surface[axis]) - i64::from(internal[axis]) * i64::from(k)).div_euclid(2)
                as i32
        });
        ([f64::from(k); 2], origin)
    };
    PixelFit {
        k: k.max(1),
        internal,
        origin,
        overscan: inputs.overscan,
        fit,
        scale,
        sharp,
    }
}

impl PixelFit {
    /// Exact surface offset of the visible image: whole pixels unless sharp-bilinear.
    pub fn exact_origin(&self, surface: [u32; 2]) -> [f64; 2] {
        if self.sharp {
            std::array::from_fn(|axis| {
                (f64::from(surface[axis]) - f64::from(self.internal[axis]) * self.scale[axis]) / 2.
            })
        } else {
            self.origin.map(f64::from)
        }
    }

    /// Size of the primary target: the visible image plus overscan on every edge.
    pub fn target(&self) -> [u32; 2] {
        self.internal.map(|side| side + 2 * self.overscan)
    }

    /// The fit as the resolution block's `ResolvedResolution`, which
    /// `viewport_mapping_json()` serves in both modes. `viewport` is the part of the
    /// visible image on the surface; with a cropping fit it is the whole surface.
    pub fn resolved(&self, surface: [u32; 2], settings: &PixelSettings) -> ResolvedResolution {
        let origin = self.exact_origin(surface);
        let rect = std::array::from_fn::<_, 4, _>(|i| {
            let axis = i % 2;
            let low = origin[axis].max(0.);
            let high = (origin[axis] + f64::from(self.internal[axis]) * self.scale[axis])
                .min(f64::from(surface[axis]));
            if i < 2 {
                low.floor() as u32
            } else {
                (high.ceil() - low.floor()).max(0.) as u32
            }
        });
        ResolvedResolution {
            internal: self.internal,
            target: self.target(),
            overscan: self.overscan,
            viewport: rect,
            filter: if self.sharp {
                ResolutionFilter::Linear
            } else {
                ResolutionFilter::Nearest
            },
            backdrop: settings.backdrop,
            integer_fallback: self.fit == FitKind::BelowMinimum,
        }
    }

    /// Texel position in the primary target (overscan included) that the surface point
    /// `point` (normalized, top-left origin) displays, given the compose offset `c`;
    /// normalized by the target size. None for the bars and outside the surface.
    pub fn target_coordinate(
        &self,
        surface: [u32; 2],
        point: [f32; 2],
        c: [f32; 2],
    ) -> Option<[f32; 2]> {
        let origin = self.exact_origin(surface);
        let target = self.target();
        let mut result = [0.; 2];
        for axis in 0..2 {
            let pixel = f64::from(point[axis]) * f64::from(surface[axis]);
            let image = (pixel - origin[axis]) / self.scale[axis];
            if !pixel.is_finite()
                || !(0. ..f64::from(surface[axis])).contains(&pixel)
                || !(0. ..f64::from(self.internal[axis])).contains(&image)
            {
                return None;
            }
            let texel = image + f64::from(self.overscan) + f64::from(c[axis]);
            result[axis] = (texel / f64::from(target[axis])) as f32;
        }
        Some(result)
    }

    /// The inverse of `target_coordinate`: normalized surface position of a
    /// normalized target position.
    pub fn surface_coordinate(&self, surface: [u32; 2], point: [f64; 2], c: [f32; 2]) -> [f64; 2] {
        let origin = self.exact_origin(surface);
        let target = self.target();
        std::array::from_fn(|axis| {
            let texel = point[axis] * f64::from(target[axis]);
            let image = texel - f64::from(self.overscan) - f64::from(c[axis]);
            (origin[axis] + image * self.scale[axis]) / f64::from(surface[axis])
        })
    }
}

/// `capabilities_json()["pixel"]`. `ortho_height` is the visible world height of an
/// orthographic primary camera and null for a perspective one.
pub(super) fn receipt(
    surface: [u32; 2],
    settings: Option<&PixelSettings>,
    ortho: bool,
    target_bytes: u64,
    snap: &PixelSnap,
    outline_prepass: bool,
    outline_crease: bool,
) -> Value {
    let Some(settings) = settings else {
        return json!({
            "active": false, "k": null, "internal": null, "origin": null, "overscan": null,
            "fit": null, "ortho_height": null, "target_bytes": null, "snap": null, "residual": null, "outlines": null
        });
    };
    let fit = fit(surface, settings);
    json!({
        "active": true,
        "k": fit.k,
        "internal": fit.internal,
        "origin": fit.origin,
        "overscan": fit.overscan,
        "fit": fit.fit.as_str(),
        "scale": fit.scale,
        "filter": if fit.sharp { "sharp_bilinear" } else { "nearest" },
        "ortho_height": ortho.then(|| f64::from(fit.internal[1]) * settings.pixel_world_size),
        "target_bytes": target_bytes,
        "snap": snap.state,
        "residual": snap.residual,
        "outlines": {
            "enabled": settings.outlines.enabled,
            // The prepass exists while an outlined owner is in the scene; adapters always
            // take the multiple-render-target path (WebGL2 guarantees four draw buffers).
            "prepass": outline_prepass.then_some("mrt"),
            "kernel": match settings.outlines.kernel {
                OutlineKernel::Cross => "cross",
                OutlineKernel::Square => "square",
            },
            "crease": outline_crease,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::super::post::{self, AllocationKey};
    use super::*;
    use engine_model::RenderPipeline;
    use serde_json::json;

    fn settings(edit: impl FnOnce(&mut Value)) -> PixelSettings {
        let mut value = json!({
            "pixel_world_size": 0.0260417,
            "min_internal": [240, 480],
            "max_internal": [420, 760],
            "backdrop": [0.055, 0.043, 0.086]
        });
        edit(&mut value);
        let settings: PixelSettings = serde_json::from_value(value).unwrap();
        settings.validate().unwrap();
        settings
    }
    fn pair(value: &Value) -> [u32; 2] {
        [
            value[0].as_u64().unwrap() as u32,
            value[1].as_u64().unwrap() as u32,
        ]
    }

    /// The contract's table lives in `test-assets/pixel-art/fit/fit-table.json`, shared
    /// with the browser check.
    #[test]
    fn pixel_fit_matches_the_contract_table() {
        let table: Value = serde_json::from_str(include_str!(
            "../../../test-assets/pixel-art/fit/fit-table.json"
        ))
        .unwrap();
        let settings: PixelSettings = serde_json::from_value(table["settings"].clone()).unwrap();
        settings.validate().unwrap();
        let rows = table["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 12);
        for row in rows {
            let surface = pair(&row["surface"]);
            let got = fit(surface, &settings);
            assert_eq!(got.k, row["k"].as_u64().unwrap() as u32, "{surface:?}");
            assert_eq!(got.internal, pair(&row["internal"]), "{surface:?}");
            assert_eq!(
                got.fit.as_str(),
                row["fit"].as_str().unwrap(),
                "{surface:?}"
            );
            assert_eq!(
                got.origin.map(i64::from),
                [
                    row["origin"][0].as_i64().unwrap(),
                    row["origin"][1].as_i64().unwrap()
                ],
                "{surface:?}"
            );
            assert!(!got.sharp);
            assert_eq!(got.scale, [f64::from(got.k); 2]);
            // The image never leaves the surface by more than half an internal pixel
            // per edge and never leaves a gap unless clamped.
            for axis in 0..2 {
                let covered = i64::from(got.internal[axis]) * i64::from(got.k);
                let slack = i64::from(surface[axis]) - covered;
                if got.fit == FitKind::Integer {
                    assert!((-i64::from(got.k)..=0).contains(&slack), "{surface:?}");
                }
                assert_eq!(i64::from(got.origin[axis]), slack.div_euclid(2));
            }
        }
    }

    /// `k` is the largest integer with `ceil(W/k) >= min_w` and `ceil(H/k) >= min_h`.
    #[test]
    fn pixel_fit_k_is_the_largest_integer_that_keeps_the_minimum_image() {
        let settings = settings(|_| {});
        for width in (1..=3000u32).step_by(7).chain([239, 240, 241, 1079, 1080]) {
            for height in (1..=3400u32).step_by(37).chain([479, 480, 481]) {
                let brute = (1..=3500u32)
                    .rev()
                    .find(|k| width.div_ceil(*k) >= 240 && height.div_ceil(*k) >= 480);
                let got = fit([width, height], &settings);
                match brute {
                    Some(k) => {
                        assert_eq!(got.k, k, "{width}x{height}");
                        assert_ne!(got.fit, FitKind::BelowMinimum);
                        assert!(got.internal[0] <= 420 && got.internal[1] <= 760);
                        assert!(got.internal[0] >= 240.min(width.div_ceil(k)));
                    }
                    None => assert_eq!(got.fit, FitKind::BelowMinimum, "{width}x{height}"),
                }
            }
        }
    }

    #[test]
    fn pixel_fit_below_minimum_shows_the_minimum_image_scaled_down_and_letterboxed() {
        for fallback in ["letterbox", "sharp_bilinear"] {
            let settings = settings(|v| v["fallback"] = json!(fallback));
            let got = fit([200, 300], &settings);
            assert_eq!(got.fit, FitKind::BelowMinimum);
            assert_eq!(got.internal, [240, 480]);
            assert!(got.sharp, "whatever fallback says");
            assert_eq!(got.k, 1);
            // 200/240 = 0.833 and 300/480 = 0.625: the tighter axis decides.
            assert_eq!(got.scale, [0.625; 2]);
            assert_eq!(got.origin, [25, 0]);
            assert_eq!(got.exact_origin([200, 300]), [25., 0.]);
        }
        // One short axis is enough.
        assert_eq!(
            fit([1080, 400], &settings(|_| {})).fit,
            FitKind::BelowMinimum
        );
        assert_eq!(
            fit([239, 5000], &settings(|_| {})).fit,
            FitKind::BelowMinimum
        );
        assert_eq!(fit([240, 480], &settings(|_| {})).fit, FitKind::Integer);
    }

    #[test]
    fn pixel_fit_clamped_letterbox_is_integer_and_sharp_bilinear_scales_to_the_tighter_axis() {
        let letterbox = fit([1920, 1080], &settings(|_| {}));
        assert_eq!(
            (letterbox.k, letterbox.internal, letterbox.origin),
            (2, [420, 540], [540, 0])
        );
        assert!(!letterbox.sharp);
        let sharp = fit(
            [1920, 1080],
            &settings(|v| v["fallback"] = json!("sharp_bilinear")),
        );
        assert_eq!(
            (sharp.k, sharp.internal, sharp.fit),
            (2, [420, 540], FitKind::Clamped)
        );
        // 1920/420 = 4.57 and 1080/540 = 2: the same image, now through the filter.
        assert!(sharp.sharp && sharp.scale == [2.; 2] && sharp.origin == [540, 0]);
        // An odd height leaves a fractional scale: 1081/541 < 2.
        let odd = fit(
            [1921, 1081],
            &settings(|v| v["fallback"] = json!("sharp_bilinear")),
        );
        assert_eq!((odd.k, odd.internal), (2, [420, 541]));
        assert!(odd.sharp && (odd.scale[0] - 1081. / 541.).abs() < 1e-12);
        let exact = odd.exact_origin([1921, 1081]);
        assert!((exact[0] - (1921. - 420. * odd.scale[0]) / 2.).abs() < 1e-9 && exact[1] == 0.);
        assert_eq!(odd.origin, [exact[0].floor() as i32, 0]);
        // Sharp-bilinear only replaces the letterbox bars; an unclamped fit stays nearest.
        let unclamped = fit(
            [1080, 1920],
            &settings(|v| v["fallback"] = json!("sharp_bilinear")),
        );
        assert!(!unclamped.sharp && unclamped.fit == FitKind::Integer);
    }

    /// A tap addresses the texel the compose displays under it, shifted by the
    /// compensation, and the bars address nothing.
    #[test]
    fn pixel_fit_coordinates_follow_the_displayed_texels_and_invert() {
        let settings = settings(|_| {});
        let surface = [1080, 1920];
        let fit = fit(surface, &settings);
        let target = fit.target();
        assert_eq!(target, [272, 482]);
        // Surface pixel 0 shows visible texel 0, which is target texel 1 (overscan).
        let first = fit
            .target_coordinate(surface, [0.5 / 1080., 0.5 / 1920.], [0.; 2])
            .unwrap();
        assert!((f64::from(first[0]) * 272. - 1.125).abs() < 1e-4);
        let shifted = fit
            .target_coordinate(surface, [0.5 / 1080., 0.5 / 1920.], [0.5, -0.25])
            .unwrap();
        assert!((f64::from(shifted[1]) * 482. - (1. + 0.125 - 0.25)).abs() < 1e-4);
        let back = fit.surface_coordinate(surface, first.map(f64::from), [0.; 2]);
        assert!((back[0] * 1080. - 0.5).abs() < 1e-3 && (back[1] * 1920. - 0.5).abs() < 1e-3);
        assert!(fit.target_coordinate(surface, [1., 0.5], [0.; 2]).is_none());
        // 1920x1080 clamps to 420x540 at k = 2 with 540-pixel bars.
        let wide = super::fit([1920, 1080], &settings);
        let bar = wide.target_coordinate([1920, 1080], [539.5 / 1920., 0.5], [0.; 2]);
        let inside = wide.target_coordinate([1920, 1080], [540.5 / 1920., 0.5], [0.; 2]);
        let far = wide.target_coordinate([1920, 1080], [1380.5 / 1920., 0.5], [0.; 2]);
        assert!(bar.is_none() && far.is_none() && inside.is_some());
        let resolved = wide.resolved([1920, 1080], &settings);
        assert_eq!(
            (resolved.viewport, resolved.internal, resolved.target),
            ([540, 0, 840, 1080], [420, 540], [422, 542])
        );
        // A cropping fit covers the whole surface.
        let crop = super::fit([1000, 1800], &settings).resolved([1000, 1800], &settings);
        assert_eq!(crop.viewport, [0, 0, 1000, 1800]);
    }

    #[test]
    fn pixel_fit_target_includes_overscan_and_follows_the_surface() {
        for overscan in 0..=4 {
            let settings = settings(|v| {
                v["overscan"] = json!(overscan);
                v["subpixel_compensation"] = json!(false);
            });
            let inputs = FitInputs::from(&settings);
            assert_eq!(fit([1080, 1920], &settings).overscan, overscan);
            assert_eq!(
                inputs.target_size([1080, 1920]),
                [270 + 2 * overscan, 480 + 2 * overscan]
            );
            assert_eq!(
                inputs.target_size([200, 300]),
                [240 + 2 * overscan, 480 + 2 * overscan]
            );
        }
    }

    #[test]
    fn pixel_receipt_reports_the_fit_and_the_world_height() {
        let outlined = settings(|v| v["outlines"] = json!({"enabled": true, "kernel": "square"}));
        let settings = settings(|_| {});
        let snap = PixelSnap {
            state: "snapped",
            residual: [0.25, -0.5],
        };
        let active = receipt(
            [1080, 1920],
            Some(&settings),
            true,
            123,
            &snap,
            false,
            false,
        );
        assert_eq!(active["active"], true);
        assert_eq!(active["k"], 4);
        assert_eq!(active["internal"], json!([270, 480]));
        assert_eq!(active["origin"], json!([0, 0]));
        assert_eq!(active["overscan"], 1);
        assert_eq!(active["fit"], "integer");
        assert_eq!(active["filter"], "nearest");
        assert_eq!(active["target_bytes"], 123);
        assert_eq!(active["snap"], "snapped");
        assert_eq!(active["residual"], json!([0.25, -0.5]));
        assert_eq!(
            active["outlines"],
            json!({"enabled": false, "prepass": null, "kernel": "cross", "crease": false}),
            "defaults report the disabled pass and no allocated prepass"
        );
        assert_eq!(
            receipt([1080, 1920], Some(&outlined), true, 0, &snap, true, true)["outlines"],
            json!({"enabled": true, "prepass": "mrt", "kernel": "square", "crease": true})
        );
        assert!((active["ortho_height"].as_f64().unwrap() - 480. * 0.0260417).abs() < 1e-12);
        assert!(
            receipt([1080, 1920], Some(&settings), false, 0, &snap, false, false)["ortho_height"]
                .is_null()
        );
        let off = receipt([1080, 1920], None, true, 0, &snap, false, false);
        assert_eq!(off["active"], false);
        assert!(off["k"].is_null());
    }

    /// A disabled `snap_camera` reads `off` in the capabilities receipt even for a
    /// perspective camera, the same precedence as the viewport mapping.
    #[test]
    fn pixel_receipt_reads_off_when_snap_camera_is_false_on_a_perspective_camera() {
        let settings = settings(|v| {
            v["snap_camera"] = json!(false);
            v["subpixel_compensation"] = json!(false);
        });
        let camera = super::super::camera::Camera {
            perspective: true,
            ..Default::default()
        };
        let (_, snap) = super::super::camera_snap::resolve_pixel(&camera, 0.0260417, false);
        let receipt = receipt([1080, 1920], Some(&settings), false, 0, &snap, false, false);
        assert_eq!(receipt["snap"], "off");
        assert_eq!(receipt["residual"], json!([0., 0.]));
    }

    fn view_bytes(surface: [u32; 2], hdr: bool, views: Value) -> u64 {
        let config = RenderPipeline::parse_value(json!({
            "hdr": if hdr { "required" } else { "off" },
            "pixel": {"pixel_world_size": 0.0260417, "min_internal": [240, 480], "max_internal": [420, 760]},
            "views": views,
        }))
        .unwrap();
        let key = AllocationKey::new(&config, surface, hdr, 2048);
        post::validate_allocation(&key, 2048).unwrap()
    }

    /// 295×639 plus a one-texel overscan, with no full-surface composition target.
    #[test]
    fn pixel_view_targets_stay_under_8_mib_at_1179_by_2556() {
        let config = RenderPipeline::parse_value(json!({
            "hdr": "off",
            "pixel": {"pixel_world_size": 0.0260417, "min_internal": [240, 480], "max_internal": [420, 760]},
        }))
        .unwrap();
        let key = AllocationKey::new(&config, [1179, 2556], false, 2048);
        assert_eq!(key.internal, [297, 641]);
        for hdr in [false, true] {
            let bytes = view_bytes([1179, 2556], hdr, json!([]));
            assert!(bytes < 8 * 1024 * 1024, "hdr {hdr}: {bytes}");
            // The composition target alone would be 1179 * 2556 * 4 = 12 MB.
            assert!(bytes < 1179 * 2556 * 4);
        }
        let with_views = view_bytes(
            [1179, 2556],
            false,
            json!([{"id": "mirror", "size": [96, 96], "pixel_rect": [8, 8, 96, 96]}]),
        );
        assert!(
            with_views < 8 * 1024 * 1024 && with_views > view_bytes([1179, 2556], false, json!([]))
        );
        // Same configuration with the block removed still pays for the full surface.
        let off = RenderPipeline::parse_value(json!({"hdr": "off"})).unwrap();
        let off_bytes =
            post::validate_allocation(&AllocationKey::new(&off, [1179, 2556], false, 2048), 4096)
                .unwrap();
        assert!(off_bytes > 8 * 1024 * 1024);
    }

    #[test]
    fn pixel_allocation_key_resizes_through_the_fit() {
        let config = RenderPipeline::parse_value(json!({
            "hdr": "off",
            "pixel": {"pixel_world_size": 0.0260417, "min_internal": [240, 480], "max_internal": [420, 760]},
        }))
        .unwrap();
        let key = AllocationKey::new(&config, [1080, 1920], false, 2048);
        assert_eq!(key.internal, [272, 482]);
        let resized = key.resized([540, 960]);
        assert_eq!(resized.surface, [540, 960]);
        assert_eq!(resized.internal, [272, 482]);
        assert_eq!(key.resized([1920, 1080]).internal, [422, 542]);
        assert_eq!(key.resized([200, 300]).internal, [242, 482]);
        assert_eq!(key.resized([1080, 1920]), key);
        // The fit inputs belong to the key: another minimum is another allocation.
        let other = RenderPipeline::parse_value(json!({
            "hdr": "off",
            "pixel": {"pixel_world_size": 0.0260417, "min_internal": [200, 400], "max_internal": [420, 760]},
        }))
        .unwrap();
        assert_ne!(AllocationKey::new(&other, [1080, 1920], false, 2048), key);
        // Pixel mode off keeps the internal image at the surface size.
        let off = AllocationKey::new(&RenderPipeline::default(), [1080, 1920], false, 2048);
        assert_eq!(
            (off.internal, off.resized([10, 20]).internal),
            ([1080, 1920], [10, 20])
        );
    }
}
