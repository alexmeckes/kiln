//! Direct steady-state fast path for dirty-row presentation (flat and hierarchical worlds).
use super::dependency_index::DependencyIndex;
use super::scratch::{
    Commit, ComputeStats, DirectFlatOutcome, PatchChunk, PresentationScratch, Rows, TransformPatch,
};
use super::{OnDemandPresentation, PresentationModifierScope, ScopedModifier, StepChanges};
use crate::*;

impl OnDemandPresentation {
    /// Direct steady-state fast path (flat AND hierarchical/skinned worlds): when there are
    /// no structural changes, no full modifier pass, and all active modifiers are per-row gated,
    /// resolve dirty row indices and propagate hierarchy/deformer subtrees directly in
    /// `PresentationScratch` using flat CSR `usize` graphs and generation-stamped `seen_marks`,
    /// eliminating per-tick `DirtySet`, `HashSet`, and `BTreeMap<String>` lookup overhead.
    pub(super) fn try_compute_direct_flat(
        world: &EngineWorld,
        rows: &Rows,
        published: &[RenderEntity],
        changes: &StepChanges<'_>,
        scratch: &mut PresentationScratch,
        #[cfg(test)] has_suppress_dirty: bool,
    ) -> Option<Result<DirectFlatOutcome, String>> {
        if !changes.structural.is_empty() {
            return None;
        }
        let has_graph = rows.index.has_graph()
            || changes
                .index
                .as_ref()
                .is_some_and(DependencyIndex::has_graph);
        #[cfg(test)]
        if has_suppress_dirty {
            return None;
        }
        if !changes.world_modifiers.is_empty()
            || !rows.world_modifiers.is_empty()
            || changes.rows_trigger(world).is_some()
        {
            return None;
        }
        scratch.clear();
        let mut entries = world.computed_dirty_entries().peekable();
        if entries.peek().is_none() {
            return Some(Ok((
                0,
                (
                    Commit::PatchScratch,
                    None,
                    ComputeStats {
                        transform_patched: 0,
                        full_rebuilt: 0,
                        modifiers_run: 0,
                    },
                ),
            )));
        }
        let select = |name: &str, modifier: &ScopedModifier| match modifier.scope {
            PresentationModifierScope::World { .. } => {
                changes.world_modifiers.iter().any(|active| active == name)
            }
            PresentationModifierScope::RowLocal | PresentationModifierScope::Rows { .. } => {
                modifier.gate.is_none_or(|ty| world.component_present(ty))
            }
        };
        let mut has_active_modifiers = false;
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
                    return None;
                }
            }
        }
        let base_rows = rows.base_slice(published);
        debug_assert_eq!(base_rows.len(), world.entities.len());
        let world_has_skins = changes.world_has_skins;
        let ordered_handles = world.entities.ordered_handles();
        let mut arch_masks: Option<Arc<[u64]>> = None;
        if has_graph {
            let result = (|| {
                const PARALLEL_PRESENTATION_THRESHOLD: usize = 512;
                const PARALLEL_PRESENTATION_MIN_CHUNK: usize = 64;

                let transform_ty = TypeId::of::<Transform>();
                let use_topo_mats = rows.index.has_hierarchy && !rows.index.has_irregular_hierarchy;
                for (_, position, ty, _) in entries {
                    if scratch.dirty_all_pos.last() != Some(&position) {
                        scratch.dirty_all_pos.push(position);
                    }
                    if ty == transform_ty {
                        if use_topo_mats {
                            scratch.moved_topo.push(rows.index.row_to_topo[position]);
                        } else {
                            scratch.moved_pos.push(position);
                        }
                    } else if scratch.dirty_full_pos.last() != Some(&position) {
                        scratch.dirty_full_pos.push(position);
                    }
                }
                let mut needs_sort_all = false;
                let mut needs_sort_full = false;
                let mut topo_mat_mark: Option<u32> = None;
                if use_topo_mats && !scratch.moved_topo.is_empty() {
                    let n = base_rows.len();
                    if scratch.moved_topo.len() > 1 {
                        scratch.moved_topo.sort_unstable();
                        scratch.moved_topo.dedup();
                    }
                    if scratch.topo_mats.len() < n {
                        scratch.topo_mats.resize(n, Mat4::IDENTITY);
                    }
                    let mark = scratch.begin_seen_pass(n);
                    let topo_nodes = &rows.index.topo_nodes;
                    for idx in 0..scratch.moved_topo.len() {
                        let root_topo = scratch.moved_topo[idx] as usize;
                        if scratch.seen_marks[root_topo] == mark {
                            // Ancestor already propagated this entire subtree; skip O(1).
                            continue;
                        }
                        let subtree_end = topo_nodes[root_topo].subtree_end as usize;
                        for topo_idx in root_topo..subtree_end {
                            scratch.seen_marks[topo_idx] = mark;
                            let node = topo_nodes[topo_idx];
                            let row_pos = node.row_pos as usize;
                            scratch.dirty_all_pos.push(row_pos);
                            scratch.seen_moved_pos.push(row_pos);
                            needs_sort_all = true;
                            let parent_mat = if node.parent_topo == u32::MAX {
                                Mat4::IDENTITY
                            } else {
                                let p_topo = node.parent_topo as usize;
                                if scratch.seen_marks[p_topo] == mark {
                                    scratch.topo_mats[p_topo]
                                } else {
                                    let p_row = topo_nodes[p_topo].row_pos as usize;
                                    Mat4::from_cols_array_2d(
                                        &base_rows[p_row]
                                            .world_matrix
                                            .expect("clean cached parent has world_matrix"),
                                    )
                                }
                            };
                            let mat = if let Some(t) = world.ecs.get::<Transform>(node.entity) {
                                parent_mat
                                    * Mat4::from_scale_rotation_translation(
                                        Vec3::from_array(t.scale),
                                        Quat::from_array(t.rotation),
                                        Vec3::from_array(t.translation),
                                    )
                            } else {
                                parent_mat
                            };
                            scratch.topo_mats[topo_idx] = mat;
                        }
                    }
                    topo_mat_mark = Some(mark);
                } else if !scratch.moved_pos.is_empty() {
                    let mark = scratch.begin_seen_pass(base_rows.len());
                    while let Some(pos) = scratch.moved_pos.pop() {
                        if scratch.seen_marks[pos] == mark {
                            continue;
                        }
                        scratch.seen_marks[pos] = mark;
                        scratch.dirty_all_pos.push(pos);
                        scratch.seen_moved_pos.push(pos);
                        needs_sort_all = true;
                        scratch
                            .moved_pos
                            .extend_from_slice(rows.index.irregular_children_csr.neighbors(pos));
                    }
                }
                if !scratch.seen_moved_pos.is_empty() {
                    let has_deformers = !rows.index.deformers_csr.is_empty()
                        || changes
                            .index
                            .as_ref()
                            .is_some_and(|idx| !idx.deformers_csr.is_empty());
                    if has_deformers {
                        for &pos in &scratch.seen_moved_pos {
                            for &owner_pos in rows.index.deformers_csr.neighbors(pos) {
                                scratch.dirty_all_pos.push(owner_pos);
                                scratch.dirty_full_pos.push(owner_pos);
                                needs_sort_all = true;
                                needs_sort_full = true;
                            }
                            if let Some(next_idx) = changes.index.as_ref() {
                                for &owner_pos in next_idx.deformers_csr.neighbors(pos) {
                                    scratch.dirty_all_pos.push(owner_pos);
                                    scratch.dirty_full_pos.push(owner_pos);
                                    needs_sort_all = true;
                                    needs_sort_full = true;
                                }
                            }
                        }
                    }
                }
                if needs_sort_all {
                    scratch.dirty_all_pos.sort_unstable();
                    scratch.dirty_all_pos.dedup();
                }
                if needs_sort_full {
                    scratch.dirty_full_pos.sort_unstable();
                    scratch.dirty_full_pos.dedup();
                }

                let dirty_count = scratch.dirty_all_pos.len();
                let mut full_rebuilt = 0usize;
                let entities = &rows.index.entities;
                let has_parent = &rows.index.has_parent;
                let row_to_topo = &rows.index.row_to_topo;

                let resolve_transform =
                    |position: usize,
                     id: &str,
                     seen_marks: &[u32],
                     topo_mats: &[Mat4]|
                     -> Result<(Transform, [[f32; 4]; 4]), String> {
                        if let Some(mark) = topo_mat_mark {
                            let topo_idx = row_to_topo[position] as usize;
                            if seen_marks[topo_idx] == mark {
                                let matrix = topo_mats[topo_idx];
                                if !matrix.is_finite() {
                                    return Err(format!(
                                        "Entity {id} has a non-finite world matrix"
                                    ));
                                }
                                let transform = EngineWorld::decompose_world_matrix(id, matrix)?;
                                return Ok((transform, matrix.to_cols_array_2d()));
                            }
                        }
                        world.presentation_transform_for(
                            id,
                            entities[position],
                            has_parent[position],
                        )
                    };

                if dirty_count >= PARALLEL_PRESENTATION_THRESHOLD && parallel::worker_count() > 1 {
                    let all_pure_transform = !has_active_modifiers
                        && scratch.dirty_full_pos.is_empty()
                        && (!world_has_skins
                            || scratch.dirty_all_pos.iter().all(|&pos| {
                                let cached = &base_rows[pos];
                                cached.skin.is_none() && cached.sprite_skin.is_none()
                            }));
                    if all_pure_transform {
                        scratch.transforms.resize(dirty_count, TransformPatch::ZERO);
                        let dirty_all = &scratch.dirty_all_pos;
                        let seen_marks = &scratch.seen_marks;
                        let topo_mats = &scratch.topo_mats;
                        parallel::try_for_each_chunk_mut(
                            &mut scratch.transforms,
                            PARALLEL_PRESENTATION_MIN_CHUNK,
                            |offset, out| {
                                let len = out.len();
                                for (slot, &position) in
                                    out.iter_mut().zip(&dirty_all[offset..offset + len])
                                {
                                    let cached = &base_rows[position];
                                    let (transform, world_matrix) = resolve_transform(
                                        position, &cached.id, seen_marks, topo_mats,
                                    )?;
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
                        let dirty_all = &scratch.dirty_all_pos;
                        let dirty_full = &scratch.dirty_full_pos;
                        let seen_marks = &scratch.seen_marks;
                        let topo_mats = &scratch.topo_mats;
                        let masks = world.presentation_arch_masks();
                        let chunks: Vec<Result<PatchChunk, String>> = parallel::map_chunks(
                            dirty_all.len(),
                            PARALLEL_PRESENTATION_MIN_CHUNK,
                            |range| {
                                let mut chunk = PatchChunk::default();
                                for &position in &dirty_all[range] {
                                    let cached = &base_rows[position];
                                    let entity = entities[position];
                                    let row_needs_modifier = has_active_modifiers && {
                                        let entity_ref = world.ecs.entity(entity);
                                        let archetype = entity_ref.archetype();
                                        gate_ids.iter().any(|&comp_id| archetype.contains(comp_id))
                                    };
                                    if dirty_full.binary_search(&position).is_err()
                                        && cached.skin.is_none()
                                        && cached.sprite_skin.is_none()
                                    {
                                        let (transform, world_matrix) = resolve_transform(
                                            position, &cached.id, seen_marks, topo_mats,
                                        )?;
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
                                        let handle = ordered_handles[position];
                                        let id = world.entities.id_by_handle_live(handle);
                                        let meta = world.entities.meta_by_handle_live(handle);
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
                    scratch
                        .transforms
                        .reserve(dirty_count.saturating_sub(scratch.dirty_full_pos.len()));
                    let mut full_idx = 0usize;
                    let full_len = scratch.dirty_full_pos.len();
                    for idx in 0..dirty_count {
                        let position = scratch.dirty_all_pos[idx];
                        while full_idx < full_len && scratch.dirty_full_pos[full_idx] < position {
                            full_idx += 1;
                        }
                        let is_full =
                            full_idx < full_len && scratch.dirty_full_pos[full_idx] == position;
                        let cached = &base_rows[position];
                        let entity = entities[position];
                        let row_needs_modifier = has_active_modifiers && {
                            let entity_ref = world.ecs.entity(entity);
                            let archetype = entity_ref.archetype();
                            scratch
                                .active_gate_ids
                                .iter()
                                .any(|&comp_id| archetype.contains(comp_id))
                        };
                        if !is_full && cached.skin.is_none() && cached.sprite_skin.is_none() {
                            let (transform, world_matrix) = resolve_transform(
                                position,
                                &cached.id,
                                &scratch.seen_marks,
                                &scratch.topo_mats,
                            )?;
                            if !row_needs_modifier {
                                scratch.transforms.push(TransformPatch {
                                    position,
                                    translation: transform.translation,
                                    rotation: transform.rotation,
                                    scale: transform.scale,
                                    world_matrix,
                                });
                            } else {
                                let mut row =
                                    if let Some(mut slot) = scratch.take_reusable(&cached.id) {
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
                            let handle = ordered_handles[position];
                            let id = world.entities.id_by_handle_live(handle);
                            let meta = world.entities.meta_by_handle_live(handle);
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
                            crate::world_presentation::clone_render_entity_in_place(
                                &mut slot, fresh,
                            );
                            slot
                        } else {
                            fresh.clone()
                        };
                        scratch.derived_scratch.push(row);
                    }
                    let ran =
                        world.run_presentation_modifiers(&mut scratch.derived_scratch, select)?;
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
                Ok((
                    dirty_count,
                    (
                        Commit::PatchScratch,
                        None,
                        ComputeStats {
                            transform_patched,
                            full_rebuilt,
                            modifiers_run,
                        },
                    ),
                ))
            })();
            return Some(result);
        }
        let result = (|| {
            const PARALLEL_PRESENTATION_THRESHOLD: usize = 512;
            const PARALLEL_PRESENTATION_MIN_CHUNK: usize = 64;

            let mut dirty_count = 0usize;
            let mut full_rebuilt = 0usize;
            let transform_ty = TypeId::of::<Transform>();
            if entries.len() >= PARALLEL_PRESENTATION_THRESHOLD && parallel::worker_count() > 1 {
                scratch.collapsed.reserve(entries.len());
                let mut all_pure_transform = !has_active_modifiers;
                while let Some((entity, position, ty, _)) = entries.next() {
                    let mut transform_only = ty == transform_ty;
                    while let Some(&(_, next_pos, next_ty, _)) = entries.peek() {
                        if next_pos != position {
                            break;
                        }
                        if next_ty != transform_ty {
                            transform_only = false;
                        }
                        entries.next();
                    }
                    if all_pure_transform
                        && (!transform_only
                            || (world_has_skins && {
                                let cached = &base_rows[position];
                                cached.skin.is_some() || cached.sprite_skin.is_some()
                            }))
                    {
                        all_pure_transform = false;
                    }
                    scratch.collapsed.push((entity, position, transform_only));
                }
                dirty_count = scratch.collapsed.len();
                if dirty_count >= PARALLEL_PRESENTATION_THRESHOLD && all_pure_transform {
                    scratch.transforms.resize(dirty_count, TransformPatch::ZERO);
                    let collapsed = &scratch.collapsed;
                    parallel::try_for_each_chunk_mut(
                        &mut scratch.transforms,
                        PARALLEL_PRESENTATION_MIN_CHUNK,
                        |offset, out| {
                            let len = out.len();
                            for (slot, &(entity, position, _)) in
                                out.iter_mut().zip(&collapsed[offset..offset + len])
                            {
                                let (transform, world_matrix) =
                                    world.root_presentation_transform_entity(entity)?;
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
                } else if dirty_count >= PARALLEL_PRESENTATION_THRESHOLD {
                    let gate_ids = &scratch.active_gate_ids;
                    let collapsed = &scratch.collapsed;
                    let masks = world.presentation_arch_masks();
                    let chunks: Vec<Result<PatchChunk, String>> = parallel::map_chunks(
                        collapsed.len(),
                        PARALLEL_PRESENTATION_MIN_CHUNK,
                        |range| {
                            let mut chunk = PatchChunk::default();
                            for &(entity, position, transform_only) in &collapsed[range] {
                                let cached = &base_rows[position];
                                let row_needs_modifier = has_active_modifiers && {
                                    let entity_ref = world.ecs.entity(entity);
                                    let archetype = entity_ref.archetype();
                                    gate_ids.iter().any(|&comp_id| archetype.contains(comp_id))
                                };
                                if transform_only
                                    && (!world_has_skins
                                        || (cached.skin.is_none() && cached.sprite_skin.is_none()))
                                {
                                    debug_assert!(
                                        world.entities[cached.id.as_str()].parent.is_none()
                                    );
                                    let (transform, world_matrix) =
                                        world.root_presentation_transform_entity(entity)?;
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
                                    let handle = ordered_handles[position];
                                    let id = world.entities.id_by_handle_live(handle);
                                    let meta = world.entities.meta_by_handle_live(handle);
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
                } else {
                    for &(entity, position, transform_only) in &scratch.collapsed {
                        let row_needs_modifier = has_active_modifiers && {
                            let entity_ref = world.ecs.entity(entity);
                            let archetype = entity_ref.archetype();
                            scratch
                                .active_gate_ids
                                .iter()
                                .any(|&comp_id| archetype.contains(comp_id))
                        };
                        if transform_only
                            && (!world_has_skins || {
                                let cached = &base_rows[position];
                                cached.skin.is_none() && cached.sprite_skin.is_none()
                            })
                        {
                            let (transform, world_matrix) =
                                world.root_presentation_transform_entity(entity)?;
                            if !row_needs_modifier {
                                scratch.transforms.push(TransformPatch {
                                    position,
                                    translation: transform.translation,
                                    rotation: transform.rotation,
                                    scale: transform.scale,
                                    world_matrix,
                                });
                            } else {
                                let cached = &base_rows[position];
                                let mut row = if let Some(mut slot) =
                                    super::scratch::take_reusable_from(
                                        &mut scratch.reuse_pool,
                                        &cached.id,
                                    ) {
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
                            let handle = ordered_handles[position];
                            let id = world.entities.id_by_handle_live(handle);
                            let meta = world.entities.meta_by_handle_live(handle);
                            let row = if let Some(mut slot) =
                                super::scratch::take_reusable_from(&mut scratch.reuse_pool, id)
                            {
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
                                    if let Some(mut slot) = super::scratch::take_reusable_from(
                                        &mut scratch.reuse_pool,
                                        id,
                                    ) {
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
            } else {
                while let Some((entity, position, ty, _)) = entries.next() {
                    let mut transform_only = ty == transform_ty;
                    while let Some(&(_, next_pos, next_ty, _)) = entries.peek() {
                        if next_pos != position {
                            break;
                        }
                        if next_ty != transform_ty {
                            transform_only = false;
                        }
                        entries.next();
                    }
                    dirty_count += 1;
                    let row_needs_modifier = has_active_modifiers && {
                        let entity_ref = world.ecs.entity(entity);
                        let archetype = entity_ref.archetype();
                        scratch
                            .active_gate_ids
                            .iter()
                            .any(|&comp_id| archetype.contains(comp_id))
                    };
                    if transform_only
                        && (!world_has_skins || {
                            let cached = &base_rows[position];
                            cached.skin.is_none() && cached.sprite_skin.is_none()
                        })
                    {
                        let (transform, world_matrix) =
                            world.root_presentation_transform_entity(entity)?;
                        if !row_needs_modifier {
                            if scratch.transforms.is_empty() {
                                scratch.transforms.reserve(entries.len() + 1);
                            }
                            scratch.transforms.push(TransformPatch {
                                position,
                                translation: transform.translation,
                                rotation: transform.rotation,
                                scale: transform.scale,
                                world_matrix,
                            });
                        } else {
                            let cached = &base_rows[position];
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
                        let handle = ordered_handles[position];
                        let id = world.entities.id_by_handle_live(handle);
                        let meta = world.entities.meta_by_handle_live(handle);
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
            Ok((
                dirty_count,
                (
                    Commit::PatchScratch,
                    None,
                    ComputeStats {
                        transform_patched,
                        full_rebuilt,
                        modifiers_run,
                    },
                ),
            ))
        })();
        Some(result)
    }
}
