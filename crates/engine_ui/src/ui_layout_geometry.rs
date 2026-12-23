//! UI layout intrinsic sizing, flex/grid box geometry, and rectangle helpers.
use super::*;

#[derive(Clone)]
pub(super) struct Geometry {
    pub(super) text: Option<UiTextReport>,
    pub(super) rect: [f32; 4],
    pub(super) inner: [f32; 4],
    pub(super) content_size: [f32; 2],
    pub(super) overflows: bool,
}

pub(super) fn inner_rect(rect: [f32; 4], padding: [f32; 4]) -> [f32; 4] {
    let [top, right, bottom, left] = padding;
    [
        rect[0] + left,
        rect[1] + top,
        (rect[2] - left - right).max(0.),
        (rect[3] - top - bottom).max(0.),
    ]
}

pub(super) fn dimension(node: &Node, axis: usize, available: f32, stretch: bool) -> f32 {
    let length = [node.layout.width, node.layout.height][axis];
    let value = match length {
        Some(UiLength {
            kind: UiLengthKind::Auto,
            ..
        }) => {
            node.intrinsic[axis]
                + if axis == 0 {
                    node.layout.padding[1] + node.layout.padding[3]
                } else {
                    node.layout.padding[0] + node.layout.padding[2]
                }
        }
        Some(UiLength {
            kind: UiLengthKind::Px,
            value,
        }) => value,
        Some(UiLength {
            kind: UiLengthKind::Percent,
            value,
        }) => available * (value / 100.),
        Some(UiLength {
            kind: UiLengthKind::Fill,
            ..
        }) => available,
        None if stretch => available,
        None => node.ui.rect[axis + 2],
    };
    value.clamp(node.layout.min_size[axis], node.layout.max_size[axis])
}

#[derive(Clone, Copy)]
struct FlowAxisParams {
    axis: usize,
    available: f32,
    cross_available: f32,
    stretch: bool,
    gap: f32,
}

/// Weighted allocation with min/max freezing into `scratch.floats[sizes_base..]`.
/// Fixed/percentage children never shrink implicitly; unsatisfied minimums
/// produce honest overflow diagnostics.
fn flow_sizes_into(
    tree: &Tree,
    children: &[usize],
    params: FlowAxisParams,
    scratch: &mut UiLayoutScratch,
) -> Result<usize, String> {
    let FlowAxisParams {
        axis,
        available,
        cross_available,
        stretch,
        gap,
    } = params;
    let sizes_base = scratch.floats.len();
    let free_base = scratch.fill_free.len();
    let allocs_base = scratch.fill_allocs.len();
    scratch.floats.resize(sizes_base + children.len(), 0.);
    let mut remaining = available - gap * children.len().saturating_sub(1) as f32;
    for (index, &child_idx) in children.iter().enumerate() {
        let node = &tree.nodes[child_idx];
        if let Some(UiLength {
            kind: UiLengthKind::Fill,
            value,
        }) = [node.layout.width, node.layout.height][axis]
        {
            scratch.fill_free.push((index, value));
        } else {
            let size = if axis == 1 {
                let width = dimension(node, 0, cross_available, stretch);
                match height_at_width(tree, node, available, width, false, scratch) {
                    Ok(h) => h,
                    Err(err) => {
                        scratch.floats.truncate(sizes_base);
                        scratch.fill_free.truncate(free_base);
                        scratch.fill_allocs.truncate(allocs_base);
                        return Err(err);
                    }
                }
            } else {
                dimension(node, axis, available, false)
            };
            scratch.floats[sizes_base + index] = size;
            remaining -= size;
        }
    }
    if scratch.fill_free.len() == free_base {
        return Ok(sizes_base);
    }
    while scratch.fill_free.len() > free_base {
        let total_weight: f32 = scratch.fill_free[free_base..]
            .iter()
            .map(|(_, weight)| *weight)
            .sum();
        scratch.fill_allocs.truncate(allocs_base);
        let mut clamped_total = 0.0_f32;
        for &(index, weight) in &scratch.fill_free[free_base..] {
            let proposed = remaining.max(0.) * (weight / total_weight);
            let node = &tree.nodes[children[index]];
            let clamped = proposed.clamp(node.layout.min_size[axis], node.layout.max_size[axis]);
            clamped_total += clamped;
            scratch.fill_allocs.push((index, proposed, clamped));
        }
        // Freeze only constraints that move the total toward the available
        // size. Freezing lower and upper violations together can manufacture
        // overflow even when a feasible allocation exists (max40 + min80 in100).
        let freeze_minimums = clamped_total > remaining;
        let mut any_frozen = false;
        let mut keep_idx = free_base;
        let alloc_count = scratch.fill_allocs.len() - allocs_base;
        for i in 0..alloc_count {
            let (index, proposed, clamped) = scratch.fill_allocs[allocs_base + i];
            if (freeze_minimums && clamped > proposed) || (!freeze_minimums && clamped < proposed) {
                scratch.floats[sizes_base + index] = clamped;
                remaining -= clamped;
                any_frozen = true;
            } else {
                scratch.fill_free[keep_idx] = scratch.fill_free[free_base + i];
                keep_idx += 1;
            }
        }
        if !any_frozen {
            for i in 0..alloc_count {
                let (index, _, clamped) = scratch.fill_allocs[allocs_base + i];
                scratch.floats[sizes_base + index] = clamped;
            }
            break;
        }
        scratch.fill_free.truncate(keep_idx);
    }
    scratch.fill_free.truncate(free_base);
    scratch.fill_allocs.truncate(allocs_base);
    Ok(sizes_base)
}

