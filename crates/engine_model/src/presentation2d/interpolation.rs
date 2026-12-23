use super::SpriteBlend;
use super::batches::{
    PARALLEL_SPRITE_MIN_CHUNK, PARALLEL_SPRITE_THRESHOLD, SpriteBatch2d, SpriteBatches2d,
    SpriteInstance2d,
};

#[inline]
fn shortest_angle_2d(delta: f32) -> f32 {
    // Fast path for normal per-tick angular deltas within (-PI, PI] avoids fmodf (`rem_euclid`).
    if delta > -std::f32::consts::PI && delta <= std::f32::consts::PI {
        return delta;
    }
    let wrapped =
        (delta + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
    if wrapped == -std::f32::consts::PI {
        std::f32::consts::PI
    } else {
        wrapped
    }
}

#[inline]
fn batch_key(batch: &SpriteBatch2d) -> (&str, &str, i32, SpriteBlend) {
    (&batch.texture, &batch.filter, batch.layer, batch.blend)
}

#[inline]
pub(super) fn interpolate_instance(
    previous: &SpriteInstance2d,
    current: &SpriteInstance2d,
    alpha: f32,
) -> SpriteInstance2d {
    let mut out = *current;
    out.position[0] = previous.position[0] + (current.position[0] - previous.position[0]) * alpha;
    out.position[1] = previous.position[1] + (current.position[1] - previous.position[1]) * alpha;
    out.position[2] = previous.position[2] + (current.position[2] - previous.position[2]) * alpha;
    if previous.rotation != current.rotation {
        out.rotation =
            previous.rotation + shortest_angle_2d(current.rotation - previous.rotation) * alpha;
    }
    out
}

#[inline]
fn scan_instance_ids(slice: &[SpriteInstance2d]) -> (bool, bool) {
    let mut strictly_ascending_nonzero = true;
    let mut any_nonzero = false;
    let mut prev_id = 0u32;
    for inst in slice {
        let id = inst.id;
        if id != 0 {
            any_nonzero = true;
        }
        if id <= prev_id {
            strictly_ascending_nonzero = false;
            if any_nonzero {
                break;
            }
        }
        prev_id = id;
    }
    (strictly_ascending_nonzero, any_nonzero)
}

fn copy_batch_into(src: &SpriteBatch2d, dst: &mut SpriteBatch2d) {
    if dst.texture != src.texture {
        dst.texture.clone_from(&src.texture);
    }
    if dst.filter != src.filter {
        dst.filter.clone_from(&src.filter);
    }
    dst.layer = src.layer;
    dst.blend = src.blend;
    dst.instances.clear();
    dst.instances.extend_from_slice(&src.instances);
}

#[inline]
fn resize_instance_output(out: &mut Vec<SpriteInstance2d>, len: usize) {
    if out.len() < len {
        out.resize(len, SpriteInstance2d::default());
    } else {
        out.truncate(len);
    }
}

pub(super) fn interpolate_batch_instances_into(
    prev: &[SpriteInstance2d],
    curr: &[SpriteInstance2d],
    alpha: f32,
    out: &mut Vec<SpriteInstance2d>,
) {
    if curr.is_empty() {
        out.clear();
        return;
    }
    let use_parallel =
        curr.len() >= PARALLEL_SPRITE_THRESHOLD && crate::parallel::worker_count() > 1;

    // Fused single-pass Fast Path A when `prev.len() == curr.len()`:
    // Optimistically interpolate 1:1 into `out` while verifying whether all elements
    // form either identical strictly-ascending non-zero IDs or all-zero positional IDs.
    // On steady-state frames this halves memory traffic and eliminates the serial pre-scan.
    let (both_ascending_nonzero, any_prev_id, any_curr_id) = if prev.len() == curr.len() {
        resize_instance_output(out, curr.len());
        if use_parallel {
            use std::sync::atomic::{AtomicBool, Ordering};
            let all_same_ascending = AtomicBool::new(true);
            let all_zero = AtomicBool::new(true);
            let prev_ascending = AtomicBool::new(true);
            let curr_ascending = AtomicBool::new(true);
            let any_prev_id = AtomicBool::new(false);
            let any_curr_id = AtomicBool::new(false);
            crate::parallel::for_each_chunk_mut(
                out,
                PARALLEL_SPRITE_MIN_CHUNK,
                |offset, dst_chunk| {
                    let end = offset + dst_chunk.len();
                    let prev_chunk = &prev[offset..end];
                    let curr_chunk = &curr[offset..end];
                    let mut last_prev = if offset > 0 { prev[offset - 1].id } else { 0 };
                    let mut last_curr = if offset > 0 { curr[offset - 1].id } else { 0 };
                    let mut c_same_asc = true;
                    let mut c_all_zero = true;
                    let mut c_prev_asc = true;
                    let mut c_curr_asc = true;
                    let mut c_any_prev = false;
                    let mut c_any_curr = false;
                    for (dst, (p, c)) in dst_chunk
                        .iter_mut()
                        .zip(prev_chunk.iter().zip(curr_chunk.iter()))
                    {
                        let pid = p.id;
                        let cid = c.id;
                        if pid != 0 {
                            c_any_prev = true;
                            c_all_zero = false;
                        }
                        if cid != 0 {
                            c_any_curr = true;
                            c_all_zero = false;
                        }
                        if pid <= last_prev {
                            c_prev_asc = false;
                            c_same_asc = false;
                        }
                        if cid <= last_curr {
                            c_curr_asc = false;
                            c_same_asc = false;
                        }
                        if pid != cid {
                            c_same_asc = false;
                        }
                        last_prev = pid;
                        last_curr = cid;
                        *dst = interpolate_instance(p, c, alpha);
                    }
                    if !c_same_asc {
                        all_same_ascending.store(false, Ordering::Relaxed);
                    }
                    if !c_all_zero {
                        all_zero.store(false, Ordering::Relaxed);
                    }
                    if !c_prev_asc {
                        prev_ascending.store(false, Ordering::Relaxed);
                    }
                    if !c_curr_asc {
                        curr_ascending.store(false, Ordering::Relaxed);
                    }
                    if c_any_prev {
                        any_prev_id.store(true, Ordering::Relaxed);
                    }
                    if c_any_curr {
                        any_curr_id.store(true, Ordering::Relaxed);
                    }
                },
            );
            if all_same_ascending.load(Ordering::Relaxed) || all_zero.load(Ordering::Relaxed) {
                return;
            }
            (
                prev_ascending.load(Ordering::Relaxed) && curr_ascending.load(Ordering::Relaxed),
                any_prev_id.load(Ordering::Relaxed),
                any_curr_id.load(Ordering::Relaxed),
            )
        } else {
            let mut all_same_ascending = true;
            let mut prev_ascending = true;
            let mut curr_ascending = true;
            let mut any_prev_id = false;
            let mut any_curr_id = false;
            let mut last_prev = 0u32;
            let mut last_curr = 0u32;
            for (dst, (p, c)) in out.iter_mut().zip(prev.iter().zip(curr.iter())) {
                let pid = p.id;
                let cid = c.id;
                if pid != 0 {
                    any_prev_id = true;
                }
                if cid != 0 {
                    any_curr_id = true;
                }
                if pid <= last_prev {
                    prev_ascending = false;
                    all_same_ascending = false;
                }
                if cid <= last_curr {
                    curr_ascending = false;
                    all_same_ascending = false;
                }
                if pid != cid {
                    all_same_ascending = false;
                }
                last_prev = pid;
                last_curr = cid;
                *dst = interpolate_instance(p, c, alpha);
            }
            if all_same_ascending || (!any_prev_id && !any_curr_id) {
                return;
            }
            (prev_ascending && curr_ascending, any_prev_id, any_curr_id)
        }
    } else {
        let (prev_asc, any_p) = scan_instance_ids(prev);
        let (curr_asc, any_c) = scan_instance_ids(curr);
        (prev_asc && curr_asc, any_p, any_c)
    };

    // Fast path B (zero-alloc two-pointer merge): strictly ascending non-zero IDs with
    // spawns or despawns between ticks.
    if both_ascending_nonzero {
        if use_parallel {
            resize_instance_output(out, curr.len());
            crate::parallel::for_each_chunk_mut(
                out,
                PARALLEL_SPRITE_MIN_CHUNK,
                |offset, dst_chunk| {
                    let curr_chunk = &curr[offset..offset + dst_chunk.len()];
                    let mut pi = prev.partition_point(|p| p.id < curr_chunk[0].id);
                    for (dst, c) in dst_chunk.iter_mut().zip(curr_chunk) {
                        while pi < prev.len() && prev[pi].id < c.id {
                            pi += 1;
                        }
                        if pi < prev.len() && prev[pi].id == c.id {
                            *dst = interpolate_instance(&prev[pi], c, alpha);
                            pi += 1;
                        } else {
                            *dst = *c;
                        }
                    }
                },
            );
        } else {
            out.clear();
            out.reserve(curr.len());
            let mut pi = 0usize;
            for c in curr {
                while pi < prev.len() && prev[pi].id < c.id {
                    pi += 1;
                }
                if pi < prev.len() && prev[pi].id == c.id {
                    out.push(interpolate_instance(&prev[pi], c, alpha));
                    pi += 1;
                } else {
                    out.push(*c);
                }
            }
        }
        return;
    }

    // General fallback: arbitrary, unsorted, mixed zero/non-zero, or duplicate IDs.
    let prev_by_id = if any_prev_id && any_curr_id {
        let mut map = std::collections::HashMap::<u32, Option<usize>>::with_capacity(prev.len());
        for (idx, inst) in prev.iter().enumerate() {
            if inst.id != 0 {
                map.entry(inst.id)
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(idx));
            }
        }
        Some(map)
    } else {
        None
    };
    let positional_ok = prev.len() == curr.len();
    if use_parallel {
        resize_instance_output(out, curr.len());
        crate::parallel::for_each_chunk_mut(out, PARALLEL_SPRITE_MIN_CHUNK, |offset, dst_chunk| {
            let curr_chunk = &curr[offset..offset + dst_chunk.len()];
            for (local_idx, (dst, c)) in dst_chunk.iter_mut().zip(curr_chunk).enumerate() {
                let idx = offset + local_idx;
                let matched = if c.id != 0 {
                    prev_by_id
                        .as_ref()
                        .and_then(|map| map.get(&c.id).copied().flatten())
                        .map(|prev_idx| &prev[prev_idx])
                } else if positional_ok {
                    let candidate = &prev[idx];
                    (candidate.id == 0).then_some(candidate)
                } else {
                    None
                };
                *dst = match matched {
                    Some(p) => interpolate_instance(p, c, alpha),
                    None => *c,
                };
            }
        });
    } else {
        out.clear();
        out.reserve(curr.len());
        for (idx, c) in curr.iter().enumerate() {
            let matched = if c.id != 0 {
                prev_by_id
                    .as_ref()
                    .and_then(|map| map.get(&c.id).copied().flatten())
                    .map(|prev_idx| &prev[prev_idx])
            } else if positional_ok {
                let candidate = &prev[idx];
                (candidate.id == 0).then_some(candidate)
            } else {
                None
            };
            out.push(match matched {
                Some(p) => interpolate_instance(p, c, alpha),
                None => *c,
            });
        }
    }
}

