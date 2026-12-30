//! Measurements refer to a completed native image. Geometry bounds the sample,
//! but neither a projected rectangle nor an authored color proves readability.
use super::*;
use engine_desktop::{
    native_capture::{CaptureProbe, InspectedFrame},
    native_ui::UiInspection,
    screen_report::{CameraSpec, EntityVisibility, project_entity},
};

pub(super) struct Element {
    rect: [f32; 4],
    full: bool,
    pixels: u32,
    covered: f64,
    text: Option<Text>,
}

struct Text {
    value: String,
    fits: bool,
    font: f32,
    contrast: Option<f64>,
}

fn luminance(pixel: &[u8]) -> f64 {
    static LINEAR: std::sync::OnceLock<[f64; 256]> = std::sync::OnceLock::new();
    let table = LINEAR.get_or_init(|| {
        std::array::from_fn(|i| {
            let v = i as f64 / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                glam::DVec3::splat((v + 0.055) / 1.055).powf(2.4).x
            }
        })
    });
    table[pixel[0] as usize] * 0.2126
        + table[pixel[1] as usize] * 0.7152
        + table[pixel[2] as usize] * 0.0722
}

/// Use the lower decile of contrast over glyph interiors. Sampling each
/// painted pixel against the same pixel with the glyphs omitted includes
/// translucent panels, gradients, artwork and opaque objects above the label.
fn contrast(rgba: &[u8], background: &[u8], glyphs: &[u8]) -> Option<f64> {
    let mut histogram = [0u32; 2101];
    let mut count = 0;
    let cut = (*glyphs.iter().max()? as u16 * 3 / 4).max(1) as u8;
    for ((a, b), alpha) in rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(background.as_chunks::<4>().0.iter())
        .zip(glyphs)
    {
        if *alpha < cut {
            continue;
        }
        let (a, b) = (luminance(a), luminance(b));
        let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
        histogram[((ratio * 100.).round() as usize).min(2100)] += 1;
        count += 1;
    }
    if count == 0 {
        return None;
    }
    let mut cumulative = 0;
    histogram
        .iter()
        .position(|n| {
            cumulative += n;
            cumulative * 10 >= count
        })
        .map(|i| i as f64 / 100.)
}

fn ui(info: &UiInspection, rgba: &[u8]) -> Element {
    Element {
        rect: info.clip,
        full: info
            .clip
            .iter()
            .zip(info.rect)
            .all(|(a, b)| (a - b).abs() <= 0.5),
        pixels: if info.visible { info.visible_pixels } else { 0 },
        covered: info.occluded_percent,
        text: Some(Text {
            value: info.text.clone(),
            fits: info.text_fits,
            font: info.font_px,
            contrast: contrast(rgba, &info.without_text, &info.glyph_alpha),
        }),
    }
}

pub(super) fn elements(
    project: &Project,
    engine: &engine_core::Engine,
    frame: &InspectedFrame,
    viewport: [u32; 2],
) -> Result<BTreeMap<String, Element>, CliError> {
    let mut out = BTreeMap::new();
    for (id, probe) in &frame.probes {
        if let CaptureProbe::Ui(info) = probe {
            out.insert(id.clone(), ui(info, &frame.capture.frame.rgba));
        }
    }
    if out.len() == frame.probes.len() {
        return Ok(out);
    }
    let camera =
        CameraSpec::from_json(&frame.capture.receipt["camera"]).map_err(crate::runtime_error)?;
    let mut history = engine_runtime::presentation::PresentationHistory::default();
    history.set_enabled(true, engine);
    let sample = history
        .sample(engine, 1., true)
        .map_err(crate::runtime_error)?;
    let projected =
        crate::see::collect_world_entities(&|id| project.asset_bytes(id), &sample.entities, None);
    for item in projected {
        let Some(CaptureProbe::World {
            contribution,
            isolated,
        }) = frame.probes.get(&item.entity_id)
        else {
            continue;
        };
        let p = project_entity(&camera, viewport, &item);
        let [x, y, w, h] = p.pixel_rect;
        let mut expected = 0u32;
        let mut pixels = 0u32;
        for row in (y.floor() as u32)..((y + h).ceil() as u32).min(viewport[1]) {
            for col in (x.floor() as u32)..((x + w).ceil() as u32).min(viewport[0]) {
                let i = (row * viewport[0] + col) as usize;
                if isolated[i] != 0 {
                    expected += 1;
                    pixels += u32::from(contribution[i] != 0);
                }
            }
        }
        out.insert(
            item.entity_id,
            Element {
                rect: p.pixel_rect,
                full: p.visibility == EntityVisibility::Visible,
                pixels,
                covered: if expected == 0 {
                    100.
                } else {
                    100. * f64::from(expected - pixels) / f64::from(expected)
                },
                text: None,
            },
        );
    }
    Ok(out)
}

