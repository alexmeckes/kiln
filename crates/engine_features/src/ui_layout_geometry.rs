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

/// Weighted allocation with min/max freezing. Fixed/percentage children never
/// shrink implicitly; unsatisfied minimums produce honest overflow diagnostics.
pub(super) fn flow_sizes(
    tree: &Tree,
    children: &[&str],
    axis: usize,
    available: f32,
    cross_available: f32,
    stretch: bool,
    gap: f32,
) -> Result<Vec<f32>, String> {
    let mut sizes = vec![0.; children.len()];
    let mut free = Vec::new();
    let mut remaining = available - gap * children.len().saturating_sub(1) as f32;
    for (index, &id) in children.iter().enumerate() {
        let node = &tree.nodes[id];
        if let Some(UiLength {
            kind: UiLengthKind::Fill,
            value,
        }) = [node.layout.width, node.layout.height][axis]
        {
            free.push((index, value));
        } else {
            sizes[index] = if axis == 1 {
                height_at_width(
                    tree,
                    node,
                    available,
                    dimension(node, 0, cross_available, stretch),
                    false,
                )?
            } else {
                dimension(node, axis, available, false)
            };
            remaining -= sizes[index];
        }
    }
    if free.is_empty() {
        return Ok(sizes);
    }
    let mut allocations = Vec::with_capacity(free.len());
    while !free.is_empty() {
        let total_weight: f32 = free.iter().map(|(_, weight)| *weight).sum();
        allocations.clear();
        let mut clamped_total = 0.0_f32;
        for &(index, weight) in &free {
            let proposed = remaining.max(0.) * (weight / total_weight);
            let node = &tree.nodes[children[index]];
            let clamped = proposed.clamp(node.layout.min_size[axis], node.layout.max_size[axis]);
            clamped_total += clamped;
            allocations.push((index, proposed, clamped));
        }
        // Freeze only constraints that move the total toward the available
        // size. Freezing lower and upper violations together can manufacture
        // overflow even when a feasible allocation exists (max40 + min80 in100).
        let freeze_minimums = clamped_total > remaining;
        let mut any_frozen = false;
        let mut keep_idx = 0usize;
        for i in 0..allocations.len() {
            let (index, proposed, clamped) = allocations[i];
            if (freeze_minimums && clamped > proposed) || (!freeze_minimums && clamped < proposed) {
                sizes[index] = clamped;
                remaining -= clamped;
                any_frozen = true;
            } else {
                free[keep_idx] = free[i];
                keep_idx += 1;
            }
        }
        if !any_frozen {
            for &(index, _, clamped) in &allocations {
                sizes[index] = clamped;
            }
            break;
        }
        free.truncate(keep_idx);
    }
    Ok(sizes)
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
) -> Result<f32, String> {
    if node
        .layout
        .height
        .is_some_and(|length| length.kind == UiLengthKind::Auto)
    {
        // Auto height is independent of the offered height. Memoization bounds
        // repeated flow basis/allocation queries across deep nested containers.
        let key = (node.memo_index, width.to_bits());
        let height = if let Some(&height) = tree.heights.borrow().get(&key) {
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
                for &id in &node.children {
                    let child = &tree.nodes[id];
                    let child_width = dimension(child, 0, inner_width, false);
                    height = height.max(
                        height_at_width(tree, child, 0., child_width, false)?
                            + child.ui.rect[1].max(0.),
                    );
                }
                height
            } else {
                let align_override =
                    (node.layout.direction == UiDirection::Row).then_some(UiAlign::Start);
                child_rects(
                    tree,
                    node,
                    [0., 0., inner_width, 0.],
                    align_override,
                    Some(UiJustify::Start),
                )?
                .into_iter()
                .map(|(_, rect)| rect[1] + rect[3])
                .fold(0., f32::max)
            };
            let height =
                (text_height.max(child_height) + node.layout.padding[0] + node.layout.padding[2])
                    .clamp(node.layout.min_size[1], node.layout.max_size[1]);
            tree.heights.borrow_mut().insert(key, height);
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

pub(super) fn child_rects<'a>(
    tree: &Tree<'a>,
    node: &Node<'a>,
    inner: [f32; 4],
    align_override: Option<UiAlign>,
    justify_override: Option<UiJustify>,
) -> Result<Vec<(&'a str, [f32; 4])>, String> {
    if node.layout.direction == UiDirection::Overlay {
        return node
            .children
            .iter()
            .map(|&id| {
                let child = &tree.nodes[id];
                let width = dimension(child, 0, inner[2], false);
                let size = [width, height_at_width(tree, child, inner[3], width, false)?];
                let mut rect = crate::ui::anchored_rect(&child.ui, [inner[2], inner[3]], size);
                rect[0] += inner[0];
                rect[1] += inner[1];
                Ok((id, rect))
            })
            .collect();
    }
    if node.layout.direction == UiDirection::Grid {
        return grid_rects(tree, node, inner);
    }
    flow_rects(tree, node, inner, align_override, justify_override)
}

pub(super) fn grid_rects<'a>(
    tree: &Tree<'a>,
    node: &Node<'a>,
    inner: [f32; 4],
) -> Result<Vec<(&'a str, [f32; 4])>, String> {
    let columns = node.layout.columns.len();
    let available = (inner[2] - node.layout.gap * columns.saturating_sub(1) as f32).max(0.);
    let weight: f32 = node.layout.columns.iter().sum();
    let widths: Vec<f32> = node
        .layout
        .columns
        .iter()
        .map(|value| available * (*value / weight))
        .collect();
    let mut output = Vec::with_capacity(node.children.len());
    let mut y = inner[1];
    for row in node.children.chunks(columns) {
        let heights: Vec<f32> = row
            .iter()
            .enumerate()
            .map(|(column, &id)| {
                let child = &tree.nodes[id];
                let width = dimension(
                    child,
                    0,
                    widths[column],
                    node.layout.align == UiAlign::Stretch,
                );
                height_at_width(tree, child, inner[3], width, false)
            })
            .collect::<Result<_, String>>()?;
        let height = heights.iter().copied().fold(0., f32::max);
        let mut x = inner[0];
        for (column, &id) in row.iter().enumerate() {
            let child = &tree.nodes[id];
            let width = dimension(
                child,
                0,
                widths[column],
                node.layout.align == UiAlign::Stretch,
            );
            let offset = match node.layout.align {
                UiAlign::Center => (widths[column] - width) / 2.,
                UiAlign::End => widths[column] - width,
                _ => 0.,
            };
            output.push((
                id,
                [
                    x + offset + child.ui.rect[0],
                    y + child.ui.rect[1],
                    width,
                    heights[column],
                ],
            ));
            x += widths[column] + node.layout.gap;
        }
        y += height + node.layout.gap;
    }
    Ok(output)
}