fn interpolate_sprite_batches_core(
    previous: &SpriteBatches2d,
    current: &SpriteBatches2d,
    alpha: f32,
    out: &mut SpriteBatches2d,
) {
    out.batches.truncate(current.batches.len());
    if alpha >= 1.0 || previous.batches.is_empty() {
        for (idx, curr_batch) in current.batches.iter().enumerate() {
            if let Some(dst) = out.batches.get_mut(idx) {
                copy_batch_into(curr_batch, dst);
            } else {
                out.batches.push(curr_batch.clone());
            }
        }
        return;
    }

    let mut total_instances = 0usize;
    let mut max_batch_len = 0usize;
    for batch in &current.batches {
        total_instances += batch.instances.len();
        max_batch_len = max_batch_len.max(batch.instances.len());
    }
    let parallelize_across_batches = current.batches.len() >= 2
        && total_instances >= PARALLEL_SPRITE_THRESHOLD
        && max_batch_len < PARALLEL_SPRITE_THRESHOLD
        && crate::parallel::worker_count() > 1;

    if parallelize_across_batches {
        let mut prev_matches: Vec<Option<usize>> = Vec::with_capacity(current.batches.len());
        for (batch_idx, curr_batch) in current.batches.iter().enumerate() {
            let key = batch_key(curr_batch);
            let prev_idx = previous
                .batches
                .get(batch_idx)
                .filter(|candidate| batch_key(candidate) == key)
                .map(|_| batch_idx)
                .or_else(|| {
                    let rank = current.batches[..batch_idx]
                        .iter()
                        .filter(|prior| batch_key(prior) == key)
                        .count();
                    previous
                        .batches
                        .iter()
                        .enumerate()
                        .filter(|(_, candidate)| batch_key(candidate) == key)
                        .nth(rank)
                        .map(|(idx, _)| idx)
                });
            prev_matches.push(prev_idx);
            if batch_idx == out.batches.len() {
                out.batches.push(SpriteBatch2d {
                    texture: curr_batch.texture.clone(),
                    filter: curr_batch.filter.clone(),
                    layer: curr_batch.layer,
                    blend: curr_batch.blend,
                    instances: Vec::with_capacity(curr_batch.instances.len()),
                });
            }
        }
        crate::parallel::for_each_chunk_mut(&mut out.batches, 1, |offset, dst_chunk| {
            for (local_idx, dst) in dst_chunk.iter_mut().enumerate() {
                let batch_idx = offset + local_idx;
                let curr_batch = &current.batches[batch_idx];
                let Some(prev_idx) = prev_matches[batch_idx] else {
                    copy_batch_into(curr_batch, dst);
                    continue;
                };
                if dst.texture != curr_batch.texture {
                    dst.texture.clone_from(&curr_batch.texture);
                }
                if dst.filter != curr_batch.filter {
                    dst.filter.clone_from(&curr_batch.filter);
                }
                dst.layer = curr_batch.layer;
                dst.blend = curr_batch.blend;
                interpolate_batch_instances_into(
                    &previous.batches[prev_idx].instances,
                    &curr_batch.instances,
                    alpha,
                    &mut dst.instances,
                );
            }
        });
        return;
    }

    for (batch_idx, curr_batch) in current.batches.iter().enumerate() {
        let key = batch_key(curr_batch);
        let prev_batch = previous
            .batches
            .get(batch_idx)
            .filter(|candidate| batch_key(candidate) == key)
            .or_else(|| {
                let rank = current.batches[..batch_idx]
                    .iter()
                    .filter(|prior| batch_key(prior) == key)
                    .count();
                previous
                    .batches
                    .iter()
                    .filter(|candidate| batch_key(candidate) == key)
                    .nth(rank)
            });

        if batch_idx == out.batches.len() {
            out.batches.push(SpriteBatch2d {
                texture: curr_batch.texture.clone(),
                filter: curr_batch.filter.clone(),
                layer: curr_batch.layer,
                blend: curr_batch.blend,
                instances: Vec::with_capacity(curr_batch.instances.len()),
            });
        }
        let dst = &mut out.batches[batch_idx];
        let Some(prev_batch) = prev_batch else {
            copy_batch_into(curr_batch, dst);
            continue;
        };
        if dst.texture != curr_batch.texture {
            dst.texture.clone_from(&curr_batch.texture);
        }
        if dst.filter != curr_batch.filter {
            dst.filter.clone_from(&curr_batch.filter);
        }
        dst.layer = curr_batch.layer;
        dst.blend = curr_batch.blend;
        interpolate_batch_instances_into(
            &prev_batch.instances,
            &curr_batch.instances,
            alpha,
            &mut dst.instances,
        );
    }
}

