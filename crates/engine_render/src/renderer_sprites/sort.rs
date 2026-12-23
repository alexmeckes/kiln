//! Stable painter sorting, adjacent quad batching, and ray picking.
use super::Quad;
#[cfg(test)]
use super::QuadBatch;
use glam::{Mat4, Vec3};

#[inline]
pub(super) fn quad_cmp(a: &Quad<'_>, b: &Quad<'_>) -> std::cmp::Ordering {
    a.layer
        .cmp(&b.layer)
        .then_with(|| a.depth.total_cmp(&b.depth))
        .then_with(|| a.entity.cmp(b.entity))
        .then_with(|| a.index.cmp(&b.index))
}

/// Compact 16-byte cache-resident sort key matching [`quad_cmp`] bit-for-bit.
/// Keeps O(N log N) sorting inside L2/L3 cache without random dereferences into
/// the ~280-byte `Quad` array and with zero heap allocations via `sort_unstable`.
#[derive(Clone, Copy)]
pub(in super::super) struct QuadSortKey {
    layer_depth: u64,
    index: u32,
    orig: u32,
}

#[inline(always)]
pub(super) fn f32_total_key(v: f32) -> u32 {
    let bits = v.to_bits();
    let mask = (((bits as i32) >> 31) as u32) | 0x8000_0000;
    bits ^ mask
}

#[inline(always)]
fn pack_layer_depth(layer: i32, depth: f32) -> u64 {
    ((u64::from((layer as u32) ^ 0x8000_0000)) << 32) | u64::from(f32_total_key(depth))
}

/// Sprites and XY particles share one painter order; batching never changes it.
/// Uses a zero-allocation monotonic check first, and for large unsorted frames (>64 quads)
/// sorts compact 16-byte keys + in-place cycle permutation using caller-pooled scratch
/// storage to avoid moving ~280-byte `Quad` structs O(N log N) times or allocating per frame.
pub(in super::super) fn sort_quads_with_scratch(
    result: &mut [Quad<'_>],
    keys: &mut Vec<QuadSortKey>,
) {
    #[cfg(feature = "allocation-tracing")]
    let _preparation = crate::allocation_probe::PreparationScope::new(2);
    #[cfg(feature = "allocation-tracing")]
    let mut comparisons = 0;
    let mut already_sorted = true;
    let mut all_empty_entity = true;
    let mut u32_indices = true;
    if let Some(first) = result.first() {
        all_empty_entity &= first.entity.is_empty();
        u32_indices &= first.index <= u32::MAX as usize;
    }
    for i in 1..result.len() {
        let a = &result[i - 1];
        let b = &result[i];
        all_empty_entity &= b.entity.is_empty();
        u32_indices &= b.index <= u32::MAX as usize;
        if already_sorted {
            #[cfg(feature = "allocation-tracing")]
            {
                comparisons += 1;
            }
            if quad_cmp(a, b).is_gt() {
                already_sorted = false;
            }
        }
    }
    if !already_sorted {
        if result.len() <= 64 {
            // In-place insertion sort: zero heap allocations and 100% stable.
            for i in 1..result.len() {
                let mut j = i;
                while j > 0 {
                    #[cfg(feature = "allocation-tracing")]
                    {
                        comparisons += 1;
                    }
                    if quad_cmp(&result[j - 1], &result[j]).is_gt() {
                        result.swap(j - 1, j);
                        j -= 1;
                    } else {
                        break;
                    }
                }
            }
        } else {
            keys.clear();
            keys.reserve(result.len());
            for (orig, q) in result.iter().enumerate() {
                keys.push(QuadSortKey {
                    layer_depth: pack_layer_depth(q.layer, q.depth),
                    index: q.index as u32,
                    orig: orig as u32,
                });
            }
            if all_empty_entity && u32_indices {
                keys.sort_unstable_by(|a, b| {
                    #[cfg(feature = "allocation-tracing")]
                    {
                        comparisons += 1;
                    }
                    a.layer_depth
                        .cmp(&b.layer_depth)
                        .then_with(|| a.index.cmp(&b.index))
                        .then_with(|| a.orig.cmp(&b.orig))
                });
            } else {
                keys.sort_unstable_by(|a, b| {
                    #[cfg(feature = "allocation-tracing")]
                    {
                        comparisons += 1;
                    }
                    a.layer_depth
                        .cmp(&b.layer_depth)
                        .then_with(|| {
                            result[a.orig as usize]
                                .entity
                                .cmp(result[b.orig as usize].entity)
                        })
                        .then_with(|| {
                            result[a.orig as usize]
                                .index
                                .cmp(&result[b.orig as usize].index)
                        })
                        .then_with(|| a.orig.cmp(&b.orig))
                });
            }
            // In-place cycle permutation moves each ~280B Quad at most once.
            for start in 0..keys.len() {
                let mut current = start;
                while keys[current].orig as usize != start {
                    let next = keys[current].orig as usize;
                    result.swap(current, next);
                    keys[current].orig = current as u32;
                    current = next;
                }
                keys[current].orig = current as u32;
            }
        }
    }
    #[cfg(feature = "allocation-tracing")]
    crate::allocation_probe::record_sort(0, result.len(), comparisons);
}

pub(in super::super) fn sort_quads(result: &mut [Quad<'_>]) {
    let mut keys = Vec::new();
    sort_quads_with_scratch(result, &mut keys);
}

/// Only adjacent compatible quads are batched, preserving alpha composition.
#[cfg(test)]
pub(in super::super) fn batches<'a>(quads: &[Quad<'a>]) -> Vec<QuadBatch<'a>> {
    let mut result: Vec<QuadBatch<'a>> = Vec::new();
    for (index, quad) in quads.iter().enumerate() {
        if let Some(last) = result.last_mut()
            && last.texture == quad.texture
            && last.linear == quad.linear
            && last.additive == quad.additive
            && last.surface == quad.surface
            && last.normal_texture == quad.normal_texture
            && last.emissive_texture == quad.emissive_texture
            && last.receiver_material == quad.receiver_material
        {
            last.end = index as u32 + 1;
            continue;
        }
        result.push(QuadBatch {
            texture: quad.texture,
            surface: quad.surface,
            normal_texture: quad.normal_texture,
            emissive_texture: quad.emissive_texture,
            receiver_material: quad.receiver_material,
            linear: quad.linear,
            additive: quad.additive,
            start: index as u32,
            end: index as u32 + 1,
        });
    }
    result
}

/// Rectangle picking intentionally ignores per-pixel alpha; empty tilemap cells never pick.
/// Rendering and picking share painter order so visually higher layers win deterministically.
pub(in super::super) fn pick<'a>(
    quads: &[Quad<'a>],
    origin: Vec3,
    direction: Vec3,
) -> Option<&'a str> {
    quads.iter().rev().find_map(|quad| {
        let inverse = Mat4::from_cols_array_2d(&quad.instance.model).inverse();
        let origin = inverse.transform_point3(origin);
        let direction = inverse.transform_vector3(direction);
        if direction.z.abs() < 1e-7 {
            return None;
        }
        let t = -origin.z / direction.z;
        let point = origin + direction * t;
        (t >= 0.
            && point.x >= 0.
            && point.x <= 1.
            && point.y >= 0.
            && point.y <= 1.
            && (quad.instance.triangle_uv2[2] == 0. || point.x + point.y <= 1.))
            .then_some(quad.entity)
    })
}
