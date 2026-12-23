//! Entity sprite, weighted sprite-skin, and chunk-culled tilemap quad assembly.
#[cfg(test)]
use super::Frame;
use super::clip::{ClipTransform, ViewClip, Visibility};
use super::sort::sort_quads;
use super::{
    Quad, TilemapBasis, VisibilityStatistics, place_pixel_sprite, sprite_model, sprite_quad,
    sprite_quad_with_model,
};
use engine_core::RenderEntity;
use glam::{Mat4, Vec3};

const PARALLEL_ENTITY_SPRITE_THRESHOLD: usize = 512;
const PARALLEL_ENTITY_SPRITE_MIN_CHUNK: usize = 128;

pub(in super::super) fn quads(entities: &[RenderEntity]) -> Result<Vec<Quad<'_>>, String> {
    let mut quads = Vec::new();
    assemble_into(entities, None, &mut quads)?;
    sort_quads(&mut quads);
    Ok(quads)
}

#[cfg(test)]
pub(in super::super) fn visible_quads(
    entities: &[RenderEntity],
    view_projection: Mat4,
) -> Result<Frame<'_>, String> {
    let mut frame = extract_visible_quads(entities, view_projection)?;
    sort_quads(&mut frame.quads);
    Ok(frame)
}

/// Preserve source order until the renderer adds XY particles and sorts once.
#[cfg(test)]
pub(in super::super) fn extract_visible_quads(
    entities: &[RenderEntity],
    view_projection: Mat4,
) -> Result<Frame<'_>, String> {
    let mut quads = Vec::new();
    let statistics = assemble_into(entities, Some(view_projection), &mut quads)?;
    Ok(Frame { quads, statistics })
}

/// Pooled zero-allocation parallel entity-sprite extraction reusing caller-owned chunk scratch.
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub(in super::super) fn extract_visible_quads_into_with_scratch<'a>(
    entities: &'a [RenderEntity],
    view_projection: Mat4,
    quads: &mut Vec<Quad<'a>>,
    chunk_scratch: &mut Vec<Vec<Quad<'a>>>,
) -> Result<VisibilityStatistics, String> {
    assemble_into_with_scratch(entities, Some(view_projection), quads, chunk_scratch, true)
}

/// Complete raw-presentation admission, including hidden weighted geometry.
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub(in super::super) fn validate(entities: &[RenderEntity]) -> Result<(), String> {
    validate_and_deform(entities, false).map(|_| ())
}

type DeformedSpriteSkin = (usize, Vec<[f32; 2]>);

fn validate_and_deform(
    entities: &[RenderEntity],
    keep_active: bool,
) -> Result<(Vec<DeformedSpriteSkin>, usize, bool), String> {
    let mut count = 0;
    let mut vertices = 0;
    let mut primitives = 0;
    let mut active_cells = 0usize;
    let mut has_tilemap = false;
    let mut deformed = Vec::new();
    for (entity_index, e) in entities.iter().enumerate() {
        let sprite_tris = if let Some(s) = &e.sprite_skin {
            if e.sprite.is_none() || e.tilemap.is_some() || e.mesh_id.is_some() || e.skin.is_some()
            {
                return Err("Sprite skin needs exclusive sprite presentation".into());
            }
            count += 1;
            vertices += s.source.vertices.len();
            let tris = s.source.triangles.len();
            primitives += tris;
            if count > 128 || vertices > 32768 {
                return Err("Sprite skin presentation budget exceeded".into());
            }
            let points =
                engine_core::deform_sprite_skin(s, super::super::transform::entity_matrix(e))?;
            if keep_active
                && e.active
                && e.sprite
                    .as_ref()
                    .is_some_and(|sp| sp.tint[3] > 0. || e.surface.is_some())
            {
                deformed.push((entity_index, points));
            }
            tris
        } else {
            let n = usize::from(e.sprite.is_some());
            primitives += n;
            n
        };
        let tile_count = if let Some(m) = &e.tilemap {
            has_tilemap = true;
            m.tiles.len()
        } else {
            0
        };
        primitives += tile_count;
        if primitives > engine_model::MAX_2D_QUADS {
            return Err("2D source exceeds 65,536 primitives including skin triangles".into());
        }
        if e.active {
            active_cells = active_cells
                .checked_add(sprite_tris + tile_count)
                .ok_or("2D quad count overflow")?;
        }
    }
    Ok((deformed, active_cells, has_tilemap))
}

fn assemble_into<'a>(
    entities: &'a [RenderEntity],
    view_projection: Option<Mat4>,
    result: &mut Vec<Quad<'a>>,
) -> Result<VisibilityStatistics, String> {
    let mut chunk_scratch = Vec::new();
    assemble_into_with_scratch(entities, view_projection, result, &mut chunk_scratch, true)
}