pub(super) fn measure_text(
    text: &UiText,
    plain: &str,
    size: f32,
    color: [f32; 4],
    width: f32,
    font: Option<&(String, std::sync::Arc<Vec<u8>>)>,
    bitmap_font: Option<&PreparedBitmapFont<'_>>,
) -> Result<crate::UiTextReport, String> {
    if let Some(bitmap) = bitmap_font {
        bitmap.measure_size(text, plain, color, width)
    } else if let Some((_hash, _bytes)) = font {
        #[cfg(feature = "text-shaping")]
        {
            let face = rustybuzz::Face::from_slice(_bytes, 0).ok_or("Invalid shaping font")?;
            crate::ui_shaping::measure_shaped_with_face(
                text, plain, size, color, width, &face, _hash,
            )
        }
        #[cfg(not(feature = "text-shaping"))]
        {
            Err(crate::ui_shaping::TEXT_SHAPING_DISABLED_ERROR.into())
        }
    } else {
        measure_ui_text(text, plain, size, color, width)
    }
}

// Intrinsic sizing only consumes dimensions. Shaped/bitmap text retains its
// full measurement path; only bundled scalar text has a dimensions-only path.
pub(super) fn measure_text_metrics(
    text: &UiText,
    plain: &str,
    size: f32,
    color: [f32; 4],
    width: f32,
    font: Option<&(String, std::sync::Arc<Vec<u8>>)>,
    bitmap_font: Option<&PreparedBitmapFont<'_>>,
) -> Result<crate::ui_text::UiTextMetrics, String> {
    if bitmap_font.is_some() || font.is_some() {
        measure_text(text, plain, size, color, width, font, bitmap_font).map(|report| {
            crate::ui_text::UiTextMetrics {
                size: report.size,
                unwrapped_width: report.unwrapped_width,
            }
        })
    } else {
        crate::ui_text::measure_ui_text_metrics(text, plain, size, color, width)
    }
}