fn overlap([x, y, w, h]: [f32; 4], [a, b, c, d]: [f32; 4]) -> f64 {
    let width = ((x + w).min(a + c) - x.max(a)).max(0.);
    let height = ((y + h).min(b + d) - y.max(b)).max(0.);
    let smaller = (w * h).min(c * d);
    if smaller <= 0. {
        100.
    } else {
        100. * f64::from(width * height / smaller)
    }
}

pub(super) fn check(
    rule: &Rule,
    elements: &BTreeMap<String, Element>,
    viewport: [u32; 2],
) -> Value {
    let mut row = json!({"rule":rule,"passed":false});
    let Some(el) = elements.get(rule.entity()) else {
        row["reason"] = json!("missing_element");
        return row;
    };
    row["rect"] = json!(el.rect);
    row["visible_pixels"] = json!(el.pixels);
    row["occlusion_percent"] = json!(el.covered);
    row["fully_in_frame"] = json!(el.full);
    let failure = if el.pixels == 0 {
        Some("not_visible")
    } else {
        match rule {
            Rule::Visible {
                min_pixels,
                fully_in_frame,
                ..
            } => {
                if *fully_in_frame && !el.full {
                    Some("clipped")
                } else if el.pixels < *min_pixels {
                    Some("too_few_pixels")
                } else {
                    None
                }
            }
            Rule::Unobstructed {
                max_occlusion_percent,
                ..
            } => (el.covered > *max_occlusion_percent).then_some("occluded"),
            Rule::NoOverlap {
                other,
                max_overlap_percent,
                ..
            } => {
                if let Some(other) = elements.get(other).filter(|v| v.pixels > 0) {
                    let percent = overlap(el.rect, other.rect);
                    row["overlap_percent"] = json!(percent);
                    (percent > *max_overlap_percent).then_some("overlap")
                } else {
                    Some("other_not_visible")
                }
            }
            Rule::Inside { rect, .. } => {
                let [x, y, w, h] = el.rect;
                let [vw, vh] = viewport.map(|n| n as f32);
                (!el.full
                    || x + 0.5 < rect[0] * vw
                    || y + 0.5 < rect[1] * vh
                    || x + w > (rect[0] + rect[2]) * vw + 0.5
                    || y + h > (rect[1] + rect[3]) * vh + 0.5)
                    .then_some("outside_region")
            }
            Rule::Readable {
                min_font_px,
                min_contrast,
                contains,
                ..
            } => {
                if let Some(t) = &el.text {
                    row["text"] = json!(t.value.chars().take(128).collect::<String>());
                    row["font_px"] = json!(t.font);
                    row["contrast"] = json!(t.contrast);
                    if t.value.trim().is_empty() || t.contrast.is_none() {
                        Some("no_glyphs")
                    } else if !t.fits {
                        Some("text_clipped_or_missing_glyphs")
                    } else if t.font < *min_font_px {
                        Some("font_too_small")
                    } else if t.contrast.is_none_or(|c| c < *min_contrast || c <= 1.) {
                        Some("low_contrast")
                    } else if contains.as_ref().is_some_and(|s| !t.value.contains(s)) {
                        Some("missing_text")
                    } else {
                        None
                    }
                } else {
                    Some("not_text")
                }
            }
        }
    };
    if let Some(reason) = failure {
        row["reason"] = json!(reason)
    } else {
        row["passed"] = json!(true)
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn contrast_sees_covered_glyphs_and_ignores_empty_padding() {
        let white = [255, 255, 255, 255];
        let black = [0, 0, 0, 255];
        assert_eq!(contrast(&white, &black, &[0]), None);
        assert_eq!(contrast(&white, &black, &[255]), Some(21.));
        assert_eq!(contrast(&black, &black, &[255]), Some(1.));
        let mut pixels = white.repeat(10);
        pixels[0..4].copy_from_slice(&black);
        assert_eq!(contrast(&pixels, &black.repeat(10), &[255; 10]), Some(1.));
        assert_eq!(overlap([0., 0., 10., 10.], [5., 0., 10., 10.]), 50.);
    }
}
