//! Game-owned 2D sprite batch expansion (serial and pooled-parallel paths).
#[cfg(test)]
use super::Frame;
use super::clip::ViewClip;
use super::{Instance, Quad, SpriteReceiverMaterial, VisibilityStatistics};
use glam::Mat4;

const PARALLEL_BATCH_THRESHOLD: usize = 512;
const PARALLEL_BATCH_MIN_CHUNK: usize = 256;

#[derive(Clone, Copy)]
struct BatchInstanceStyle<'a> {
    texture: Option<&'a str>,
    additive: bool,
    linear: bool,
    layer: i32,
    view_clip: Option<ViewClip>,
}

#[inline]
fn push_batch_instance<'a>(
    inst: &engine_model::SpriteInstance2d,
    current_index: usize,
    style: BatchInstanceStyle<'a>,
    out: &mut Vec<Quad<'a>>,
    tested: &mut usize,
    culled: &mut usize,
) {
    let BatchInstanceStyle {
        texture,
        additive,
        linear,
        layer,
        view_clip,
    } = style;
    if inst.tint[3] <= 0. {
        return;
    }
    *tested += 1;
    let model_cols = if inst.rotation == 0. {
        let x0 = inst.position[0] - inst.anchor[0] * inst.size[0];
        let y0 = inst.position[1] - inst.anchor[1] * inst.size[1];
        let z = inst.position[2];
        if view_clip.is_some_and(|clip| {
            !clip.quad_visible_axis_aligned(x0, y0, z, inst.size[0], inst.size[1])
        }) {
            *culled += 1;
            return;
        }
        [
            [inst.size[0], 0., 0., 0.],
            [0., inst.size[1], 0., 0.],
            [0., 0., 1., 0.],
            [x0, y0, z, 1.],
        ]
    } else {
        let (sin, cos) = inst.rotation.sin_cos();
        let ox = -inst.anchor[0] * inst.size[0];
        let oy = -inst.anchor[1] * inst.size[1];
        let xx = cos * inst.size[0];
        let xy = sin * inst.size[0];
        let yx = -sin * inst.size[1];
        let yy = cos * inst.size[1];
        let tx = inst.position[0] + cos * ox - sin * oy;
        let ty = inst.position[1] + sin * ox + cos * oy;
        let z = inst.position[2];
        if view_clip
            .is_some_and(|clip| !clip.quad_visible_2d_rotated([tx, ty, z], [xx, xy], [yx, yy]))
        {
            *culled += 1;
            return;
        }
        [
            [xx, xy, 0., 0.],
            [yx, yy, 0., 0.],
            [0., 0., 1., 0.],
            [tx, ty, z, 1.],
        ]
    };
    let mut uv_rect = inst.uv_rect;
    if inst.flip_x {
        uv_rect.swap(0, 2);
    }
    if inst.flip_y {
        uv_rect.swap(1, 3);
    }
    out.push(Quad {
        entity: "",
        texture,
        surface: None,
        normal_texture: None,
        emissive_texture: None,
        receiver_material: SpriteReceiverMaterial::default(),
        additive,
        linear,
        layer,
        depth: inst.position[2],
        index: current_index,
        instance: Instance {
            model: model_cols,
            uv_rect,
            tint: inst.tint,
            lighting: [0.; 4],
            triangle_uv01: [0.; 4],
            triangle_uv2: [0.; 4],
            pixel: [0.; 4],
        },
    });
}

/// Append validated game-owned 2D sprite batches into an assembled 2D frame, sharing the
/// `MAX_2D_QUADS` (65,536) renderer budget while bypassing the 4,096-entity cap.
#[cfg(test)]
pub(in super::super) fn append_batch_quads<'a>(
    batches: &'a engine_model::SpriteBatches2d,
    view_projection: Option<Mat4>,
    frame: &mut Frame<'a>,
) -> Result<(), String> {
    if batches.batches.is_empty() {
        return Ok(());
    }
    batches.validate()?;
    append_validated_batch_quads(
        batches,
        view_projection,
        &mut frame.quads,
        &mut frame.statistics,
    )
}

/// Fast path for batches already validated on admission (`set_sprite_batches` /
/// `set_interpolated_sprite_batches`): skips redundant per-draw validation and uses
/// precomputed `ViewClip` culling directly into caller-owned quad storage.
#[cfg(test)]
pub(in super::super) fn append_validated_batch_quads<'a>(
    batches: &'a engine_model::SpriteBatches2d,
    view_projection: Option<Mat4>,
    quads: &mut Vec<Quad<'a>>,
    statistics: &mut VisibilityStatistics,
) -> Result<(), String> {
    let mut chunk_scratch = Vec::new();
    append_validated_batch_quads_impl(
        batches,
        view_projection,
        quads,
        &mut chunk_scratch,
        statistics,
        true,
    )
}