pub(super) fn height_at_width(
    tree: &Tree,
    node: &Node,
    available: f32,
    width: f32,
    stretch: bool,
    scratch: &mut UiLayoutScratch,
) -> Result<f32, String> {
    if node
        .layout
        .height
        .is_some_and(|length| length.kind == UiLengthKind::Auto)
    {
        // Auto height is independent of the offered height. Memoization bounds
        // repeated flow basis/allocation queries across deep nested containers.
        let key = (node.memo_index, width.to_bits());
        let height = if let Some(&height) = scratch.heights.get(&key) {
            height
        } else {
            let inner_width =
                (width - node.layout.padding[1] - node.layout.padding[3]).clamp(0., MAX_SIZE);
            let text_height = node
                .text
                .as_ref()
                .map(|text| {
                    measure_text_metrics(
                        text,
                        &node.plain_text,
                        node.ui.font_size,
                        node.ui.color,
                        inner_width,
                        node.font.as_ref(),
                        node.bitmap_font.as_deref(),
                    )
                    .map(|report| report.size[1])
                })
                .transpose()?
                .unwrap_or(0.);
            // Measurement ignores alignment/justification surplus and overlay anchors:
            // those position content after its natural size is known.
            let child_height = if node.layout.direction == UiDirection::Overlay {
                let mut height: f32 = 0.;
                for &child_idx in &node.children {
                    let child = &tree.nodes[child_idx];
                    let child_width = dimension(child, 0, inner_width, false);
                    height = height.max(
                        height_at_width(tree, child, 0., child_width, false, scratch)?
                            + child.ui.rect[1].max(0.),
                    );
                }
                height
            } else {
                let align_override =
                    (node.layout.direction == UiDirection::Row).then_some(UiAlign::Start);
                let rects_base = child_rects_into(
                    tree,
                    node,
                    [0., 0., inner_width, 0.],
                    align_override,
                    Some(UiJustify::Start),
                    scratch,
                )?;
                let max_y = scratch.child_rects[rects_base..]
                    .iter()
                    .map(|(_, rect)| rect[1] + rect[3])
                    .fold(0., f32::max);
                scratch.child_rects.truncate(rects_base);
                max_y
            };
            let height =
                (text_height.max(child_height) + node.layout.padding[0] + node.layout.padding[2])
                    .clamp(node.layout.min_size[1], node.layout.max_size[1]);
            scratch.heights.insert(key, height);
            height
        };
        if stretch {
            return Ok(height
                .max(available)
                .clamp(node.layout.min_size[1], node.layout.max_size[1]));
        }
        Ok(height)
    } else {
        Ok(dimension(node, 1, available, stretch))
    }
}

pub(super) fn child_rects_into(
    tree: &Tree<'_>,
    node: &Node<'_>,
    inner: [f32; 4],
    align_override: Option<UiAlign>,
    justify_override: Option<UiJustify>,
    scratch: &mut UiLayoutScratch,
) -> Result<usize, String> {
    if node.layout.direction == UiDirection::Overlay {
        let out_base = scratch.child_rects.len();
        for (slot, &child_idx) in node.children.iter().enumerate() {
            let child = &tree.nodes[child_idx];
            let width = dimension(child, 0, inner[2], false);
            let h = match height_at_width(tree, child, inner[3], width, false, scratch) {
                Ok(h) => h,
                Err(err) => {
                    scratch.child_rects.truncate(out_base);
                    return Err(err);
                }
            };
            let size = [width, h];
            let mut rect = crate::ui::anchored_rect(&child.ui, [inner[2], inner[3]], size);
            rect[0] += inner[0];
            rect[1] += inner[1];
            scratch.child_rects.push((slot, rect));
        }
        return Ok(out_base);
    }
    if node.layout.direction == UiDirection::Grid {
        return grid_rects_into(tree, node, inner, scratch);
    }
    flow_rects_into(tree, node, inner, align_override, justify_override, scratch)
}

