//! Z-ordered UI node, collection cell, text, focus, and drag-feedback pixel rasterization.
use super::*;

fn union_f32_rect(a: Option<[f32; 4]>, b: [f32; 4]) -> Option<[f32; 4]> {
    if !(b[0].is_finite()
        && b[1].is_finite()
        && b[2].is_finite()
        && b[3].is_finite()
        && b[2] > 0.
        && b[3] > 0.)
    {
        return a;
    }
    Some(match a {
        None => b,
        Some(a) => {
            let x0 = a[0].min(b[0]);
            let y0 = a[1].min(b[1]);
            let x1 = (a[0] + a[2]).max(b[0] + b[2]);
            let y1 = (a[1] + a[3]).max(b[1] + b[3]);
            [x0, y0, (x1 - x0).max(0.), (y1 - y0).max(0.)]
        }
    })
}

fn intersect_f32_rect(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = (a[0] + a[2]).min(b[0] + b[2]);
    let y1 = (a[1] + a[3]).min(b[1] + b[3]);
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

fn layout_rect_to_raster_bounds(
    rect: [f32; 4],
    raster: Raster<'_>,
    [raster_width, raster_height]: [u32; 2],
) -> Option<[u32; 4]> {
    if raster_width == 0 || raster_height == 0 {
        return None;
    }
    let r = raster.rect(rect);
    if !(r[0].is_finite()
        && r[1].is_finite()
        && r[2].is_finite()
        && r[3].is_finite()
        && r[2] > 0.
        && r[3] > 0.)
    {
        return None;
    }
    // 2px raster safety margin covers subpixel rounding, outline anti-aliasing, and snapped edges.
    let x0 = (r[0].floor() as i64 - 2).clamp(0, i64::from(raster_width)) as u32;
    let y0 = (r[1].floor() as i64 - 2).clamp(0, i64::from(raster_height)) as u32;
    let x1 = ((r[0] + r[2]).ceil() as i64 + 2).clamp(i64::from(x0), i64::from(raster_width)) as u32;
    let y1 =
        ((r[1] + r[3]).ceil() as i64 + 2).clamp(i64::from(y0), i64::from(raster_height)) as u32;
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

#[inline]
pub(super) fn rects_intersect_u32(a: [u32; 4], b: [u32; 4]) -> bool {
    a[0] < b[0].saturating_add(b[2])
        && b[0] < a[0].saturating_add(a[2])
        && a[1] < b[1].saturating_add(b[3])
        && b[1] < a[1].saturating_add(a[3])
}

#[inline]
fn union_u32_rect(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    let x0 = a[0].min(b[0]);
    let y0 = a[1].min(b[1]);
    let x1 = a[0].saturating_add(a[2]).max(b[0].saturating_add(b[2]));
    let y1 = a[1].saturating_add(a[3]).max(b[1].saturating_add(b[3]));
    [x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0)]
}

/// Coalesce dirty raster rectangles into at most `max_rects` disjoint rectangles.
/// Overlapping rectangles or pairs whose union wastes <= 25% area are merged immediately.
pub(super) fn coalesce_raster_dirty_rects(
    raw: &[[u32; 4]],
    [width, height]: [u32; 2],
    max_rects: usize,
) -> Vec<[u32; 4]> {
    let mut rects: Vec<[u32; 4]> = Vec::with_capacity(raw.len());
    for &[rx, ry, rw, rh] in raw {
        let x0 = rx.min(width);
        let y0 = ry.min(height);
        let x1 = rx.saturating_add(rw).min(width);
        let y1 = ry.saturating_add(rh).min(height);
        if x1 > x0 && y1 > y0 {
            rects.push([x0, y0, x1 - x0, y1 - y0]);
        }
    }
    let area = |r: [u32; 4]| u64::from(r[2]) * u64::from(r[3]);
    let mut merged = true;
    while merged {
        merged = false;
        'outer: for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                let u = union_u32_rect(rects[i], rects[j]);
                let overlap = rects_intersect_u32(rects[i], rects[j]);
                let sum = area(rects[i]) + area(rects[j]);
                if overlap || area(u) * 4 <= sum * 5 {
                    rects[i] = u;
                    rects.swap_remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
    }
    let cap = max_rects.max(1);
    while rects.len() > cap {
        let mut best_pair = (0usize, 1usize);
        let mut best_waste = u64::MAX;
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                let u = union_u32_rect(rects[i], rects[j]);
                let waste = area(u).saturating_sub(area(rects[i]) + area(rects[j]));
                if waste < best_waste {
                    best_waste = waste;
                    best_pair = (i, j);
                }
            }
        }
        let (i, j) = best_pair;
        rects[i] = union_u32_rect(rects[i], rects[j]);
        rects.swap_remove(j);
        // Merging could make the new union overlap a third rect; re-merge overlaps so output stays disjoint.
        let mut fix_overlap = true;
        while fix_overlap {
            fix_overlap = false;
            'overlap: for a in 0..rects.len() {
                for b in (a + 1)..rects.len() {
                    if rects_intersect_u32(rects[a], rects[b]) {
                        rects[a] = union_u32_rect(rects[a], rects[b]);
                        rects.swap_remove(b);
                        fix_overlap = true;
                        break 'overlap;
                    }
                }
            }
        }
    }
    rects.sort_unstable_by_key(|r| (r[1], r[0]));
    rects
}