pub(super) fn assemble_into_with_scratch<'a>(
    entities: &'a [RenderEntity],
    view_projection: Option<Mat4>,
    result: &mut Vec<Quad<'a>>,
    chunk_scratch: &mut Vec<Vec<Quad<'a>>>,
    allow_parallel: bool,
) -> Result<VisibilityStatistics, String> {
    let (deformed_vec, count, has_tilemap) = validate_and_deform(entities, true)?;
    let mut deformed = deformed_vec.into_iter();
    // Admission always sees the full active source, even when every cell is offscreen.
    if count > engine_model::MAX_2D_QUADS {
        return Err("2D presentation exceeds 65,536 sprite/tile cells".into());
    }
    let mut statistics = VisibilityStatistics {
        source_cells: count,
        ..Default::default()
    };
    let view_clip = view_projection.map(ViewClip::new);
    // A large source no longer forces a large frame allocation when it is hidden.
    result.clear();
    let reserve_target = if view_clip.is_some() {
        count.min(256)
    } else {
        count
    };
    if result.capacity() < reserve_target {
        result.reserve(reserve_target - result.len());
    }
    let worker_count = crate::parallel::worker_count();
    if allow_parallel
        && !has_tilemap
        && deformed.len() == 0
        && count >= PARALLEL_ENTITY_SPRITE_THRESHOLD
        && worker_count > 1
    {
        let num_chunks = worker_count
            .min(entities.len() / PARALLEL_ENTITY_SPRITE_MIN_CHUNK)
            .max(1);
        if chunk_scratch.len() < num_chunks {
            chunk_scratch.resize_with(num_chunks, Vec::new);
        }
        let total_tested = std::sync::atomic::AtomicUsize::new(0);
        let total_culled = std::sync::atomic::AtomicUsize::new(0);
        let base_chunk = entities.len() / num_chunks;
        let remainder = entities.len() % num_chunks;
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
                    let mut tested = 0usize;
                    let mut culled = 0usize;
                    for entity in &entities[start..end] {
                        if !entity.active {
                            continue;
                        }
                        let Some(sprite) = &entity.sprite else {
                            continue;
                        };
                        if sprite.tint[3] <= 0. && entity.surface.is_none() {
                            continue;
                        }
                        let world = super::super::transform::entity_matrix(entity);
                        let model = sprite_model(sprite, world);
                        tested += 1;
                        if view_clip.is_none_or(|clip| clip.quad_visible(model)) {
                            let mut quad = sprite_quad_with_model(entity, sprite, model);
                            if let Some(view) = view_projection {
                                place_pixel_sprite(&mut quad, sprite, world, view);
                            }
                            local_quads.push(quad);
                        } else {
                            culled += 1;
                        }
                    }
                    total_tested.fetch_add(tested, std::sync::atomic::Ordering::Relaxed);
                    total_culled.fetch_add(culled, std::sync::atomic::Ordering::Relaxed);
                }
            },
        );
        statistics.tested_quads = total_tested.load(std::sync::atomic::Ordering::Relaxed);
        statistics.culled_sprites = total_culled.load(std::sync::atomic::Ordering::Relaxed);
        let additional: usize = chunk_scratch[..num_chunks].iter().map(Vec::len).sum();
        result.reserve(additional);
        for local_quads in &mut chunk_scratch[..num_chunks] {
            result.extend_from_slice(local_quads);
            local_quads.clear();
        }
        statistics.emitted_quads = result.len();
        return Ok(statistics);
    }
    for (entity_index, entity) in entities.iter().enumerate().filter(|(_, e)| e.active) {
        if let Some(sprite) = &entity.sprite {
            if sprite.tint[3] > 0. || entity.surface.is_some() {
                let world = super::super::transform::entity_matrix(entity);
                if let Some(skin) = &entity.sprite_skin {
                    let (deformed_index, points) = deformed
                        .next()
                        .expect("validated active sprite skin points");
                    debug_assert_eq!(deformed_index, entity_index);
                    for (index, t) in skin.source.triangles.iter().enumerate() {
                        let [a, b, c] = t.map(|i| {
                            let p = points[usize::from(i)];
                            Vec3::new(p[0], p[1], 0.)
                        });
                        if (b - a).cross(c - a).z.abs() < 1e-10 {
                            continue;
                        }
                        let model = world
                            * Mat4::from_cols(
                                (b - a).extend(0.),
                                (c - a).extend(0.),
                                Vec3::Z.extend(0.),
                                a.extend(1.),
                            );
                        statistics.tested_quads += 1;
                        if view_clip.is_some_and(|clip| !clip.quad_visible(model)) {
                            statistics.culled_sprites += 1;
                            continue;
                        }
                        let uv = t.map(|i| {
                            let mut uv = skin.source.vertices[usize::from(i)].uv;
                            if sprite.flip_x {
                                uv[0] = 1. - uv[0];
                            }
                            if sprite.flip_y {
                                uv[1] = 1. - uv[1];
                            }
                            [
                                sprite.uv_rect[0] + uv[0] * (sprite.uv_rect[2] - sprite.uv_rect[0]),
                                sprite.uv_rect[1] + uv[1] * (sprite.uv_rect[3] - sprite.uv_rect[1]),
                            ]
                        });
                        let mut quad = sprite_quad(entity, sprite, world);
                        quad.index = index;
                        quad.depth = world.transform_point3((a + b + c) / 3.).z;
                        quad.instance.model = model.to_cols_array_2d();
                        quad.instance.uv_rect = sprite.uv_rect;
                        quad.instance.triangle_uv01 = [uv[0][0], uv[0][1], uv[1][0], uv[1][1]];
                        quad.instance.triangle_uv2 = [uv[2][0], uv[2][1], 1., 0.];
                        // Weighted triangles keep the blend path: pixel fields do not apply.
                        quad.instance.pixel = [0.; 4];
                        result.push(quad);
                    }
                    continue;
                }
                let model = sprite_model(sprite, world);
                statistics.tested_quads += 1;
                if view_clip.is_none_or(|clip| clip.quad_visible(model)) {
                    let mut quad = sprite_quad_with_model(entity, sprite, model);
                    if let Some(view) = view_projection {
                        place_pixel_sprite(&mut quad, sprite, world, view);
                    }
                    result.push(quad);
                } else {
                    statistics.culled_sprites += 1;
                }
            }
        } else if let Some(map) = &entity.tilemap {
            if map.columns == 0 || map.atlas_columns == 0 || map.atlas_rows == 0 {
                return Err("Tilemap dimensions must be positive".into());
            }
            if map.tint[3] <= 0. && entity.surface.is_none() {
                continue;
            }
            let world = super::super::transform::entity_matrix(entity);
            let columns = map.columns as usize;
            let rows = map.tiles.len().div_ceil(columns);
            let clip = view_clip.map(|view| ClipTransform::from_view(view, world));
            let map_visibility = clip.as_ref().map_or(Visibility::Inside, |clip| {
                clip.classify(
                    [0., -(rows as f32) * map.tile_size[1]],
                    [columns as f32 * map.tile_size[0], 0.],
                )
            });
            if map_visibility == Visibility::Outside {
                statistics.skipped_tile_cells += map.tiles.len();
                continue;
            }
            let tile_basis = TilemapBasis::new(entity, map, world);
            // Fixed chunks need no cached authored state or invalidation. Reject
            // them before touching their cells or constructing per-tile models.
            // A wholly contained map retains the original row-major fast path.
            let chunk_size = if map_visibility == Visibility::Intersecting {
                16
            } else {
                columns.max(rows).max(1)
            };
            for first_row in (0..rows).step_by(chunk_size) {
                for first_column in (0..columns).step_by(chunk_size) {
                    let end_row = (first_row + chunk_size).min(rows);
                    let end_column = (first_column + chunk_size).min(columns);
                    let min = [
                        first_column as f32 * map.tile_size[0],
                        -(end_row as f32) * map.tile_size[1],
                    ];
                    let max = [
                        end_column as f32 * map.tile_size[0],
                        -(first_row as f32) * map.tile_size[1],
                    ];
                    let visibility = if map_visibility == Visibility::Inside {
                        Visibility::Inside
                    } else {
                        clip.as_ref()
                            .map_or(Visibility::Inside, |clip| clip.classify(min, max))
                    };
                    if visibility == Visibility::Outside {
                        // A raw presentation can contain a partial final row.
                        for row in first_row..end_row {
                            statistics.skipped_tile_cells += (end_column
                                .min(map.tiles.len().saturating_sub(row * columns)))
                            .saturating_sub(first_column);
                        }
                        continue;
                    }
                    for row in first_row..end_row {
                        for column in first_column..end_column {
                            let index = row * columns + column;
                            let Some(tile) = map.tiles.get(index) else {
                                continue;
                            };
                            statistics.visited_tile_cells += 1;
                            let Some(tile) = tile else {
                                continue;
                            };
                            if visibility != Visibility::Inside {
                                statistics.tested_quads += 1;
                            }
                            let min = [
                                column as f32 * map.tile_size[0],
                                -(row as f32 + 1.) * map.tile_size[1],
                            ];
                            let max = [
                                (column as f32 + 1.) * map.tile_size[0],
                                -(row as f32) * map.tile_size[1],
                            ];
                            if visibility == Visibility::Inside
                                || clip.as_ref().is_none_or(|clip| clip.visible(min, max))
                            {
                                result.push(tile_basis.quad(column, row, index, *tile));
                            } else {
                                statistics.culled_tile_quads += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    statistics.emitted_quads = result.len();
    Ok(statistics)
}