pub(super) fn grid_rects_into(
    tree: &Tree<'_>,
    node: &Node<'_>,
    inner: [f32; 4],
    scratch: &mut UiLayoutScratch,
) -> Result<usize, String> {
    let columns = node.layout.columns.len();
    let available = (inner[2] - node.layout.gap * columns.saturating_sub(1) as f32).max(0.);
    let weight: f32 = node.layout.columns.iter().sum();
    let widths_base = scratch.floats.len();
    for value in &node.layout.columns {
        scratch.floats.push(available * (*value / weight));
    }
    let out_base = scratch.child_rects.len();
    let mut y = inner[1];
    for (row_idx, row) in node.children.chunks(columns).enumerate() {
        let heights_base = scratch.floats.len();
        for (column, &child_idx) in row.iter().enumerate() {
            let child = &tree.nodes[child_idx];
            let col_w = scratch.floats[widths_base + column];
            let width = dimension(child, 0, col_w, node.layout.align == UiAlign::Stretch);
            let h = match height_at_width(tree, child, inner[3], width, false, scratch) {
                Ok(h) => h,
                Err(err) => {
                    scratch.floats.truncate(widths_base);
                    scratch.child_rects.truncate(out_base);
                    return Err(err);
                }
            };
            scratch.floats.push(h);
        }
        let height = scratch.floats[heights_base..heights_base + row.len()]
            .iter()
            .copied()
            .fold(0., f32::max);
        let mut x = inner[0];
        let row_slot_base = row_idx * columns;
        for (column, &child_idx) in row.iter().enumerate() {
            let child = &tree.nodes[child_idx];
            let col_w = scratch.floats[widths_base + column];
            let cell_h = scratch.floats[heights_base + column];
            let width = dimension(child, 0, col_w, node.layout.align == UiAlign::Stretch);
            let offset = match node.layout.align {
                UiAlign::Center => (col_w - width) / 2.,
                UiAlign::End => col_w - width,
                _ => 0.,
            };
            scratch.child_rects.push((
                row_slot_base + column,
                [
                    x + offset + child.ui.rect[0],
                    y + child.ui.rect[1],
                    width,
                    cell_h,
                ],
            ));
            x += col_w + node.layout.gap;
        }
        scratch.floats.truncate(heights_base);
        y += height + node.layout.gap;
    }
    scratch.floats.truncate(widths_base);
    Ok(out_base)
}