/// Conservative raster-pixel bounding box covering every pixel `node` can write or clear.
pub(super) fn node_paint_bounds_raster(
    id: &str,
    node: &Node,
    nodes: &BTreeMap<String, Node>,
    focused: Option<&str>,
    raster: Raster<'_>,
    raster_size: [u32; 2],
) -> Option<[u32; 4]> {
    if !node.resolved.visible {
        return None;
    }
    let paint_clip = node.resolved.paint_clip.unwrap_or(node.resolved.clip);
    let clip_union = union_f32_rect(union_f32_rect(None, node.resolved.clip), paint_clip)?;

    // Collection widgets may render arbitrary presentation sub-items clipped to their container.
    if !node.collection_cells.is_empty() {
        return layout_rect_to_raster_bounds(clip_union, raster, raster_size);
    }

    let inherited = stylized::inherited_offset(node, nodes);
    let base_rect = stylized::face_rect(node.resolved.rect, None, inherited);
    let face_rect = stylized::face_rect(node.resolved.rect, node.paint.as_ref(), inherited);

    let mut geom = None;
    geom = union_f32_rect(geom, node.resolved.rect);
    geom = union_f32_rect(geom, base_rect);
    geom = union_f32_rect(geom, face_rect);

    if let Some(image) = &node.resolved.image {
        for layer in std::iter::once(image).chain(image.overlays.iter()) {
            for quad in &layer.quads {
                geom = union_f32_rect(
                    geom,
                    [
                        base_rect[0] + quad.rect[0],
                        base_rect[1] + quad.rect[1],
                        quad.rect[2],
                        quad.rect[3],
                    ],
                );
            }
        }
    }
    if let Some(progress) = &node.resolved.progress {
        let [x, y, w, h] = progress.rect;
        geom = union_f32_rect(
            geom,
            [node.resolved.rect[0] + x, node.resolved.rect[1] + y, w, h],
        );
    }
    if let Some(face_image) = node.paint.as_ref().and_then(|p| p.face_image.as_ref())
        && face_rect[2] > 0.
        && face_rect[3] > 0.
    {
        let resolved = face_image.resolve([face_rect[2], face_rect[3]]);
        for layer in std::iter::once(&resolved).chain(resolved.overlays.iter()) {
            for quad in &layer.quads {
                geom = union_f32_rect(
                    geom,
                    [
                        face_rect[0] + quad.rect[0],
                        face_rect[1] + quad.rect[1],
                        quad.rect[2],
                        quad.rect[3],
                    ],
                );
            }
        }
    }

    let own_offset = node
        .paint
        .as_ref()
        .and_then(|p| p.face_offset)
        .unwrap_or([0.; 2]);
    let origin = [base_rect[0] + own_offset[0], base_rect[1] + own_offset[1]];

    let mut text_effect_pad_x = 0.0f32;
    let mut text_effect_pad_y = 0.0f32;
    if let Some(paint) = &node.paint {
        if let Some(outline) = &paint.text_outline {
            for [ox, oy] in outline.offsets() {
                text_effect_pad_x = text_effect_pad_x.max(ox.unsigned_abs() as f32);
                text_effect_pad_y = text_effect_pad_y.max(oy.unsigned_abs() as f32);
            }
        }
        if let Some(shadow) = &paint.text_shadow {
            text_effect_pad_x += shadow.offset[0].unsigned_abs() as f32;
            text_effect_pad_y += shadow.offset[1].unsigned_abs() as f32;
        }
    }

    let mut text_bounds = None;
    if node.text.size[0] > 0. || node.text.size[1] > 0. {
        let pad = node.ui.font_size.max(12.) * 0.75 + 4.;
        text_bounds = union_f32_rect(
            text_bounds,
            [
                origin[0] - pad - text_effect_pad_x,
                origin[1] - pad - text_effect_pad_y,
                node.text.size[0] + (pad + text_effect_pad_x) * 2.,
                node.text.size[1] + (pad + text_effect_pad_y) * 2.,
            ],
        );
    }
    for fragment in &node.text.fragments {
        let pad = fragment.font_size.max(12.) * 0.75 + 4.;
        text_bounds = union_f32_rect(
            text_bounds,
            [
                origin[0] + fragment.position[0] - pad - text_effect_pad_x,
                origin[1] + fragment.position[1] - pad - text_effect_pad_y,
                fragment.size[0] + (pad + text_effect_pad_x) * 2.,
                fragment.size[1] + (pad + text_effect_pad_y) * 2.,
            ],
        );
    }
    if let Some(bitmap) = &node.text.bitmap {
        let bscale = f32::from(bitmap.scale);
        for g in &bitmap.glyphs {
            text_bounds = union_f32_rect(
                text_bounds,
                [
                    origin[0] + g.position[0] - 2. - text_effect_pad_x,
                    origin[1] + g.position[1] - 2. - text_effect_pad_y,
                    g.source[2] as f32 * bscale + 4. + text_effect_pad_x * 2.,
                    g.source[3] as f32 * bscale + 4. + text_effect_pad_y * 2.,
                ],
            );
        }
    }
    if let Some(shaped) = &node.text.shaped {
        let glyph_pad = node.ui.font_size.max(16.) * 2.5 + 8.;
        for g in &shaped.glyphs {
            text_bounds = union_f32_rect(
                text_bounds,
                [
                    origin[0] + g.position[0] - glyph_pad - text_effect_pad_x,
                    origin[1] + g.position[1] - glyph_pad - text_effect_pad_y,
                    (glyph_pad + text_effect_pad_x) * 2.,
                    (glyph_pad + text_effect_pad_y) * 2.,
                ],
            );
        }
        for d in &shaped.decorations {
            text_bounds = union_f32_rect(
                text_bounds,
                [
                    origin[0] + d.rect[0] - text_effect_pad_x,
                    origin[1] + d.rect[1] - text_effect_pad_y,
                    d.rect[2] + text_effect_pad_x * 2.,
                    d.rect[3] + text_effect_pad_y * 2.,
                ],
            );
        }
    }
    if let Some(tb) = text_bounds {
        geom = union_f32_rect(geom, tb);
    }
    if focused == Some(id) {
        let focus_rect = [
            origin[0] - 4.,
            origin[1] - 4.,
            node.resolved.rect[2].max(node.text.size[0]) + 8.,
            node.resolved.rect[3].max(node.text.size[1]) + 8.,
        ];
        geom = union_f32_rect(geom, focus_rect);
    }

    let clipped = intersect_f32_rect(geom?, clip_union)?;
    layout_rect_to_raster_bounds(clipped, raster, raster_size)
}