/// Pooled zero-allocation parallel path: reuses caller-owned per-worker chunk buffers
/// across frames so 65k sprite batches incur zero per-frame heap allocations/frees.
pub(in super::super) fn append_validated_batch_quads_with_scratch<'a>(
    batches: &'a engine_model::SpriteBatches2d,
    view_projection: Option<Mat4>,
    quads: &mut Vec<Quad<'a>>,
    chunk_scratch: &mut Vec<Vec<Quad<'a>>>,
    statistics: &mut VisibilityStatistics,
) -> Result<(), String> {
    append_validated_batch_quads_impl(
        batches,
        view_projection,
        quads,
        chunk_scratch,
        statistics,
        true,
    )
}

pub(super) fn append_validated_batch_quads_impl<'a>(
    batches: &'a engine_model::SpriteBatches2d,
    view_projection: Option<Mat4>,
    quads: &mut Vec<Quad<'a>>,
    chunk_scratch: &mut Vec<Vec<Quad<'a>>>,
    statistics: &mut VisibilityStatistics,
    allow_parallel: bool,
) -> Result<(), String> {
    if batches.batches.is_empty() {
        return Ok(());
    }
    let batch_instances = batches.total_instances();
    let total_cells = statistics
        .source_cells
        .checked_add(batch_instances)
        .ok_or("2D quad count overflow")?;
    if total_cells > engine_model::MAX_2D_QUADS {
        return Err("2D presentation exceeds 65,536 sprite/tile/batch quads".into());
    }
    statistics.source_cells = total_cells;
    let view_clip = view_projection.map(ViewClip::new);
    quads.reserve(if view_clip.is_some() {
        batch_instances.min(4096)
    } else {
        batch_instances
    });
    let mut quad_index = 0usize;
    let worker_count = crate::parallel::worker_count();
    let use_pool = allow_parallel && worker_count > 1;
    for batch in &batches.batches {
        let additive = batch.blend == engine_model::SpriteBlend::Additive;
        let linear = batch.filter == "linear";
        let texture = Some(batch.texture.as_str());
        let layer = batch.layer;
        if use_pool && batch.instances.len() >= PARALLEL_BATCH_THRESHOLD {
            let base_index = quad_index;
            let instances = batch.instances.as_slice();
            quad_index += instances.len();
            let num_chunks = worker_count
                .min(instances.len() / PARALLEL_BATCH_MIN_CHUNK)
                .max(1);
            if chunk_scratch.len() < num_chunks {
                chunk_scratch.resize_with(num_chunks, Vec::new);
            }
            let total_tested = std::sync::atomic::AtomicUsize::new(0);
            let total_culled = std::sync::atomic::AtomicUsize::new(0);
            let base_chunk = instances.len() / num_chunks;
            let remainder = instances.len() % num_chunks;
            crate::parallel::for_each_chunk_mut(
                &mut chunk_scratch[..num_chunks],
                1,
                |offset, slots| {
                    for (local_i, local_quads) in slots.iter_mut().enumerate() {
                        let chunk_idx = offset + local_i;
                        let start = chunk_idx * base_chunk + chunk_idx.min(remainder);
                        let len = base_chunk + usize::from(chunk_idx < remainder);
                        let end = start + len;
                        local_quads.clear();
                        let min_reserve = if view_clip.is_some() {
                            len.min(512)
                        } else {
                            len
                        };
                        if local_quads.capacity() < min_reserve {
                            local_quads.reserve(min_reserve);
                        }
                        let mut tested = 0usize;
                        let mut culled = 0usize;
                        let style = BatchInstanceStyle {
                            texture,
                            additive,
                            linear,
                            layer,
                            view_clip,
                        };
                        for (i, inst) in instances[start..end].iter().enumerate() {
                            push_batch_instance(
                                inst,
                                base_index + start + i,
                                style,
                                local_quads,
                                &mut tested,
                                &mut culled,
                            );
                        }
                        total_tested.fetch_add(tested, std::sync::atomic::Ordering::Relaxed);
                        total_culled.fetch_add(culled, std::sync::atomic::Ordering::Relaxed);
                    }
                },
            );
            statistics.tested_quads += total_tested.load(std::sync::atomic::Ordering::Relaxed);
            statistics.culled_sprites += total_culled.load(std::sync::atomic::Ordering::Relaxed);
            let additional: usize = chunk_scratch[..num_chunks].iter().map(Vec::len).sum();
            quads.reserve(additional);
            for local_quads in &mut chunk_scratch[..num_chunks] {
                quads.extend_from_slice(local_quads);
                local_quads.clear();
            }
        } else {
            let style = BatchInstanceStyle {
                texture,
                additive,
                linear,
                layer,
                view_clip,
            };
            for inst in &batch.instances {
                let current_index = quad_index;
                quad_index += 1;
                push_batch_instance(
                    inst,
                    current_index,
                    style,
                    quads,
                    &mut statistics.tested_quads,
                    &mut statistics.culled_sprites,
                );
            }
        }
    }
    statistics.emitted_quads = quads.len();
    Ok(())
}