pub(super) fn flow_rects_into(
    tree: &Tree<'_>,
    node: &Node<'_>,
    inner: [f32; 4],
    align_override: Option<UiAlign>,
    justify_override: Option<UiJustify>,
    scratch: &mut UiLayoutScratch,
) -> Result<usize, String> {
    let align = align_override.unwrap_or(node.layout.align);
    let justify = justify_override.unwrap_or(node.layout.justify);
    let axis = usize::from(node.layout.direction == UiDirection::Column);
    let cross = 1 - axis;
    let stretch_cross = !node.layout.wrap && align == UiAlign::Stretch;
    // Wrapping partitions the already ordered child list into contiguous index
    // ranges stored on `scratch.line_ranges` without per-container heap allocations.
    let lines_base = scratch.line_ranges.len();
    let mut line_start = 0;
    let mut used = 0.;
    for (index, &child_idx) in node.children.iter().enumerate() {
        let child = &tree.nodes[child_idx];
        let basis = if [child.layout.width, child.layout.height][axis]
            .is_some_and(|l| l.kind == UiLengthKind::Fill)
        {
            child.layout.min_size[axis]
        } else if axis == 1 {
            let width = dimension(child, 0, inner[2], stretch_cross);
            match height_at_width(tree, child, inner[3], width, false, scratch) {
                Ok(h) => h,
                Err(err) => {
                    scratch.line_ranges.truncate(lines_base);
                    return Err(err);
                }
            }
        } else {
            dimension(child, axis, inner[axis + 2], false)
        };
        if node.layout.wrap
            && index > line_start
            && used + node.layout.gap + basis > inner[axis + 2]
        {
            scratch.line_ranges.push((line_start, index));
            line_start = index;
            used = basis;
        } else {
            if index > line_start {
                used += node.layout.gap;
            }
            used += basis;
        }
    }
    scratch.line_ranges.push((line_start, node.children.len()));
    let lines_end = scratch.line_ranges.len();
    let wrapped = node.layout.wrap;
    let out_base = scratch.child_rects.len();
    let mut line_offset = 0.;
    for line_idx in lines_base..lines_end {
        let (l_start, l_end) = scratch.line_ranges[line_idx];
        let line = &node.children[l_start..l_end];
        let sizes_base = match flow_sizes_into(
            tree,
            line,
            FlowAxisParams {
                axis,
                available: inner[axis + 2],
                cross_available: inner[cross + 2],
                stretch: stretch_cross,
                gap: node.layout.gap,
            },
            scratch,
        ) {
            Ok(base) => base,
            Err(err) => {
                scratch.line_ranges.truncate(lines_base);
                scratch.child_rects.truncate(out_base);
                return Err(err);
            }
        };
        if axis == 1 {
            for (index, &child_idx) in line.iter().enumerate() {
                let child = &tree.nodes[child_idx];
                if child
                    .layout
                    .height
                    .is_some_and(|l| l.kind == UiLengthKind::Auto)
                {
                    let width = dimension(child, 0, inner[2], stretch_cross);
                    let h = match height_at_width(tree, child, inner[3], width, false, scratch) {
                        Ok(h) => h,
                        Err(err) => {
                            scratch.floats.truncate(sizes_base);
                            scratch.line_ranges.truncate(lines_base);
                            scratch.child_rects.truncate(out_base);
                            return Err(err);
                        }
                    };
                    scratch.floats[sizes_base + index] = h;
                }
            }
        }
        let cross_base = scratch.floats.len();
        for (index, &child_idx) in line.iter().enumerate() {
            let child = &tree.nodes[child_idx];
            let main_size = scratch.floats[sizes_base + index];
            let cross_size = if cross == 1 {
                match height_at_width(tree, child, inner[3], main_size, stretch_cross, scratch) {
                    Ok(h) => h,
                    Err(err) => {
                        scratch.floats.truncate(sizes_base);
                        scratch.line_ranges.truncate(lines_base);
                        scratch.child_rects.truncate(out_base);
                        return Err(err);
                    }
                }
            } else {
                dimension(child, cross, inner[cross + 2], stretch_cross)
            };
            scratch.floats.push(cross_size);
        }
        let line_len = line.len();
        let line_cross = if wrapped {
            let max_cross = scratch.floats[cross_base..cross_base + line_len]
                .iter()
                .copied()
                .fold(0., f32::max);
            if cross == 1 && align == UiAlign::Stretch {
                for (index, &child_idx) in line.iter().enumerate() {
                    let child = &tree.nodes[child_idx];
                    let stretchable = child.layout.height.is_none()
                        || child
                            .layout
                            .height
                            .is_some_and(|l| l.kind == UiLengthKind::Auto);
                    if stretchable {
                        let slot = &mut scratch.floats[cross_base + index];
                        *slot = (*slot)
                            .max(max_cross)
                            .clamp(child.layout.min_size[1], child.layout.max_size[1]);
                    }
                }
            }
            max_cross
        } else {
            inner[cross + 2]
        };
        let used = scratch.floats[sizes_base..sizes_base + line_len]
            .iter()
            .sum::<f32>()
            + node.layout.gap * line_len.saturating_sub(1) as f32;
        let spare = (inner[axis + 2] - used).max(0.);
        let mut cursor = match justify {
            UiJustify::Center => spare / 2.,
            UiJustify::End => spare,
            _ => 0.,
        };
        let gap = node.layout.gap
            + if justify == UiJustify::SpaceBetween && line_len > 1 {
                spare / (line_len - 1) as f32
            } else {
                0.
            };
        for (index, &child_idx) in line.iter().enumerate() {
            let child = &tree.nodes[child_idx];
            let main_size = scratch.floats[sizes_base + index];
            let cross_size = scratch.floats[cross_base + index];
            let offset = match align {
                UiAlign::Center => (line_cross - cross_size) / 2.,
                UiAlign::End => line_cross - cross_size,
                _ => 0.,
            };
            let mut rect = [0.; 4];
            rect[axis] = inner[axis] + cursor + child.ui.rect[axis];
            rect[cross] = inner[cross] + line_offset + offset + child.ui.rect[cross];
            rect[axis + 2] = main_size;
            rect[cross + 2] = cross_size;
            scratch.child_rects.push((l_start + index, rect));
            cursor += main_size + gap;
        }
        scratch.floats.truncate(sizes_base);
        line_offset += line_cross + node.layout.gap;
    }
    scratch.line_ranges.truncate(lines_base);
    Ok(out_base)
}

