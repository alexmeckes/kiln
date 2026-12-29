//! Per-node GPU quad emission pass over resolved `NativeUi` nodes.

use super::GPU_UI_MAX_QUADS;
use super::emitter::{GpuQuadEmitter, TextEmitTarget};
use crate::*;

impl NativeUi {
    /// Emit the whole frame against one atlas generation. `false` when it cannot be drawn in one
    /// GPU pass: a glyph larger than the atlas, more glyphs than it holds, or too many quads.
    pub(super) fn emit_quads_from_nodes(
        &mut self,
        world: &EngineWorld,
        images: &NativeUiImages,
        size: [u32; 2],
        raster_size: [u32; 2],
        raster_scale: f32,
        options: &RasterOptions,
    ) -> Result<bool, String> {
        for retry in [false, true] {
            if retry {
                // The atlas filled up part-way, so earlier quads point at replaced glyphs.
                self.gpu_atlas.reset();
            }
            let generation = self.gpu_atlas.generation;
            self.gpu_atlas.rejected = false;
            self.gpu_quads.clear();
            self.gpu_textures.clear();
            self.gpu_texture_pages.clear();
            self.gpu_bitmap_text = false;
            self.emit_quads_once(world, images, size, raster_size, raster_scale, options)?;
            if self.gpu_atlas.rejected || self.gpu_quads.len() > GPU_UI_MAX_QUADS {
                return Ok(false);
            }
            if self.gpu_atlas.generation == generation {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn emit_quads_once(
        &mut self,
        world: &EngineWorld,
        images: &NativeUiImages,
        [width, height]: [u32; 2],
        [raster_width, raster_height]: [u32; 2],
        raster_scale: f32,
        options: &RasterOptions,
    ) -> Result<(), String> {
        enum PaintOrder<'a> {
            Direct(std::collections::btree_map::Iter<'a, String, Node>),
            Sorted(std::vec::IntoIter<(&'a String, &'a Node)>),
        }
        impl<'a> Iterator for PaintOrder<'a> {
            type Item = (&'a String, &'a Node);
            fn next(&mut self) -> Option<Self::Item> {
                match self {
                    Self::Direct(iter) => iter.next(),
                    Self::Sorted(iter) => iter.next(),
                }
            }
        }
        let uniform_z = self.nodes.values().next().is_none_or(|first| {
            self.nodes
                .values()
                .all(|n| n.resolved.z_index == first.resolved.z_index)
        });
        let ordered = if uniform_z {
            PaintOrder::Direct(self.nodes.iter())
        } else {
            let mut vec: Vec<_> = self.nodes.iter().collect();
            vec.sort_by_key(|(id, node)| (node.resolved.z_index, *id));
            PaintOrder::Sorted(vec.into_iter())
        };

        let raster = Raster {
            scale: raster_scale,
            options,
        };
        let mut bitmap_text = false;
        let focus_paint = self.painted_focus_id().map(str::to_owned);
        let mut emitter = GpuQuadEmitter {
            viewport: [raster_width, raster_height],
            raster,
            atlas: &mut self.gpu_atlas,
            quads: &mut self.gpu_quads,
            images,
            textures: &mut self.gpu_textures,
            texture_pages: &mut self.gpu_texture_pages,
            mask: None,
        };

        let result = canvas::with_text_scratch(|faces, outline| {
            for (id, node) in ordered {
                if !node.resolved.visible {
                    continue;
                }
                if node.text.bitmap.is_some() {
                    bitmap_text = true;
                }
                let inherited = stylized::inherited_offset(node, &self.nodes);
                let base_rect = stylized::face_rect(node.resolved.rect, None, inherited);
                let face_rect =
                    stylized::face_rect(node.resolved.rect, node.paint.as_ref(), inherited);
                let paint_clip = node.resolved.paint_clip.unwrap_or(node.resolved.clip);
                let corner_radius = node
                    .resolved
                    .clip_masks
                    .first()
                    .map_or(0.0, |mask| match mask.shape {
                        engine_features::UiMask::RoundedRect { radius } => radius,
                        _ => 0.0,
                    });
                emitter.mask = (corner_radius > 0.).then_some((node.resolved.rect, corner_radius));
                let face_layers = node.resolved.visual.as_ref().is_some_and(|v| {
                    v.paints().any(|p| {
                        p.face_image.is_some() || p.face_offset.is_some() || p.face_inset.is_some()
                    })
                });
                if face_layers && let Some(image) = &node.resolved.image {
                    emitter.emit_image_layers(image, base_rect, paint_clip);
                }
                if face_rect[2] <= 0. || face_rect[3] <= 0. {
                    continue;
                }
                let (border_width, border_color) = if let Some(paint) = &node.paint {
                    (
                        paint
                            .border_width
                            .unwrap()
                            .min(face_rect[2] / 2.)
                            .min(face_rect[3] / 2.),
                        paint.border_color.unwrap(),
                    )
                } else {
                    (0.0, [0.; 4])
                };
                emitter.push_box(
                    face_rect,
                    paint_clip,
                    node.ui.background,
                    [0.; 4],
                    corner_radius,
                    0.,
                );
                if !face_layers && let Some(image) = &node.resolved.image {
                    emitter.emit_image_layers(image, base_rect, paint_clip);
                }

                if let Some(progress) = &node.resolved.progress {
                    let [x, y, w, h] = progress.rect;
                    emitter.push_solid(
                        [node.resolved.rect[0] + x, node.resolved.rect[1] + y, w, h],
                        node.resolved.clip,
                        progress.color,
                    );
                }
                // Over the background and the progress bar, as the CPU raster paints it.
                emitter.push_box(
                    face_rect,
                    paint_clip,
                    [0.; 4],
                    border_color,
                    corner_radius,
                    border_width,
                );
                if let Some(image) = node.paint.as_ref().and_then(|p| p.face_image.as_ref()) {
                    emitter.emit_image_layers(
                        &image.resolve([face_rect[2], face_rect[3]]),
                        face_rect,
                        paint_clip,
                    );
                }

                let own_offset = node
                    .paint
                    .as_ref()
                    .and_then(|p| p.face_offset)
                    .unwrap_or([0.; 2]);
                let origin = [base_rect[0] + own_offset[0], base_rect[1] + own_offset[1]];

                for (cell, text) in &node.collection_cells {
                    if text.bitmap.is_some() {
                        bitmap_text = true;
                    }
                    let r = [
                        origin[0] + cell.rect[0],
                        origin[1] + cell.rect[1],
                        cell.rect[2],
                        cell.rect[3],
                    ];
                    let c = node.resolved.clip;
                    let left = r[0].max(c[0]);
                    let top = r[1].max(c[1]);
                    let clip = [
                        left,
                        top,
                        (r[0] + r[2]).min(c[0] + c[2]).max(left) - left,
                        (r[1] + r[3]).min(c[1] + c[3]).max(top) - top,
                    ];
                    if let Some(p) = &cell.presentation {
                        let tint = |mut color: [f32; 4]| {
                            color[3] *= p.opacity;
                            color
                        };
                        let face = stylized::face_rect(r, Some(&p.paint), [0.; 2]);
                        let clip = paint_clip;
                        if face[2] <= 0. || face[3] <= 0. {
                            continue;
                        }
                        let b = p
                            .paint
                            .border_width
                            .unwrap()
                            .min(face[2] * 0.5)
                            .min(face[3] * 0.5);
                        emitter.push_box(
                            face,
                            clip,
                            tint(p.paint.background.unwrap()),
                            tint(p.paint.border_color.unwrap()),
                            0.0,
                            b,
                        );
                        if let Some(image) = &p.paint.face_image {
                            let mut resolved = image.resolve([face[2], face[3]]);
                            resolved.tint[3] *= p.opacity;
                            for overlay in &mut resolved.overlays {
                                overlay.tint[3] *= p.opacity;
                            }
                            emitter.emit_image_layers(&resolved, face, clip);
                        }
                        let offset = p.paint.face_offset.unwrap_or([0.; 2]);
                        let content = [r[0] + offset[0], r[1] + offset[1], r[2], r[3]];
                        if let Some(image) = &p.image {
                            let mut tinted = image.clone();
                            tinted.tint[3] *= p.opacity;
                            for overlay in &mut tinted.overlays {
                                overlay.tint[3] *= p.opacity;
                            }
                            emitter.emit_image_layers(&tinted, content, clip);
                        }
                        for part in &p.texts {
                            if part.text.bitmap.is_some() {
                                bitmap_text = true;
                            }
                            let mut part_text = part.text.clone();
                            for f in &mut part_text.fragments {
                                f.color[3] *= p.opacity;
                            }
                            if let Some(s) = &mut part_text.shaped {
                                for g in &mut s.glyphs {
                                    g.color[3] *= p.opacity;
                                }
                                for d in &mut s.decorations {
                                    d.color[3] *= p.opacity;
                                }
                            }
                            if let Some(bitmap) = &mut part_text.bitmap {
                                for g in &mut bitmap.glyphs {
                                    g.color[3] *= p.opacity;
                                }
                            }
                            emitter.emit_styled_text_with_scratch(
                                &part_text,
                                TextEmitTarget {
                                    world,
                                    id,
                                    origin: [content[0] + part.rect[0], content[1] + part.rect[1]],
                                    clip_pt: clip,
                                    paint: Some(&p.paint),
                                },
                                faces,
                                outline,
                            )?;
                        }
                        continue;
                    }
                    if cell.selected {
                        emitter.push_solid(r, clip, [0.16, 0.36, 0.52, 1.]);
                    }
                    if cell.focused {
                        emitter.push_solid([r[0], r[1], r[2], 1.], clip, ui_accent());
                    }
                    emitter.emit_styled_text_with_scratch(
                        text,
                        TextEmitTarget {
                            world,
                            id,
                            origin: [r[0], r[1]],
                            clip_pt: clip,
                            paint: node.paint.as_ref(),
                        },
                        faces,
                        outline,
                    )?;
                }

                if focus_paint.as_ref() == Some(id) {
                    if let Some(option) = node.option {
                        let row_height = node.text.size[1] / node.text.line_count.max(1) as f32;
                        emitter.push_solid(
                            [
                                origin[0],
                                origin[1] + option as f32 * row_height,
                                node.resolved.rect[2],
                                row_height,
                            ],
                            node.resolved.clip,
                            [0.3, 0.8, 1., 0.15],
                        );
                    }
                    if let Some((cursor, anchor)) = node.selection {
                        let caret = caret_position_with_faces(&node.text, cursor, faces)?;
                        let other = caret_position_with_faces(&node.text, anchor, faces)?;
                        if caret[1] == other[1] && cursor != anchor {
                            emitter.push_solid(
                                [
                                    origin[0] + caret[0].min(other[0]),
                                    origin[1] + caret[1],
                                    (caret[0] - other[0]).abs(),
                                    caret[2],
                                ],
                                node.resolved.clip,
                                [0.3, 0.8, 1., 0.3],
                            );
                        }
                        emitter.push_solid(
                            [origin[0] + caret[0], origin[1] + caret[1], 1., caret[2]],
                            node.resolved.clip,
                            ui_accent(),
                        );
                    }
                }

                emitter.emit_styled_text_with_scratch(
                    &node.text,
                    TextEmitTarget {
                        world,
                        id,
                        origin,
                        clip_pt: paint_clip,
                        paint: node.paint.as_ref(),
                    },
                    faces,
                    outline,
                )?;

                if let Some(engine_features::UiValue::Number(value)) = self.widgets.value(id)
                    && let Some(UiWidget {
                        control: engine_features::UiWidgetKind::Slider { min, max, .. },
                        ..
                    }) = world.get::<UiWidget>(id)
                {
                    let [x, y, w, h] = node.resolved.rect;
                    emitter.push_solid(
                        [x, y + h - 5., w, 4.],
                        node.resolved.clip,
                        [0.2, 0.2, 0.2, 1.],
                    );
                    emitter.push_solid(
                        [x, y + h - 5., w * ((value - min) / (max - min)) as f32, 4.],
                        node.resolved.clip,
                        ui_accent(),
                    );
                }

                if focus_paint.as_ref() == Some(id) && node.paint.is_none() {
                    emitter.push_box(
                        node.resolved.rect,
                        node.resolved.clip,
                        [0.; 4],
                        [0.3, 0.8, 1., 1.],
                        0.0,
                        2.0,
                    );
                }
            }

            emitter.mask = None;
            if let Some(feedback) = &self.drag.feedback {
                let clip = [0., 0., width as f32, height as f32];
                if let Some(target) = &feedback.target {
                    emitter.push_solid(target.marker, clip, [0.2, 0.9, 0.6, 0.6]);
                }
                emitter.push_solid(feedback.ghost, clip, [0.06, 0.1, 0.16, 0.95]);
                let text =
                    measure_ui_text(&UiText::default(), &feedback.caption, 14., [1.; 4], 232.)?;
                emitter.emit_text_colored(
                    &text,
                    [feedback.ghost[0] + 4., feedback.ghost[1] + 4.],
                    feedback.ghost,
                    None,
                    faces,
                    outline,
                )?;
            }

            Ok(())
        });
        self.gpu_bitmap_text = bitmap_text;
        result
    }
}
