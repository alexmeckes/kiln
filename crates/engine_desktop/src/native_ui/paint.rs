//! Z-ordered UI node, collection cell, text, focus, and drag-feedback pixel rasterization.
use super::*;

impl NativeUi {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_frame_pixels(
        &self,
        world: &EngineWorld,
        images: &NativeUiImages,
        [width, height]: [u32; 2],
        [raster_width, raster_height]: [u32; 2],
        raster_scale: f32,
        options: &RasterOptions,
        pixels: &mut [u8],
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
        let mut canvas = Canvas {
            masks: &[],
            width: raster_width,
            height: raster_height,
            pixels,
            raster: Raster {
                scale: raster_scale,
                options,
            },
        };
        for (id, node) in ordered {
            canvas.masks = &node.resolved.clip_masks;
            if !node.resolved.visible {
                continue;
            }
            let inherited = stylized::inherited_offset(node, &self.nodes);
            let base_rect = stylized::face_rect(node.resolved.rect, None, inherited);
            let face_rect = stylized::face_rect(node.resolved.rect, node.paint.as_ref(), inherited);
            let paint_clip = node.resolved.paint_clip.unwrap_or(node.resolved.clip);
            // Opting into any face field creates the new stationary base.
            // Legacy images retain their existing background/image blend order.
            let face_layers = node.resolved.visual.as_ref().is_some_and(|v| {
                v.paints().any(|p| {
                    p.face_image.is_some() || p.face_offset.is_some() || p.face_inset.is_some()
                })
            });
            if face_layers && let Some(image) = &node.resolved.image {
                canvas.image_layers(image, images, base_rect, paint_clip);
            }
            if face_rect[2] <= 0. || face_rect[3] <= 0. {
                continue;
            }
            canvas.rect(face_rect, paint_clip, node.ui.background);
            if !face_layers && let Some(image) = &node.resolved.image {
                canvas.image_layers(image, images, base_rect, paint_clip);
            }
            if let Some(progress) = &node.resolved.progress {
                let [x, y, w, h] = progress.rect;
                canvas.rect(
                    [node.resolved.rect[0] + x, node.resolved.rect[1] + y, w, h],
                    node.resolved.clip,
                    progress.color,
                );
            }
            if node.resolved.viewport.is_some() {
                canvas.clear_region(node.resolved.rect, node.resolved.clip);
            }
            if let Some(paint) = &node.paint {
                let [x, y, w, h] = face_rect;
                let b = paint.border_width.unwrap().min(w / 2.).min(h / 2.);
                let border_color = paint.border_color.unwrap();
                if b > 0. && border_color[3] > 0. {
                    for rect in [
                        [x, y, w, b],
                        [x, y + h - b, w, b],
                        [x, y + b, b, h - 2. * b],
                        [x + w - b, y + b, b, h - 2. * b],
                    ] {
                        canvas.rect(rect, paint_clip, border_color);
                    }
                }
            }
            if let Some(image) = node.paint.as_ref().and_then(|p| p.face_image.as_ref()) {
                canvas.image_layers(
                    &image.resolve([face_rect[2], face_rect[3]]),
                    images,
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
                    canvas.rect(face, clip, tint(p.paint.background.unwrap()));
                    let b = p
                        .paint
                        .border_width
                        .unwrap()
                        .min(face[2] * 0.5)
                        .min(face[3] * 0.5);
                    let [x, y, w, h] = face;
                    let border_color = tint(p.paint.border_color.unwrap());
                    if b > 0. && border_color[3] > 0. {
                        for border in [
                            [x, y, w, b],
                            [x, y + h - b, w, b],
                            [x, y + b, b, h - 2. * b],
                            [x + w - b, y + b, b, h - 2. * b],
                        ] {
                            canvas.rect(border, clip, border_color);
                        }
                    }
                    if let Some(image) = &p.paint.face_image {
                        let mut image = image.resolve([w, h]);
                        image.tint[3] *= p.opacity;
                        for overlay in &mut image.overlays {
                            overlay.tint[3] *= p.opacity;
                        }
                        canvas.image_layers(&image, images, face, clip);
                    }
                    let offset = p.paint.face_offset.unwrap_or([0.; 2]);
                    let content = [r[0] + offset[0], r[1] + offset[1], r[2], r[3]];
                    if let Some(image) = &p.image {
                        let mut image = image.clone();
                        image.tint[3] *= p.opacity;
                        for overlay in &mut image.overlays {
                            overlay.tint[3] *= p.opacity;
                        }
                        canvas.image_layers(&image, images, content, clip);
                    }
                    for part in &p.texts {
                        let mut text = part.text.clone();
                        for f in &mut text.fragments {
                            f.color[3] *= p.opacity;
                        }
                        if let Some(s) = &mut text.shaped {
                            for g in &mut s.glyphs {
                                g.color[3] *= p.opacity;
                            }
                            for d in &mut s.decorations {
                                d.color[3] *= p.opacity;
                            }
                        }
                        if let Some(bitmap) = &mut text.bitmap {
                            for g in &mut bitmap.glyphs {
                                g.color[3] *= p.opacity;
                            }
                        }
                        canvas.styled_text(
                            &text,
                            (world, id),
                            images,
                            [content[0] + part.rect[0], content[1] + part.rect[1]],
                            clip,
                            Some(&p.paint),
                        )?;
                    }
                    continue;
                }
                if cell.selected {
                    canvas.rect(r, clip, [0.16, 0.36, 0.52, 1.]);
                }
                if cell.focused {
                    canvas.rect([r[0], r[1], r[2], 1.], clip, ui_accent());
                }
                canvas.styled_text(
                    text,
                    (world, id),
                    images,
                    [r[0], r[1]],
                    clip,
                    node.paint.as_ref(),
                )?;
            }

            if self.focused.as_ref() == Some(id) {
                if let Some(option) = node.option {
                    let row_height = node.text.size[1] / node.text.line_count.max(1) as f32;
                    canvas.rect(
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
                    let caret = caret_position(&node.text, cursor)?;
                    let other = caret_position(&node.text, anchor)?;
                    if caret[1] == other[1] && cursor != anchor {
                        canvas.rect(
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
                    canvas.rect(
                        [origin[0] + caret[0], origin[1] + caret[1], 1., caret[2]],
                        node.resolved.clip,
                        ui_accent(),
                    );
                }
            }
            canvas.styled_text(
                &node.text,
                (world, id),
                images,
                origin,
                paint_clip,
                node.paint.as_ref(),
            )?;
            if let Some(engine_features::UiValue::Number(value)) = self.widgets.value(id)
                && let Some(UiWidget {
                    control: engine_features::UiWidgetKind::Slider { min, max, .. },
                    ..
                }) = world.get::<UiWidget>(id)
            {
                let [x, y, w, h] = node.resolved.rect;
                canvas.rect(
                    [x, y + h - 5., w, 4.],
                    node.resolved.clip,
                    [0.2, 0.2, 0.2, 1.],
                );
                canvas.rect(
                    [x, y + h - 5., w * ((value - min) / (max - min)) as f32, 4.],
                    node.resolved.clip,
                    ui_accent(),
                );
            }
            if self.focused.as_ref() == Some(id) && node.paint.is_none() {
                let [x, y, w, h] = node.resolved.rect;
                for rect in [
                    [x, y, w, 2.],
                    [x, y + h - 2., w, 2.],
                    [x, y, 2., h],
                    [x + w - 2., y, 2., h],
                ] {
                    canvas.rect(rect, node.resolved.clip, [0.3, 0.8, 1., 1.]);
                }
            }
        }
        if let Some(feedback) = &self.drag.feedback {
            canvas.masks = &[];
            let clip = [0., 0., width as f32, height as f32];
            if let Some(target) = &feedback.target {
                canvas.rect(target.marker, clip, [0.2, 0.9, 0.6, 0.6]);
            }
            canvas.rect(feedback.ghost, clip, [0.06, 0.1, 0.16, 0.95]);
            let text = measure_ui_text(&UiText::default(), &feedback.caption, 14., [1.; 4], 232.)?;
            canvas.text(
                &text,
                [feedback.ghost[0] + 4., feedback.ghost[1] + 4.],
                feedback.ghost,
            )?;
        }
        Ok(())
    }
}