pub(super) fn drag_feedback_bounds_raster(
    feedback: &engine_features::UiDragFeedback,
    [width, height]: [u32; 2],
    raster: Raster<'_>,
    raster_size: [u32; 2],
) -> Option<[u32; 4]> {
    let screen = [0., 0., width as f32, height as f32];
    let mut geom = union_f32_rect(None, feedback.ghost);
    if let Some(target) = &feedback.target {
        geom = union_f32_rect(geom, target.marker);
    }
    let clipped = intersect_f32_rect(geom?, screen)?;
    layout_rect_to_raster_bounds(clipped, raster, raster_size)
}

pub(super) struct PaintSurface<'a> {
    pub(super) size: [u32; 2],
    pub(super) scale: f32,
    pub(super) options: &'a RasterOptions,
    pub(super) pixels: &'a mut [u8],
    pub(super) dirty_clip: Option<[u32; 4]>,
}

/// The ordinary path always paints every layer. Isolated offscreen passes
/// reuse exactly the same drawing order, clips, fonts and image admission.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Layer {
    All,
    Skip,
    WithoutText,
    TextOnly,
}

impl NativeUi {
    /// Whether `node` is a solid backdrop over the whole viewport (points or grid units).
    fn bleeds(&self, node: &Node, viewport: [u32; 2]) -> bool {
        // Centre and flex layout leave float noise.
        const EDGE: f32 = 0.01;
        let resolved = &node.resolved;
        if !(resolved.visible && node.ui.background[3] > 0.)
            || resolved.image.is_some()
            || resolved.viewport.is_some()
            || resolved.progress.is_some()
            || !resolved.clip_masks.is_empty()
            || node.paint.as_ref().is_some_and(|paint| {
                paint.face_image.is_some()
                    || (paint.border_width.unwrap() > 0. && paint.border_color.unwrap()[3] > 0.)
            })
        {
            return false;
        }
        let inherited = stylized::inherited_offset(node, &self.nodes);
        let face = stylized::face_rect(resolved.rect, node.paint.as_ref(), inherited);
        let clip = resolved.paint_clip.unwrap_or(resolved.clip);
        let [width, height] = viewport.map(|v| v as f32);
        intersect_f32_rect(face, clip).is_some_and(|[x, y, w, h]| {
            x <= EDGE && y <= EDGE && x + w >= width - EDGE && y + h >= height - EDGE
        })
    }