pub(super) fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let left = a[0].min(b[0]);
    let top = a[1].min(b[1]);
    [
        left,
        top,
        (a[0] + a[2]).max(b[0] + b[2]) - left,
        (a[1] + a[3]).max(b[1] + b[3]) - top,
    ]
}

pub(super) fn geometry(
    tree: &Tree<'_>,
    idx: usize,
    rect: [f32; 4],
    output: &mut [Option<Geometry>],
    scratch: &mut UiLayoutScratch,
) -> Result<[f32; 4], String> {
    let node = &tree.nodes[idx];
    let inner = inner_rect(rect, node.layout.padding);
    let text = node
        .text
        .as_ref()
        .map(|text| {
            let mut report = measure_text(
                text,
                &node.plain_text,
                node.ui.font_size,
                node.ui.color,
                inner[2].clamp(0., MAX_SIZE),
                node.font.as_ref(),
                node.bitmap_font.as_deref(),
            )?;
            // Only reports that leave the tree carry the font hash.
            if let Some(font) = &node.bitmap_font {
                report.font = font.label()?;
            }
            Ok::<_, String>(report)
        })
        .transpose()?;
    let mut extent = text.as_ref().map_or(inner, |text| {
        union(inner, [inner[0], inner[1], text.size[0], text.size[1]])
    });
    let rects_base = child_rects_into(tree, node, inner, None, None, scratch)?;
    let rects_end = scratch.child_rects.len();
    for slot_idx in rects_base..rects_end {
        let (slot, child_rect) = scratch.child_rects[slot_idx];
        let child_idx = node.children[slot];
        let child_extent = match geometry(tree, child_idx, child_rect, output, scratch) {
            Ok(ext) => ext,
            Err(err) => {
                scratch.child_rects.truncate(rects_base);
                return Err(err);
            }
        };
        extent = union(extent, child_extent);
    }
    scratch.child_rects.truncate(rects_base);
    let content_size = [
        (extent[0] + extent[2] - inner[0]).max(inner[2]),
        (extent[1] + extent[3] - inner[1]).max(inner[3]),
    ];
    const OVERFLOW_EPSILON: f32 = 1e-3;
    let overflows = extent[0] + OVERFLOW_EPSILON < inner[0]
        || extent[1] + OVERFLOW_EPSILON < inner[1]
        || extent[0] + extent[2] > inner[0] + inner[2] + OVERFLOW_EPSILON
        || extent[1] + extent[3] > inner[1] + inner[3] + OVERFLOW_EPSILON
        || node.layout.padding[1] + node.layout.padding[3] > rect[2] + OVERFLOW_EPSILON
        || node.layout.padding[0] + node.layout.padding[2] > rect[3] + OVERFLOW_EPSILON;
    output[idx] = Some(Geometry {
        text,
        rect,
        inner,
        content_size,
        overflows,
    });
    if node.layout.overflow == UiOverflow::Visible {
        Ok(union(rect, extent))
    } else {
        Ok(rect)
    }
}

pub(super) fn intersection(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let (x, width) = intersect_span(a[0], a[2], b[0], b[2]);
    let (y, height) = intersect_span(a[1], a[3], b[1], b[3]);
    [x, y, width, height]
}

pub(super) fn intersect_span(a: f32, a_size: f32, b: f32, b_size: f32) -> (f32, f32) {
    // A contained span is unchanged. Reconstructing its size with f32
    // (start + size) - start can lose an ULP and invent a clipped diagnostic.
    // Widen boundary arithmetic so partial intersections do not first round
    // each endpoint; results still use the shared f32 presentation contract.
    let a_end = f64::from(a) + f64::from(a_size);
    let b_end = f64::from(b) + f64::from(b_size);
    if a >= b && a_end <= b_end {
        return (a, a_size);
    }
    if b >= a && b_end <= a_end {
        return (b, b_size);
    }
    let start = a.max(b);
    (start, (a_end.min(b_end) - f64::from(start)).max(0.) as f32)
}

pub(super) fn translated(mut rect: [f32; 4], offset: [f32; 2]) -> [f32; 4] {
    rect[0] -= offset[0];
    rect[1] -= offset[1];
    rect
}