pub(super) fn flow_rects<'a>(
    tree: &Tree<'a>,
    node: &Node<'a>,
    inner: [f32; 4],
    align_override: Option<UiAlign>,
    justify_override: Option<UiJustify>,
) -> Result<Vec<(&'a str, [f32; 4])>, String> {
    let align = align_override.unwrap_or(node.layout.align);
    let justify = justify_override.unwrap_or(node.layout.justify);
    let axis = usize::from(node.layout.direction == UiDirection::Column);
    let cross = 1 - axis;
    let stretch_cross = !node.layout.wrap && align == UiAlign::Stretch;
    // Wrapping partitions the already ordered child list into contiguous slices.
    // Both line grouping and rectangle placement can borrow IDs for this call.
    let mut lines = Vec::with_capacity(1);
    let mut line_start = 0;
    let mut used = 0.;
    for (index, &id) in node.children.iter().enumerate() {
        let child = &tree.nodes[id];
        let basis = if [child.layout.width, child.layout.height][axis]
            .is_some_and(|l| l.kind == UiLengthKind::Fill)
        {
            child.layout.min_size[axis]
        } else if axis == 1 {
            let width = dimension(child, 0, inner[2], stretch_cross);
            height_at_width(tree, child, inner[3], width, false)?
        } else {
            dimension(child, axis, inner[axis + 2], false)
        };
        if node.layout.wrap
            && index > line_start
            && used + node.layout.gap + basis > inner[axis + 2]
        {
            lines.push(&node.children[line_start..index]);
            line_start = index;
            used = basis;
        } else {
            if index > line_start {
                used += node.layout.gap;
            }
            used += basis;
        }
    }
    lines.push(&node.children[line_start..]);
    let wrapped = node.layout.wrap;
    let mut output = Vec::with_capacity(node.children.len());
    let mut line_offset = 0.;
    for line in lines {
        let mut sizes = flow_sizes(
            tree,
            line,
            axis,
            inner[axis + 2],
            inner[cross + 2],
            stretch_cross,
            node.layout.gap,
        )?;
        if axis == 1 {
            for (index, &id) in line.iter().enumerate() {
                let child = &tree.nodes[id];
                if child
                    .layout
                    .height
                    .is_some_and(|l| l.kind == UiLengthKind::Auto)
                {
                    let width = dimension(child, 0, inner[2], stretch_cross);
                    sizes[index] = height_at_width(tree, child, inner[3], width, false)?;
                }
            }
        }
        let mut cross_sizes: Vec<f32> = line
            .iter()
            .enumerate()
            .map(|(index, &id)| {
                let child = &tree.nodes[id];
                if cross == 1 {
                    height_at_width(tree, child, inner[3], sizes[index], stretch_cross)
                } else {
                    Ok(dimension(child, cross, inner[cross + 2], stretch_cross))
                }
            })
            .collect::<Result<_, String>>()?;
        let line_cross = if wrapped {
            let max_cross = cross_sizes.iter().copied().fold(0., f32::max);
            if cross == 1 && align == UiAlign::Stretch {
                for (index, &id) in line.iter().enumerate() {
                    let child = &tree.nodes[id];
                    let stretchable = child.layout.height.is_none()
                        || child
                            .layout
                            .height
                            .is_some_and(|l| l.kind == UiLengthKind::Auto);
                    if stretchable {
                        cross_sizes[index] = cross_sizes[index]
                            .max(max_cross)
                            .clamp(child.layout.min_size[1], child.layout.max_size[1]);
                    }
                }
            }
            max_cross
        } else {
            inner[cross + 2]
        };
        let used =
            sizes.iter().sum::<f32>() + node.layout.gap * sizes.len().saturating_sub(1) as f32;
        let spare = (inner[axis + 2] - used).max(0.);
        let mut cursor = match justify {
            UiJustify::Center => spare / 2.,
            UiJustify::End => spare,
            _ => 0.,
        };
        let gap = node.layout.gap
            + if justify == UiJustify::SpaceBetween && sizes.len() > 1 {
                spare / (sizes.len() - 1) as f32
            } else {
                0.
            };
        for (index, &id) in line.iter().enumerate() {
            let child = &tree.nodes[id];
            let cross_size = cross_sizes[index];
            let offset = match align {
                UiAlign::Center => (line_cross - cross_size) / 2.,
                UiAlign::End => line_cross - cross_size,
                _ => 0.,
            };
            let mut rect = [0.; 4];
            rect[axis] = inner[axis] + cursor + child.ui.rect[axis];
            rect[cross] = inner[cross] + line_offset + offset + child.ui.rect[cross];
            rect[axis + 2] = sizes[index];
            rect[cross + 2] = cross_size;
            output.push((id, rect));
            cursor += sizes[index] + gap;
        }
        line_offset += line_cross + node.layout.gap;
    }
    Ok(output)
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
pub(super) fn geometry<'a>(
    tree: &Tree<'a>,
    id: &'a str,
    rect: [f32; 4],
    output: &mut BTreeMap<&'a str, Geometry>,
) -> Result<[f32; 4], String> {
    let node = &tree.nodes[id];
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
    for (child, rect) in child_rects(tree, node, inner, None, None)? {
        extent = union(extent, geometry(tree, child, rect, output)?);
    }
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
    output.insert(
        id,
        Geometry {
            text,
            rect,
            inner,
            content_size,
            overflows,
        },
    );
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