    /// The bleeding backdrops composited in paint order.
    pub(super) fn bleed_color(&self, viewport: [u32; 2]) -> Option<[u8; 4]> {
        let mut backdrops: Vec<_> = self
            .nodes
            .iter()
            .filter(|(_, node)| self.bleeds(node, viewport))
            .collect();
        backdrops.sort_by_key(|(id, node)| (node.resolved.z_index, *id));
        let mut pixel = [0; 4];
        for (_, node) in backdrops {
            let color = node.ui.background;
            blend_pixel_unchecked(&mut pixel, color, color[3]);
        }
        (pixel[3] > 0).then_some(pixel)
    }

    pub(super) fn paint_frame_pixels(
        &self,
        world: &EngineWorld,
        images: &NativeUiImages,
        [width, height]: [u32; 2],
        surface: PaintSurface<'_>,
    ) -> Result<(), String> {
        self.paint_layers(world, images, [width, height], surface, |_, _| Layer::All)
    }

    pub(super) fn paint_layers(
        &self,
        world: &EngineWorld,
        images: &NativeUiImages,
        [width, height]: [u32; 2],
        surface: PaintSurface<'_>,
        select: impl Fn(&str, i32) -> Layer,
    ) -> Result<(), String> {
        let PaintSurface {
            size: [raster_width, raster_height],
            scale: raster_scale,
            options,
            pixels,
            dirty_clip,
        } = surface;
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
        let mut canvas = Canvas {
            masks: &[],
            width: raster_width,
            height: raster_height,
            pixels,
            raster,
            dirty_clip,
        };
        for (id, node) in ordered {
            canvas.masks = &node.resolved.clip_masks;
            let layer = select(id, node.resolved.z_index);
            if !node.resolved.visible || layer == Layer::Skip {
                continue;
            }
            if let Some(dirty) = dirty_clip {
                let Some(bounds) = node_paint_bounds_raster(
                    id,
                    node,
                    &self.nodes,
                    self.painted_focus_id(),
                    raster,
                    [raster_width, raster_height],
                ) else {
                    continue;
                };
                if !rects_intersect_u32(bounds, dirty) {
                    continue;
                }
            }
            let inherited = stylized::inherited_offset(node, &self.nodes);
            let base_rect = stylized::face_rect(node.resolved.rect, None, inherited);
            let face_rect = stylized::face_rect(node.resolved.rect, node.paint.as_ref(), inherited);
            let paint_clip = node.resolved.paint_clip.unwrap_or(node.resolved.clip);
            let own_offset = node
                .paint
                .as_ref()
                .and_then(|p| p.face_offset)
                .unwrap_or([0.; 2]);
            let origin = [base_rect[0] + own_offset[0], base_rect[1] + own_offset[1]];
            if layer == Layer::TextOnly {
                canvas.styled_text(
                    &node.text,
                    (world, id),
                    images,
                    origin,
                    paint_clip,
                    node.paint.as_ref(),
                )?;
                continue;
            }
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
            if options.bleed && self.bleeds(node, [width, height]) {
                // To the last raster pixel; the extra one keeps float error out of it.
                let [w, h] =
                    [raster_width, raster_height].map(|side| (side + 1) as f32 / raster_scale);
                let full = [0., 0., w, h];
                canvas.rect(full, full, node.ui.background);
            } else {
                canvas.rect(face_rect, paint_clip, node.ui.background);
            }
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

            if self.painted_focus_id() == Some(id) {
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
            if layer != Layer::WithoutText {
                canvas.styled_text(
                    &node.text,
                    (world, id),
                    images,
                    origin,
                    paint_clip,
                    node.paint.as_ref(),
                )?;
            }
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
            if self.painted_focus_id() == Some(id) && node.paint.is_none() {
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
            let should_paint = dirty_clip.is_none_or(|dirty| {
                drag_feedback_bounds_raster(
                    feedback,
                    [width, height],
                    raster,
                    [raster_width, raster_height],
                )
                .is_some_and(|bounds| rects_intersect_u32(bounds, dirty))
            });
            if should_paint {
                canvas.masks = &[];
                let clip = [0., 0., width as f32, height as f32];
                if let Some(target) = &feedback.target {
                    canvas.rect(target.marker, clip, [0.2, 0.9, 0.6, 0.6]);
                }
                canvas.rect(feedback.ghost, clip, [0.06, 0.1, 0.16, 0.95]);
                let text =
                    measure_ui_text(&UiText::default(), &feedback.caption, 14., [1.; 4], 232.)?;
                canvas.text(
                    &text,
                    [feedback.ghost[0] + 4., feedback.ghost[1] + 4.],
                    feedback.ghost,
                )?;
            }
        }
        Ok(())
    }
}
