//! Presentation-only copies; no hit rectangles or authoritative state are changed.
use super::*;
pub(super) fn inherited_offset(node: &Node, nodes: &BTreeMap<String, Node>) -> [f32; 2] {
    let mut result = [0.; 2];
    for id in &node.resolved.face_chain {
        if let Some(offset) = nodes
            .get(id)
            .and_then(|n| n.paint.as_ref())
            .and_then(|p| p.face_offset)
        {
            result[0] += offset[0];
            result[1] += offset[1];
        }
    }
    result
}
pub(super) fn face_rect(
    mut rect: [f32; 4],
    paint: Option<&engine_features::UiPaint>,
    offset: [f32; 2],
) -> [f32; 4] {
    rect[0] += offset[0];
    rect[1] += offset[1];
    if let Some(paint) = paint {
        let [t, r, b, l] = paint.face_inset.unwrap_or([0.; 4]);
        let [x, y] = paint.face_offset.unwrap_or([0.; 2]);
        rect[0] += l + x;
        rect[1] += t + y;
        rect[2] -= l + r;
        rect[3] -= t + b;
    }
    rect
}
impl Canvas<'_> {
    #[cfg(test)]
    pub(super) fn bitmap(
        &mut self,
        text: &engine_features::UiBitmapTextReport,
        images: &NativeUiImages,
        origin: [f32; 2],
        clip: [f32; 4],
    ) -> Result<(), String> {
        self.bitmap_colored(text, images, origin, clip, false, None)
    }
    #[cfg(test)]
    fn bitmap_mode(
        &mut self,
        text: &engine_features::UiBitmapTextReport,
        images: &NativeUiImages,
        origin: [f32; 2],
        clip: [f32; 4],
        solid: bool,
    ) -> Result<(), String> {
        self.bitmap_colored(text, images, origin, clip, solid, None)
    }
    fn bitmap_colored(
        &mut self,
        text: &engine_features::UiBitmapTextReport,
        images: &NativeUiImages,
        origin: [f32; 2],
        clip: [f32; 4],
        solid: bool,
        color_override: Option<[f32; 4]>,
    ) -> Result<(), String> {
        let atlas = images
            .get(&text.texture)
            .ok_or("Bitmap font atlas was not admitted")?;
        if atlas.is_placeholder() {
            return Ok(()); // a degraded atlas paints nothing (F5)
        }
        if [atlas.width, atlas.height] != text.size {
            return Err("Bitmap atlas dimensions differ".into());
        }
        let linear = !solid && self.raster.linear(&text.texture);
        let clip_raster = self.raster.rect(clip);
        let origin = origin.map(|v| (v + 0.5).floor());
        let scale = f32::from(text.scale);
        for glyph in &text.glyphs {
            let tint = color_override.unwrap_or(glyph.color);
            let rect = [
                (origin[0] + glyph.position[0] + 0.5).floor(),
                (origin[1] + glyph.position[1] + 0.5).floor(),
                glyph.source[2] as f32 * scale,
                glyph.source[3] as f32 * scale,
            ];
            self.blit_quad(
                canvas::QuadBlitSpec {
                    image: atlas,
                    source: glyph.source.map(|v| v as f32),
                    rect,
                    tint,
                    linear,
                    solid,
                },
                clip_raster,
            );
        }
        Ok(())
    }
    pub(super) fn styled_text(
        &mut self,
        text: &UiTextReport,
        owner: (&EngineWorld, &str),
        images: &NativeUiImages,
        origin: [f32; 2],
        clip: [f32; 4],
        paint: Option<&engine_features::UiPaint>,
    ) -> Result<(), String> {
        let (world, id) = owner;
        let mut copies = Vec::new();
        if let Some(paint) = paint {
            let outline = paint
                .text_outline
                .as_ref()
                .map(|o| o.offsets())
                .unwrap_or_default();
            if let Some(shadow) = &paint.text_shadow
                && shadow.offset != [0; 2]
            {
                for offset in std::iter::once([0, 0]).chain(outline.iter().copied()) {
                    copies.push((
                        [
                            offset[0] + i32::from(shadow.offset[0]),
                            offset[1] + i32::from(shadow.offset[1]),
                        ],
                        shadow.color,
                    ));
                }
            }
            if let Some(effect) = &paint.text_outline {
                for offset in outline {
                    copies.push((offset, effect.color));
                }
            }
        }
        if let Some(bitmap) = &text.bitmap {
            for (offset, color) in copies {
                self.bitmap_colored(
                    bitmap,
                    images,
                    [origin[0] + offset[0] as f32, origin[1] + offset[1] as f32],
                    clip,
                    true,
                    Some(color),
                )?;
            }
            self.bitmap_colored(bitmap, images, origin, clip, false, None)
        } else if let Some(shaped) = &text.shaped {
            let options = world
                .get::<UiText>(id)
                .and_then(|t| t.shaping.as_ref())
                .ok_or("Shaped native text has no font binding")?;
            let packet = world
                .get::<engine_features::UiFont>(&options.font)
                .ok_or("Shaped native font missing")?;
            let bytes = engine_features::decode_font(packet)?;
            let face = Face::parse(&bytes, 0).map_err(|e| e.to_string())?;
            let font_id = canvas::external_font_id(&packet.sha256);
            let aliased = self.raster.aliased(&text.font);
            canvas::with_text_scratch(|_, outline| {
                for (offset, color) in copies {
                    self.shaped_colored(
                        shaped,
                        canvas::ShapedTextArgs {
                            face: &face,
                            font_id,
                            origin: [origin[0] + offset[0] as f32, origin[1] + offset[1] as f32],
                            clip,
                            aliased,
                            color_override: Some(color),
                        },
                        outline,
                    )?;
                }
                self.shaped_colored(
                    shaped,
                    canvas::ShapedTextArgs {
                        face: &face,
                        font_id,
                        origin,
                        clip,
                        aliased,
                        color_override: None,
                    },
                    outline,
                )
            })
        } else {
            canvas::with_text_scratch(|faces, outline| {
                for (offset, color) in copies {
                    self.text_colored(
                        text,
                        [origin[0] + offset[0] as f32, origin[1] + offset[1] as f32],
                        clip,
                        Some(color),
                        faces,
                        outline,
                    )?;
                }
                self.text_colored(text, origin, clip, None, faces, outline)
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bitmap_nearest_blocks_and_face_geometry_are_paint_only() {
        let text = engine_features::UiBitmapTextReport {
            font: "fixture".into(),
            texture: "atlas".into(),
            size: [1, 1],
            scale: 2,
            glyphs: vec![engine_features::UiBitmapGlyphReport {
                source: [0, 0, 1, 1],
                position: [1., 1.],
                color: [1.; 4],
            }],
        };
        let images = BTreeMap::from([(
            "atlas".into(),
            std::sync::Arc::new(NativeUiImage {
                width: 1,
                height: 1,
                rgba: vec![255, 128, 0, 255],
            }),
        )]);
        let mut rgba = vec![0; 6 * 6 * 4];
        Canvas {
            masks: &[],
            width: 6,
            height: 6,
            pixels: &mut rgba,
            raster: Raster::PLAIN,
            dirty_clip: None,
        }
        .bitmap(&text, &images, [0., 0.], [0., 0., 6., 6.])
        .unwrap();
        for y in 0..6 {
            for x in 0..6 {
                let pixel = &rgba[(y * 6 + x) * 4..(y * 6 + x + 1) * 4];
                assert_eq!(
                    pixel,
                    if (1..3).contains(&x) && (1..3).contains(&y) {
                        &[255, 128, 0, 255]
                    } else {
                        &[0, 0, 0, 0]
                    }
                );
            }
        }
        let rect = [10., 20., 30., 40.];
        let paint = engine_features::UiPaint {
            face_inset: Some([1., -1., 3., -1.]),
            face_offset: Some([0., 2.]),
            ..Default::default()
        };
        assert_eq!(
            face_rect(rect, Some(&paint), [3., -2.]),
            [12., 21., 32., 36.]
        );
        assert_eq!(rect, [10., 20., 30., 40.]);
    }
    #[test]
    fn bitmap_effects_use_alpha_silhouette_and_fill_preserves_atlas_rgb() {
        let mut text = engine_features::UiBitmapTextReport {
            font: "fixture".into(),
            texture: "atlas".into(),
            size: [1, 1],
            scale: 1,
            glyphs: vec![engine_features::UiBitmapGlyphReport {
                source: [0, 0, 1, 1],
                position: [0., 0.],
                color: [0., 0., 1., 1.],
            }],
        };
        let images = BTreeMap::from([(
            "atlas".into(),
            std::sync::Arc::new(NativeUiImage {
                width: 1,
                height: 1,
                rgba: vec![255, 0, 0, 255],
            }),
        )]);
        let mut rgba = vec![0; 8];
        let mut canvas = Canvas {
            masks: &[],
            width: 2,
            height: 1,
            pixels: &mut rgba,
            raster: Raster::PLAIN,
            dirty_clip: None,
        };
        canvas
            .bitmap_mode(&text, &images, [0., 0.], [0., 0., 2., 1.], true)
            .unwrap();
        text.glyphs[0].color = [1.; 4];
        canvas
            .bitmap(&text, &images, [1., 0.], [0., 0., 2., 1.])
            .unwrap();
        assert_eq!(rgba, vec![0, 0, 255, 255, 255, 0, 0, 255]);
    }
    #[test]
    fn integer_grid_expansion_keeps_uniform_blocks_and_transparent_remainder() {
        let frame = NativeUiFrame {
            bitmap_text: false,
            width: 1,
            height: 1,
            rgba: vec![255, 0, 0, 255],
            raster_scale: 1.,
            paint_key: [0; 32],
            bleed: None,
            layout: UiLayoutReport {
                grid: Some(engine_features::UiGridReport {
                    divisor: 2,
                    viewport: [1., 1.],
                    origin: [1, 0],
                    points_per_unit: 1.,
                }),
                viewport: [1., 1.],
                elements: BTreeMap::new(),
                focus_order: vec![],
                diagnostics: vec![],
                routing: Default::default(),
                popups: BTreeMap::new(),
                popup_hover_surfaces: BTreeMap::new(),
            },
        };
        let rgba = frame.surface_rgba([4, 3]).unwrap();
        for y in 0..3 {
            for x in 0..4 {
                let pixel = &rgba[(y * 4 + x) * 4..(y * 4 + x + 1) * 4];
                assert_eq!(
                    pixel,
                    if y < 2 && (1..3).contains(&x) {
                        &[255, 0, 0, 255]
                    } else {
                        &[0, 0, 0, 0]
                    }
                );
            }
        }
    }
}
