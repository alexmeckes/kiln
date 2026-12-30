//! Repaint selected layers of a completed, unit-scale offscreen frame.
//! Nothing in here changes the retained frame or runs in the live player.
use super::*;
use paint::{Layer, PaintSurface};

pub struct UiInspection {
    pub rect: [f32; 4],
    pub clip: [f32; 4],
    pub visible: bool,
    pub painted_pixels: u32,
    pub visible_pixels: u32,
    pub occluded_percent: f64,
    pub text: String,
    pub font_px: f32,
    pub text_fits: bool,
    /// Coverage of the actual clipped glyphs, before higher layers are painted.
    pub glyph_alpha: Vec<u8>,
    /// Identical overlay except for the selected node's text.
    pub without_text: Vec<u8>,
}

impl NativeUi {
    /// Probe the last unit-scale offscreen paint, including masks, z order,
    /// transparent panels and integer grid expansion. A transparent container
    /// does not occlude its children just because their rectangles intersect.
    pub fn inspect_paint(
        &self,
        world: &EngineWorld,
        images: &NativeUiImages,
        surface: [u32; 2],
        id: &str,
        measure_text: bool,
    ) -> Result<Option<UiInspection>, String> {
        let Some(node) = self.nodes.get(id) else {
            return Ok(None);
        };
        let frame = &self.frame;
        if frame.raster_scale != 1.
            || surface_oversized(surface)
            || frame.rgba.len() != frame.width as usize * frame.height as usize * 4
        {
            return Err("UI probes require a unit-scale native offscreen paint".into());
        }
        let z = node.resolved.z_index;
        let paint = |select: &dyn Fn(&str, i32) -> Layer| -> Result<Vec<u8>, String> {
            let mut scratch = frame.clone();
            scratch.rgba.fill(0);
            self.paint_layers(
                world,
                images,
                [frame.width, frame.height],
                PaintSurface {
                    size: [frame.width, frame.height],
                    scale: 1.,
                    options: &RasterOptions::default(),
                    pixels: &mut scratch.rgba,
                    dirty_clip: None,
                },
                select,
            )?;
            if scratch.layout.grid.is_none() && [scratch.width, scratch.height] == surface {
                Ok(scratch.rgba)
            } else {
                scratch.surface_rgba(surface)
            }
        };
        let only = paint(&|key, _| if key == id { Layer::All } else { Layer::Skip })?;
        let above = paint(&|key, depth| {
            if (depth, key) > (z, id) {
                Layer::All
            } else {
                Layer::Skip
            }
        })?;
        let mut painted_pixels = 0;
        let mut visible_pixels = 0;
        let mut area = 0u64;
        let mut covered = 0u64;
        for (base, top) in only
            .as_chunks::<4>()
            .0
            .iter()
            .zip(above.as_chunks::<4>().0.iter())
        {
            if base[3] == 0 {
                continue;
            }
            painted_pixels += 1;
            let alpha = u64::from(base[3]);
            area += alpha;
            covered += alpha * u64::from(top[3]);
            if alpha * (255 - u64::from(top[3])) >= 255 {
                visible_pixels += 1;
            }
        }
        drop(only);
        drop(above);
        let (glyph_alpha, without_text) = if measure_text {
            let alpha = paint(&|key, _| {
                if key == id {
                    Layer::TextOnly
                } else {
                    Layer::Skip
                }
            })?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[3])
            .collect();
            let without = paint(&|key, _| {
                if key == id {
                    Layer::WithoutText
                } else {
                    Layer::All
                }
            })?;
            (alpha, without)
        } else {
            (vec![], vec![])
        };
        let (k, origin) = frame.layout.grid.as_ref().map_or((1., [0., 0.]), |g| {
            (g.divisor as f32, g.origin.map(|v| v as f32))
        });
        let convert = |[x, y, w, h]: [f32; 4]| [x * k + origin[0], y * k + origin[1], w * k, h * k];
        let text = &node.text;
        let clip = node.resolved.clip;
        let rect = node.resolved.rect;
        let fits = !text.truncated
            && text.missing_glyphs == 0
            && (0..2).all(|n| text.size[n] <= clip[n + 2] + 0.5 && clip[n] <= rect[n] + 0.5);
        Ok(Some(UiInspection {
            rect: convert(rect),
            clip: convert(clip),
            visible: node.resolved.visible,
            painted_pixels,
            visible_pixels,
            occluded_percent: if area == 0 {
                100.
            } else {
                100. * covered as f64 / (255. * area as f64)
            },
            text: text.plain_text.clone(),
            font_px: k * text
                .fragments
                .iter()
                .filter(|f| !f.text.trim().is_empty())
                .map(|f| f.font_size)
                .reduce(f32::min)
                .unwrap_or(node.ui.font_size),
            text_fits: fits,
            glyph_alpha,
            without_text,
        }))
    }
}