/// Interpolate two already-validated [`SpriteBatches2d`] snapshots at `alpha` in `[0, 1]`
/// directly into `out`, reusing `out`'s existing batch and instance `Vec` capacities.
///
/// Callers must pass validated snapshots (such as captured simulation frames). Uses zero-alloc
/// direct and two-pointer fast paths whenever instance IDs are strictly ascending non-zero (or
/// all zero with matching lengths), falling back to a hash lookup for arbitrary/unsorted IDs.
pub fn interpolate_sprite_batches_validated_into(
    previous: &SpriteBatches2d,
    current: &SpriteBatches2d,
    alpha: f32,
    out: &mut SpriteBatches2d,
) -> Result<(), String> {
    if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
        return Err("Sprite batch interpolation alpha must be finite within 0..1".into());
    }
    interpolate_sprite_batches_core(previous, current, alpha, out);
    Ok(())
}

/// Interpolate two validated [`SpriteBatches2d`] snapshots for presentation at `alpha` in `[0, 1]`.
///
/// Batches match by `(texture, filter, layer, blend)` (fast-pathing identical indices, then
/// matching by occurrence rank). Within a matched batch, instances with a non-zero `id` match
/// uniquely by `id`; instances with `id == 0` match positionally when batch lengths agree.
/// Unmatched instances snap cleanly to `current`. `position` interpolates linearly and `rotation`
/// follows the shortest angular arc.
pub fn interpolate_sprite_batches(
    previous: &SpriteBatches2d,
    current: &SpriteBatches2d,
    alpha: f32,
) -> Result<SpriteBatches2d, String> {
    if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
        return Err("Sprite batch interpolation alpha must be finite within 0..1".into());
    }
    current.validate()?;
    if alpha >= 1.0 || previous.batches.is_empty() {
        return Ok(current.clone());
    }
    previous.validate()?;
    let mut out = SpriteBatches2d {
        batches: Vec::with_capacity(current.batches.len()),
    };
    interpolate_sprite_batches_core(previous, current, alpha, &mut out);
    Ok(out)
}
