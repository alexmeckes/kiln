//! General dirty-set resolution and fallback/structural presentation computation.
use super::dependency_index::DependencyIndex;
use super::scratch::{
    Commit, ComputeStats, DirtySet, PatchChunk, PresentationScratch, Rows, TransformPatch,
};
use super::{
    FullPresentationReason, OnDemandPresentation, PresentationModifierScope, ScopedModifier,
    StepChanges, advance_cursor,
};
use crate::*;

impl OnDemandPresentation {
    /// Live ids whose base row must be recomputed or transform-patched this step, in id order.
    pub(super) fn dirty_rows<'w>(
        world: &'w EngineWorld,
        rows: &Rows,
        changes: &StepChanges<'w>,
        #[cfg(test)] suppress_dirty: Option<&str>,
    ) -> DirtySet<'w> {
        let mut all: Vec<&'w str> = Vec::new();
        let mut full_row: Vec<&'w str> = Vec::new();
        let has_graph = rows.index.has_graph()
            || changes
                .index
                .as_ref()
                .is_some_and(DependencyIndex::has_graph);
        // Ids whose world matrix (and every descendant's) can have changed. Structural
        // ids may name entities that are gone: the previous commit's index still knows
        // their dependants, the current entities' index knows the new ones.
        let mut moved: Vec<&'w str> = Vec::new();
        // `computed_dirty_components` yields live entities in sorted entity-id order.
        for (id, name) in world.computed_dirty_components() {
            if all.last() != Some(&id) {
                all.push(id);
            }
            if Some(name) == changes.transform {
                if has_graph {
                    moved.push(id);
                }
            } else if full_row.last() != Some(&id) {
                full_row.push(id);
            }
        }
        let mut needs_sort_all = false;
        let mut needs_sort_full = false;
        if !changes.structural.is_empty() {
            needs_sort_all = true;
            needs_sort_full = true;
            for &id in &changes.structural {
                if world.contains(id) {
                    all.push(id);
                    full_row.push(id);
                }
                if has_graph {
                    moved.push(id);
                }
            }
        }
        if has_graph && !moved.is_empty() {
            let indexes = [Some(&rows.index), changes.index.as_ref()];
            let mut seen = std::collections::HashSet::with_capacity(moved.len());
            while let Some(id) = moved.pop() {
                if !seen.insert(id) {
                    continue;
                }
                if world.contains(id) {
                    all.push(id);
                    needs_sort_all = true;
                }
                for index in indexes.iter().flatten() {
                    index.for_each_child_id(id, |child| {
                        if let Some(live) = world.live_id(child) {
                            moved.push(live);
                        }
                    });
                }
            }
            let has_deformers = indexes.iter().flatten().any(|index| index.has_deformers());
            if has_deformers {
                for id in &seen {
                    for index in indexes.iter().flatten() {
                        index.for_each_deformer_owner_id(id, |owner| {
                            if let Some(live) = world.live_id(owner) {
                                all.push(live);
                                full_row.push(live);
                                needs_sort_all = true;
                                needs_sort_full = true;
                            }
                        });
                    }
                }
            }
        }
        if needs_sort_all {
            all.sort_unstable();
            all.dedup();
        }
        if needs_sort_full {
            full_row.sort_unstable();
            full_row.dedup();
        }
        #[cfg(test)]
        if let Some(suppressed) = suppress_dirty {
            if let Ok(idx) = all.binary_search(&suppressed) {
                all.remove(idx);
            }
            if let Ok(idx) = full_row.binary_search(&suppressed) {
                full_row.remove(idx);
            }
        }
        DirtySet { all, full_row }
    }

    /// All fallible work of a dirty-row step, into scratch.
    pub(super) fn compute(
        world: &EngineWorld,
        rows: &Rows,
        published_rows: &[RenderEntity],
        changes: &StepChanges<'_>,
        dirty: &DirtySet<'_>,
        scratch: &mut PresentationScratch,
    ) -> Result<(Commit, Option<FullPresentationReason>, ComputeStats), String> {
        scratch.clear();
        // Any non-`RowLocal` pass re-derives every row: a `World` modifier active now or at
        // the previous commit (whose output must disappear when its gate closes), or a
        // `Rows` modifier whose declared names changed.
        let full = changes
            .world_modifiers
            .first()
            .or(rows.world_modifiers.first())
            .cloned()
            .or_else(|| changes.rows_trigger(world))
            .map(FullPresentationReason::Modifier);
        let select = |name: &str, modifier: &ScopedModifier| match modifier.scope {
            PresentationModifierScope::World { .. } => {
                changes.world_modifiers.iter().any(|active| active == name)
            }
            PresentationModifierScope::RowLocal | PresentationModifierScope::Rows { .. } => {
                modifier.gate.is_none_or(|ty| world.component_present(ty))
            }
        };
        let mut has_active_modifiers = false;
        let mut all_active_per_row_gated = true;
        for (name, modifier) in &world.registry.presentation_modifiers {
            if select(name, modifier) {
                has_active_modifiers = true;
                if modifier.per_row_gate
                    && let Some(ty) = modifier.gate
                    && let Some(comp_id) = world.ecs.components().get_id(ty)
                {
                    if !scratch.active_gate_ids.contains(&comp_id) {
                        scratch.active_gate_ids.push(comp_id);
                    }
                } else {
                    all_active_per_row_gated = false;
                }
            }
        }

        // Zero-clone fast path (and mixed-world per-row partitioning):
        // no structural changes, no full modifier pass, and either no active modifiers at all
        // OR every active modifier is per-row gated on an entity component.
        const PARALLEL_PRESENTATION_THRESHOLD: usize = 512;
        const PARALLEL_PRESENTATION_MIN_CHUNK: usize = 64;
        let base_rows = rows.base_slice(published_rows);

        if changes.structural.is_empty()
            && full.is_none()
            && (!has_active_modifiers || all_active_per_row_gated)
        {
            scratch
                .transforms
                .reserve(dirty.all.len().saturating_sub(dirty.full_row.len()));
            scratch.full_patches.reserve(dirty.full_row.len());
            let mut base_cursor = 0usize;
            let mut full_rebuilt = 0usize;
            if dirty.all.len() >= PARALLEL_PRESENTATION_THRESHOLD && parallel::worker_count() > 1 {
                let mut resolved: Vec<(&str, usize)> = Vec::with_capacity(dirty.all.len());
                let mut all_pure_transform = !has_active_modifiers && dirty.full_row.is_empty();
                for &id in &dirty.all {
                    let position = advance_cursor(base_rows, &mut base_cursor, id)
                        .expect("No structural change");
                    if all_pure_transform {
                        let cached = &base_rows[position];
                        if cached.skin.is_some() || cached.sprite_skin.is_some() {
                            all_pure_transform = false;
                        }
                    }
                    resolved.push((id, position));
                }
                if all_pure_transform {
                    scratch
                        .transforms
                        .resize(resolved.len(), TransformPatch::ZERO);
                    parallel::try_for_each_chunk_mut(
                        &mut scratch.transforms,
                        PARALLEL_PRESENTATION_MIN_CHUNK,
                        |offset, out| {
                            let len = out.len();
                            for (slot, &(id, position)) in
                                out.iter_mut().zip(&resolved[offset..offset + len])
                            {
                                let meta = &world.entities[id];
                                let (transform, world_matrix) =
                                    world.presentation_transform(id, meta)?;
                                *slot = TransformPatch {
                                    position,
                                    translation: transform.translation,
                                    rotation: transform.rotation,
                                    scale: transform.scale,
                                    world_matrix,
                                };
                            }
                            Ok::<(), String>(())
                        },
                    )?;
                } else {
                    let gate_ids = &scratch.active_gate_ids;
                    let masks = world.presentation_arch_masks();
                    let chunks: Vec<Result<PatchChunk, String>> = parallel::map_chunks(
                        resolved.len(),
                        PARALLEL_PRESENTATION_MIN_CHUNK,
                        |range| {
                            let mut chunk = PatchChunk::default();
                            for &(id, position) in &resolved[range] {
                                let meta = &world.entities[id];
                                let cached = &base_rows[position];
                                let row_needs_modifier = has_active_modifiers && {
                                    let entity_ref = world.ecs.entity(meta.entity);
                                    let archetype = entity_ref.archetype();
                                    gate_ids.iter().any(|&comp_id| archetype.contains(comp_id))
                                };
                                if !dirty.contains_full(id)
                                    && cached.skin.is_none()
                                    && cached.sprite_skin.is_none()
                                {
                                    let (transform, world_matrix) =
                                        world.presentation_transform(id, meta)?;
                                    if !row_needs_modifier {
                                        chunk.transforms.push(TransformPatch {
                                            position,
                                            translation: transform.translation,
                                            rotation: transform.rotation,
                                            scale: transform.scale,
                                            world_matrix,
                                        });
                                    } else {
                                        let mut row = cached.clone();
                                        row.translation = transform.translation;
                                        row.rotation = transform.rotation;
                                        row.scale = transform.scale;
                                        row.world_matrix = Some(world_matrix);
                                        chunk.gated_positions.push(position);
                                        chunk.gated_fresh.push(row);
                                    }
                                } else {
                                    chunk.full_rebuilt += 1;
                                    let row =
                                        world.presentation_row_with_masks(id, meta, &masks)?;
                                    if row_needs_modifier {
                                        chunk.gated_positions.push(position);
                                        chunk.gated_fresh.push(row);
                                    } else {
                                        let base_opt =
                                            (!rows.base_mirrors_published).then(|| row.clone());
                                        chunk.full_patches.push((position, base_opt, row));
                                    }
                                }
                            }
                            Ok(chunk)
                        },
                    );
                    for chunk in chunks {
                        let chunk = chunk?;
                        scratch.transforms.extend(chunk.transforms);
                        scratch.full_patches.extend(chunk.full_patches);
                        scratch.gated_positions.extend(chunk.gated_positions);
                        scratch.gated_fresh.extend(chunk.gated_fresh);
                        full_rebuilt += chunk.full_rebuilt;
                    }
                }
            } else {
                let mut arch_masks: Option<Arc<[u64]>> = None;
                for &id in &dirty.all {
                    let position = advance_cursor(base_rows, &mut base_cursor, id)
                        .expect("No structural change");
                    let meta = &world.entities[id];
                    let cached = &base_rows[position];
                    let row_needs_modifier = has_active_modifiers && {
                        let entity_ref = world.ecs.entity(meta.entity);
                        let archetype = entity_ref.archetype();
                        scratch
                            .active_gate_ids
                            .iter()
                            .any(|&comp_id| archetype.contains(comp_id))
                    };
                    if !dirty.contains_full(id)
                        && cached.skin.is_none()
                        && cached.sprite_skin.is_none()
                    {
                        let (transform, world_matrix) = world.presentation_transform(id, meta)?;
                        if !row_needs_modifier {
                            scratch.transforms.push(TransformPatch {
                                position,
                                translation: transform.translation,
                                rotation: transform.rotation,
                                scale: transform.scale,
                                world_matrix,
                            });
                        } else {
                            let mut row = if let Some(mut slot) = scratch.take_reusable(&cached.id)
                            {
                                crate::world_presentation::clone_render_entity_in_place(
                                    &mut slot, cached,
                                );
                                slot
                            } else {
                                cached.clone()
                            };
                            row.translation = transform.translation;
                            row.rotation = transform.rotation;
                            row.scale = transform.scale;
                            row.world_matrix = Some(world_matrix);
                            scratch.gated_positions.push(position);
                            scratch.gated_fresh.push(row);
                        }
                    } else {
                        full_rebuilt += 1;
                        let masks =
                            arch_masks.get_or_insert_with(|| world.presentation_arch_masks());
                        let row = if let Some(mut slot) = scratch.take_reusable(id) {
                            world.update_presentation_row_in_place_with_masks(
                                id, meta, &mut slot, masks,
                            )?;
                            slot
                        } else {
                            world.presentation_row_with_masks(id, meta, masks)?
                        };
                        if row_needs_modifier {
                            scratch.gated_positions.push(position);
                            scratch.gated_fresh.push(row);
                        } else {
                            let base_opt = (!rows.base_mirrors_published).then(|| {
                                if let Some(mut slot) = scratch.take_reusable(id) {
                                    let _ = world.update_presentation_row_in_place_with_masks(
                                        id, meta, &mut slot, masks,
                                    );
                                    slot
                                } else {
                                    row.clone()
                                }
                            });
                            scratch.full_patches.push((position, base_opt, row));
                        }
                    }
                }
            }
            let modifiers_run = if !scratch.gated_fresh.is_empty() {
                scratch.derived_scratch.clear();
                scratch.derived_scratch.reserve(scratch.gated_fresh.len());
                for fresh in &scratch.gated_fresh {
                    let row = if let Some(mut slot) =
                        super::scratch::take_reusable_from(&mut scratch.reuse_pool, &fresh.id)
                    {
                        crate::world_presentation::clone_render_entity_in_place(&mut slot, fresh);
                        slot
                    } else {
                        fresh.clone()
                    };
                    scratch.derived_scratch.push(row);
                }
                let ran = world.run_presentation_modifiers(&mut scratch.derived_scratch, select)?;
                let had_unmatched_full = !scratch.full_patches.is_empty();
                scratch.full_patches.reserve(scratch.gated_fresh.len());
                for ((position, base), published) in scratch
                    .gated_positions
                    .drain(..)
                    .zip(scratch.gated_fresh.drain(..))
                    .zip(scratch.derived_scratch.drain(..))
                {
                    scratch.full_patches.push((position, Some(base), published));
                }
                if had_unmatched_full {
                    scratch
                        .full_patches
                        .sort_unstable_by_key(|(pos, _, _)| *pos);
                }
                ran
            } else {
                0
            };
            let transform_patched = scratch.transforms.len();
            return Ok((
                Commit::PatchScratch,
                None,
                ComputeStats {
                    transform_patched,
                    full_rebuilt,
                    modifiers_run,
                },
            ));
        }

        // Base rows first, in id order, so the first failing row is the full build's.
        // Transform-only rows with an existing cached base row clone and patch only their
        // transform fields instead of rebuilding every component in `presentation_row`.
        let mut fresh = Vec::with_capacity(dirty.all.len());
        let mut base_cursor = 0usize;
        let mut transform_patched = 0usize;
        let mut full_rebuilt = 0usize;
        let structural_empty = changes.structural.is_empty();
        if dirty.all.len() >= PARALLEL_PRESENTATION_THRESHOLD && parallel::worker_count() > 1 {
            let mut resolved: Vec<(&str, Option<usize>)> = Vec::with_capacity(dirty.all.len());
            for &id in &dirty.all {
                let cached_pos = if dirty.contains_full(id) {
                    None
                } else if structural_empty {
                    advance_cursor(base_rows, &mut base_cursor, id)
                } else {
                    base_rows
                        .binary_search_by(|row| row.id.as_str().cmp(id))
                        .ok()
                };
                resolved.push((id, cached_pos));
            }
            type FreshChunk = (Vec<RenderEntity>, usize, usize);
            let chunks: Vec<Result<FreshChunk, String>> =
                parallel::map_chunks(resolved.len(), PARALLEL_PRESENTATION_MIN_CHUNK, |range| {
                    let mut rows_out = Vec::with_capacity(range.len());
                    let mut patched = 0usize;
                    let mut rebuilt = 0usize;
                    for &(id, cached_pos) in &resolved[range] {
                        if let Some(position) = cached_pos
                            && base_rows[position].skin.is_none()
                            && base_rows[position].sprite_skin.is_none()
                        {
                            let (transform, world_matrix) =
                                world.presentation_transform(id, &world.entities[id])?;
                            let mut row = base_rows[position].clone();
                            row.translation = transform.translation;
                            row.rotation = transform.rotation;
                            row.scale = transform.scale;
                            row.world_matrix = Some(world_matrix);
                            patched += 1;
                            rows_out.push(row);
                        } else {
                            rebuilt += 1;
                            rows_out.push(world.presentation_row(id, &world.entities[id])?);
                        }
                    }
                    Ok((rows_out, patched, rebuilt))
                });
            for chunk in chunks {
                let (rows_out, patched, rebuilt) = chunk?;
                fresh.extend(rows_out);
                transform_patched += patched;
                full_rebuilt += rebuilt;
            }
        } else {
            for &id in &dirty.all {
                let cached_pos = if dirty.contains_full(id) {
                    None
                } else if structural_empty {
                    advance_cursor(base_rows, &mut base_cursor, id)
                } else {
                    base_rows
                        .binary_search_by(|row| row.id.as_str().cmp(id))
                        .ok()
                };
                if let Some(position) = cached_pos
                    && base_rows[position].skin.is_none()
                    && base_rows[position].sprite_skin.is_none()
                {
                    let (transform, world_matrix) =
                        world.presentation_transform(id, &world.entities[id])?;
                    let mut row = base_rows[position].clone();
                    row.translation = transform.translation;
                    row.rotation = transform.rotation;
                    row.scale = transform.scale;
                    row.world_matrix = Some(world_matrix);
                    transform_patched += 1;
                    fresh.push(row);
                } else {
                    full_rebuilt += 1;
                    fresh.push(world.presentation_row(id, &world.entities[id])?);
                }
            }
        }
        if !changes.structural.is_empty()
            && full.is_none()
            && (!has_active_modifiers || !rows.base_mirrors_published)
        {
            // Zero-clone structural patch fast path: all fallible row computations and
            // modifiers finish here before commit moves unchanged rows in-place.
            let mut removed_positions = Vec::new();
            for &id in &changes.structural {
                if !world.contains(id)
                    && let Ok(pos) = base_rows.binary_search_by(|row| row.id.as_str().cmp(id))
                {
                    removed_positions.push(pos);
                }
            }
            if removed_positions.len() > 1 {
                removed_positions.sort_unstable();
                removed_positions.dedup();
            }
            let (base_mirrors_published, fresh_base, fresh_published, modifiers_run) =
                if !has_active_modifiers && rows.base_mirrors_published {
                    (true, Vec::new(), fresh, 0)
                } else {
                    let mut derived = fresh.clone();
                    let ran = if !derived.is_empty() && has_active_modifiers {
                        world.run_presentation_modifiers(&mut derived, select)?
                    } else {
                        0
                    };
                    (false, fresh, derived, ran)
                };
            return Ok((
                Commit::StructuralPatch {
                    removed_positions,
                    base_mirrors_published,
                    fresh_base,
                    fresh_published,
                },
                None,
                ComputeStats {
                    transform_patched,
                    full_rebuilt,
                    modifiers_run,
                },
            ));
        }
        if !changes.structural.is_empty() || full.is_some() {
            // New base list in entity id order: fresh rows where dirty, the cached row
            // otherwise (by id: both lists are sorted by id).
            let mut fresh = fresh.into_iter().peekable();
            let mut base = Vec::with_capacity(world.entities.len());
            let mut old_cursor = 0usize;
            for id in world.entities.keys() {
                match fresh.next_if(|row| row.id == id) {
                    Some(row) => base.push(row),
                    None => {
                        let position = advance_cursor(base_rows, &mut old_cursor, id)
                            .expect("Clean rows are cached");
                        base.push(base_rows[position].clone());
                    }
                }
            }
            let (base_out, base_mirrors_published, published, modifiers_run) = if full.is_some() {
                if !has_active_modifiers {
                    (Vec::new(), true, base, 0)
                } else {
                    let mut published = base.clone();
                    let ran = world.run_presentation_modifiers(&mut published, select)?;
                    (base, false, published, ran)
                }
            } else if !has_active_modifiers && rows.base_mirrors_published {
                (Vec::new(), true, base, 0)
            } else {
                // Structural change without a full pass: re-derive the dirty rows as one
                // slice, reuse every other published row by id.
                let mut derived: Vec<RenderEntity> = Vec::with_capacity(dirty.all.len());
                let mut dirty_idx = 0usize;
                for row in &base {
                    while dirty_idx < dirty.all.len() && dirty.all[dirty_idx] < row.id.as_str() {
                        dirty_idx += 1;
                    }
                    if dirty_idx < dirty.all.len() && dirty.all[dirty_idx] == row.id.as_str() {
                        derived.push(row.clone());
                        dirty_idx += 1;
                    }
                }
                let ran = if !derived.is_empty() {
                    world.run_presentation_modifiers(&mut derived, select)?
                } else {
                    0
                };
                let mut derived = derived.into_iter().peekable();
                let mut pub_cursor = 0usize;
                let published = base
                    .iter()
                    .map(|row| {
                        derived
                            .next_if(|next| next.id == row.id)
                            .unwrap_or_else(|| {
                                let position =
                                    advance_cursor(published_rows, &mut pub_cursor, &row.id)
                                        .expect("Clean rows are published");
                                published_rows[position].clone()
                            })
                    })
                    .collect();
                (base, false, published, ran)
            };
            return Ok((
                Commit::Replace {
                    base: base_out,
                    base_mirrors_published,
                    published,
                },
                full,
                ComputeStats {
                    transform_patched,
                    full_rebuilt,
                    modifiers_run,
                },
            ));
        }
        // A step without dirty rows runs no modifier: every published row stands.
        let mut derived = fresh.clone();
        let modifiers_run = if !derived.is_empty() {
            world.run_presentation_modifiers(&mut derived, select)?
        } else {
            0
        };
        let mut base_cursor = 0usize;
        scratch.full_patches.reserve(fresh.len());
        for (base, published) in fresh.into_iter().zip(derived) {
            let position = advance_cursor(base_rows, &mut base_cursor, &base.id)
                .expect("No structural change");
            scratch.full_patches.push((position, Some(base), published));
        }
        Ok((
            Commit::PatchScratch,
            None,
            ComputeStats {
                transform_patched,
                full_rebuilt,
                modifiers_run,
            },
        ))
    }
}
