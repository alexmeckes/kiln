//! Fast in-memory typed snapshot/restore (`FastSnapshot`) for sub-50µs rollback and
//! replay scrubbing without JSON encoding or model re-validation.
//!
//! Canonical JSON `Engine::checkpoint()` / `Engine::restore()` remain the portable
//! wire/save contract and are 100% bit-identical before and after a `fast_restore()`.

use crate::{
    Component, EcsWorld, Engine, EngineWorld, Entity, EntityMeta, GameEvent, Mutable, Registry,
    Skin, SpriteSkin2d, Transform, entity_table::EntityTable, hierarchy, tick_dirty, typed_queries,
};
use bevy_ecs::component::ComponentId;
use std::{
    any::{Any, TypeId},
    collections::{BTreeMap, VecDeque},
    sync::{Arc, OnceLock},
};

/// Compact columnar component buffer stored inside [`FastSnapshot`].
pub(crate) enum SnapshotColumn<T> {
    /// Every live entity `0..N` in canonical order carries `T`.
    Dense(Vec<T>),
    /// Only the listed `(ordered_position, value)` entities carry `T`.
    Sparse(Vec<(u32, T)>),
    /// Copy-on-write 1-level delta over an immutable `Dense` or `Sparse` keyframe.
    /// `patches` is sorted by strictly ascending `ordered_position`.
    Delta {
        base: Arc<dyn Any + Send + Sync>,
        patches: Vec<(u32, T)>,
    },
}

#[inline]
fn write_component_in_place<T: Component<Mutability = Mutable> + Clone>(
    ecs: &mut EcsWorld,
    entity: Entity,
    val: &T,
) {
    if let Some(mut dst) = ecs.get_mut::<T>(entity) {
        dst.as_mut().clone_from(val);
    } else {
        ecs.entity_mut(entity).insert(val.clone());
    }
}

fn capture_fresh_column<T: Component<Mutability = Mutable> + Clone>(
    ecs: &EcsWorld,
    ordered_ecs: &[Entity],
) -> Option<SnapshotColumn<T>> {
    let n = ordered_ecs.len();
    if let Some(first) = ecs.get::<T>(ordered_ecs[0]) {
        let mut dense = Vec::with_capacity(n);
        dense.push(first.clone());
        for (pos, &entity) in ordered_ecs.iter().enumerate().skip(1) {
            if let Some(val) = ecs.get::<T>(entity) {
                dense.push(val.clone());
            } else {
                let mut sparse = Vec::with_capacity(dense.len().saturating_add(16));
                for (i, v) in dense.into_iter().enumerate() {
                    sparse.push((i as u32, v));
                }
                for (rest_pos, &rest_ent) in ordered_ecs.iter().enumerate().skip(pos + 1) {
                    if let Some(val) = ecs.get::<T>(rest_ent) {
                        sparse.push((rest_pos as u32, val.clone()));
                    }
                }
                return Some(SnapshotColumn::Sparse(sparse));
            }
        }
        return Some(SnapshotColumn::Dense(dense));
    }
    let mut sparse: Vec<(u32, T)> = Vec::new();
    for (pos, &entity) in ordered_ecs.iter().enumerate().skip(1) {
        if let Some(val) = ecs.get::<T>(entity) {
            sparse.push((pos as u32, val.clone()));
        }
    }
    if sparse.is_empty() {
        None
    } else {
        Some(SnapshotColumn::Sparse(sparse))
    }
}

pub(crate) fn snapshot_column_into_typed<T: Component<Mutability = Mutable> + Clone>(
    ecs: &EcsWorld,
    ordered_ecs: &[Entity],
    recycled: Option<Arc<dyn Any + Send + Sync>>,
) -> Option<Arc<dyn Any + Send + Sync>> {
    ecs.components().get_id(TypeId::of::<T>())?;
    if ordered_ecs.is_empty() {
        return None;
    }
    if let Some(mut rec) = recycled
        && let Some(any_mut) = Arc::get_mut(&mut rec)
        && let Some(col_mut) = any_mut.downcast_mut::<SnapshotColumn<T>>()
    {
        match col_mut {
            SnapshotColumn::Dense(values) if values.len() == ordered_ecs.len() => {
                let mut all_present = true;
                for (dst, &entity) in values.iter_mut().zip(ordered_ecs) {
                    if let Some(val) = ecs.get::<T>(entity) {
                        dst.clone_from(val);
                    } else {
                        all_present = false;
                        break;
                    }
                }
                if all_present {
                    return Some(rec);
                }
                let fresh = capture_fresh_column::<T>(ecs, ordered_ecs)?;
                *col_mut = fresh;
                return Some(rec);
            }
            SnapshotColumn::Sparse(entries) => {
                let mut write = 0usize;
                for (pos, &entity) in ordered_ecs.iter().enumerate() {
                    if let Some(val) = ecs.get::<T>(entity) {
                        if write < entries.len() {
                            entries[write].0 = pos as u32;
                            entries[write].1.clone_from(val);
                        } else {
                            entries.push((pos as u32, val.clone()));
                        }
                        write += 1;
                    }
                }
                entries.truncate(write);
                if entries.is_empty() {
                    return None;
                }
                return Some(rec);
            }
            _ => {
                let fresh = capture_fresh_column::<T>(ecs, ordered_ecs)?;
                *col_mut = fresh;
                return Some(rec);
            }
        }
    }
    capture_fresh_column::<T>(ecs, ordered_ecs)
        .map(|col| Arc::new(col) as Arc<dyn Any + Send + Sync>)
}

fn count_merged_positions<T>(prev_patches: &[(u32, T)], dirty_positions: &[u32]) -> usize {
    let mut i = 0usize;
    let mut j = 0usize;
    let mut count = 0usize;
    while i < prev_patches.len() && j < dirty_positions.len() {
        let a = prev_patches[i].0;
        let b = dirty_positions[j];
        if a < b {
            i += 1;
        } else if b < a {
            j += 1;
        } else {
            i += 1;
            j += 1;
        }
        count += 1;
    }
    count + (prev_patches.len() - i) + (dirty_positions.len() - j)
}

fn fill_merged_patches<T: Component<Mutability = Mutable> + Clone>(
    ecs: &EcsWorld,
    ordered_ecs: &[Entity],
    prev_patches: &[(u32, T)],
    dirty_positions: &[u32],
    out: &mut Vec<(u32, T)>,
) {
    let mut i = 0usize;
    let mut j = 0usize;
    let mut write = 0usize;
    let push_or_assign = |out: &mut Vec<(u32, T)>, write: &mut usize, pos: u32, val: &T| {
        if *write < out.len() {
            out[*write].0 = pos;
            out[*write].1.clone_from(val);
        } else {
            out.push((pos, val.clone()));
        }
        *write += 1;
    };
    while i < prev_patches.len() && j < dirty_positions.len() {
        let a = prev_patches[i].0;
        let b = dirty_positions[j];
        if a < b {
            push_or_assign(out, &mut write, a, &prev_patches[i].1);
            i += 1;
        } else {
            if let Some(val) = ecs.get::<T>(ordered_ecs[b as usize]) {
                push_or_assign(out, &mut write, b, val);
            }
            if a == b {
                i += 1;
            }
            j += 1;
        }
    }
    while i < prev_patches.len() {
        push_or_assign(out, &mut write, prev_patches[i].0, &prev_patches[i].1);
        i += 1;
    }
    while j < dirty_positions.len() {
        let b = dirty_positions[j];
        if let Some(val) = ecs.get::<T>(ordered_ecs[b as usize]) {
            push_or_assign(out, &mut write, b, val);
        }
        j += 1;
    }
    out.truncate(write);
}

pub(crate) fn snapshot_column_delta_typed<T: Component<Mutability = Mutable> + Clone>(
    prev_any: &Arc<dyn Any + Send + Sync>,
    ecs: &EcsWorld,
    ordered_ecs: &[Entity],
    dirty_positions: &[u32],
    recycled: Option<Arc<dyn Any + Send + Sync>>,
) -> Option<Arc<dyn Any + Send + Sync>> {
    let prev_col = prev_any
        .downcast_ref::<SnapshotColumn<T>>()
        .expect("FastSnapshot column type mismatch");
    let (base_any, prev_patches): (&Arc<dyn Any + Send + Sync>, &[(u32, T)]) = match prev_col {
        SnapshotColumn::Dense(_) | SnapshotColumn::Sparse(_) => (prev_any, &[]),
        SnapshotColumn::Delta { base, patches } => (base, patches.as_slice()),
    };
    let base_len = match base_any
        .downcast_ref::<SnapshotColumn<T>>()
        .expect("FastSnapshot Delta base type mismatch")
    {
        SnapshotColumn::Dense(v) => v.len(),
        SnapshotColumn::Sparse(v) => v.len(),
        SnapshotColumn::Delta { .. } => unreachable!("Delta base must be Dense or Sparse"),
    };
    let merged_len = count_merged_positions(prev_patches, dirty_positions);
    let delta_limit = (base_len / 4).max(8);
    if merged_len < base_len && merged_len <= delta_limit {
        if let Some(mut rec) = recycled
            && let Some(any_mut) = Arc::get_mut(&mut rec)
            && let Some(col_mut) = any_mut.downcast_mut::<SnapshotColumn<T>>()
        {
            match col_mut {
                SnapshotColumn::Delta { base, patches } => {
                    *base = Arc::clone(base_any);
                    fill_merged_patches(ecs, ordered_ecs, prev_patches, dirty_positions, patches);
                    return Some(rec);
                }
                _ => {
                    let mut patches = Vec::with_capacity(merged_len);
                    fill_merged_patches(
                        ecs,
                        ordered_ecs,
                        prev_patches,
                        dirty_positions,
                        &mut patches,
                    );
                    *col_mut = SnapshotColumn::Delta {
                        base: Arc::clone(base_any),
                        patches,
                    };
                    return Some(rec);
                }
            }
        }
        let mut patches = Vec::with_capacity(merged_len);
        fill_merged_patches(
            ecs,
            ordered_ecs,
            prev_patches,
            dirty_positions,
            &mut patches,
        );
        return Some(Arc::new(SnapshotColumn::Delta {
            base: Arc::clone(base_any),
            patches,
        }));
    }
    snapshot_column_into_typed::<T>(ecs, ordered_ecs, recycled)
}

#[inline]
fn lookup_base_value<T>(base_col: &SnapshotColumn<T>, pos: u32) -> Option<&T> {
    match base_col {
        SnapshotColumn::Dense(values) => values.get(pos as usize),
        SnapshotColumn::Sparse(entries) => entries
            .binary_search_by_key(&pos, |e| e.0)
            .ok()
            .map(|idx| &entries[idx].1),
        SnapshotColumn::Delta { .. } => unreachable!("Delta base must be Dense or Sparse"),
    }
}

fn restore_full_column_in_place<T: Component<Mutability = Mutable> + Clone>(
    col: &SnapshotColumn<T>,
    ecs: &mut EcsWorld,
    ordered_ecs: &[Entity],
) {
    match col {
        SnapshotColumn::Dense(values) => {
            for (&entity, val) in ordered_ecs.iter().zip(values) {
                write_component_in_place(ecs, entity, val);
            }
        }
        SnapshotColumn::Sparse(entries) => {
            for &(pos, ref val) in entries {
                write_component_in_place(ecs, ordered_ecs[pos as usize], val);
            }
        }
        SnapshotColumn::Delta { base, patches } => {
            let base_col = base
                .downcast_ref::<SnapshotColumn<T>>()
                .expect("FastSnapshot Delta base type mismatch");
            restore_full_column_in_place(base_col, ecs, ordered_ecs);
            for &(pos, ref val) in patches {
                write_component_in_place(ecs, ordered_ecs[pos as usize], val);
            }
        }
    }
}

/// Restore a component column in place on unchanged topology.
///
/// Returns `true` when the O(dirty) delta restore path ran and `touched_positions`
/// contains every position modified by this column; returns `false` when a full column
/// restore was performed.
pub(crate) fn restore_column_in_place_delta_typed<T: Component<Mutability = Mutable> + Clone>(
    column_arc: &Arc<dyn Any + Send + Sync>,
    cached_arc: Option<&Arc<dyn Any + Send + Sync>>,
    live_dirty: Option<&[u32]>,
    ecs: &mut EcsWorld,
    ordered_ecs: &[Entity],
    touched_positions: &mut Vec<u32>,
) -> bool {
    let snap_col = column_arc
        .downcast_ref::<SnapshotColumn<T>>()
        .expect("FastSnapshot column type mismatch");
    if let Some(cached_arc) = cached_arc
        && let Some(live_dirty) = live_dirty
    {
        let cached_col = cached_arc
            .downcast_ref::<SnapshotColumn<T>>()
            .expect("FastSnapshot cached column type mismatch");
        let (snap_base, snap_patches): (&Arc<dyn Any + Send + Sync>, &[(u32, T)]) = match snap_col {
            SnapshotColumn::Dense(_) | SnapshotColumn::Sparse(_) => (column_arc, &[]),
            SnapshotColumn::Delta { base, patches } => (base, patches.as_slice()),
        };
        let (cached_base, cached_patches): (&Arc<dyn Any + Send + Sync>, &[(u32, T)]) =
            match cached_col {
                SnapshotColumn::Dense(_) | SnapshotColumn::Sparse(_) => (cached_arc, &[]),
                SnapshotColumn::Delta { base, patches } => (base, patches.as_slice()),
            };
        if Arc::ptr_eq(snap_base, cached_base) {
            let base_col = snap_base
                .downcast_ref::<SnapshotColumn<T>>()
                .expect("FastSnapshot Delta base type mismatch");
            for &(pos, ref val) in snap_patches {
                write_component_in_place(ecs, ordered_ecs[pos as usize], val);
                touched_positions.push(pos);
            }
            for &(pos, _) in cached_patches {
                if snap_patches.binary_search_by_key(&pos, |e| e.0).is_err()
                    && let Some(val) = lookup_base_value(base_col, pos)
                {
                    write_component_in_place(ecs, ordered_ecs[pos as usize], val);
                    touched_positions.push(pos);
                }
            }
            for &pos in live_dirty {
                if snap_patches.binary_search_by_key(&pos, |e| e.0).is_err()
                    && cached_patches.binary_search_by_key(&pos, |e| e.0).is_err()
                    && let Some(val) = lookup_base_value(base_col, pos)
                {
                    write_component_in_place(ecs, ordered_ecs[pos as usize], val);
                    touched_positions.push(pos);
                }
            }
            return true;
        }
    }
    restore_full_column_in_place(snap_col, ecs, ordered_ecs);
    false
}

pub(crate) fn restore_column_insert_typed<T: Component<Mutability = Mutable> + Clone>(
    column: &dyn Any,
    ecs: &mut EcsWorld,
    ordered_ecs: &[Entity],
) {
    let col = column
        .downcast_ref::<SnapshotColumn<T>>()
        .expect("FastSnapshot column type mismatch");
    match col {
        SnapshotColumn::Dense(values) => {
            for (&entity, val) in ordered_ecs.iter().zip(values) {
                ecs.entity_mut(entity).insert(val.clone());
            }
        }
        SnapshotColumn::Sparse(entries) => {
            for &(pos, ref val) in entries {
                ecs.entity_mut(ordered_ecs[pos as usize])
                    .insert(val.clone());
            }
        }
        SnapshotColumn::Delta { base, patches } => {
            restore_column_insert_typed::<T>(base.as_ref(), ecs, ordered_ecs);
            for &(pos, ref val) in patches {
                ecs.entity_mut(ordered_ecs[pos as usize])
                    .insert(val.clone());
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct EntitySnapshotMeta {
    pub(crate) id: Arc<str>,
    pub(crate) uuid: Option<u128>,
    pub(crate) label: String,
    pub(crate) parent: Option<String>,
    pub(crate) canonical_uuid: bool,
    pub(crate) label_valid: bool,
}

/// Shared immutable token representing one live entity/archetype topology generation.
///
/// Any structural mutation (spawn, despawn, reparent, component add/remove, batch commit)
/// replaces the world's `Arc<TopologyToken>`, guaranteeing ABA-free O(1) topology equality
/// checks (`Arc::ptr_eq`) and zero-clone sharing of entity metadata across consecutive
/// [`FastSnapshot`] captures.
#[derive(Default)]
pub(crate) struct TopologyToken {
    entities: OnceLock<Arc<[EntitySnapshotMeta]>>,
}

impl TopologyToken {
    pub(crate) fn cached_entities(&self, table: &EntityTable) -> &Arc<[EntitySnapshotMeta]> {
        self.entities.get_or_init(|| {
            let mut out = Vec::with_capacity(table.len());
            for (id, meta) in table.iter_arcs() {
                let uuid = crate::entity_table::parse_canonical_uuid(id);
                out.push(EntitySnapshotMeta {
                    id: Arc::clone(id),
                    uuid,
                    label: meta.label.clone(),
                    parent: meta.parent.clone(),
                    canonical_uuid: meta.canonical_uuid,
                    label_valid: meta.label_valid,
                });
            }
            Arc::from(out)
        })
    }
}

const MAX_SAFE_SNAPSHOT_TICK_DELTA: u32 = 1_000_000;

/// Per-world immutable column and resource cache for [`EngineWorld::fast_snapshot`] and
/// [`EngineWorld::fast_restore`]. Unchanged component columns and resources are shared
/// via `Arc::clone` in O(1) across consecutive snapshots and skipped during same-topology
/// restores; small per-tick mutations capture and restore only O(dirty) entities via
/// 1-level copy-on-write `Delta` columns.
#[derive(Default)]
pub(crate) struct FastSnapshotCache {
    topology_token: Option<Arc<TopologyToken>>,
    ecs_id: Option<bevy_ecs::world::WorldId>,
    world_swap_epoch: u64,
    last_capture_mutation_seq: u64,
    last_capture_hash_step_seq: u64,
    last_capture_scan_seq: u64,
    last_capture_change_tick: bevy_ecs::change_detection::Tick,
    columns: Vec<Option<Arc<dyn Any + Send + Sync>>>,
    /// Present registered component `(registry_index, ComponentId)` pairs for this topology.
    present_comp_indices: Vec<(usize, ComponentId)>,
    /// Cached `(resource_version, Arc<Resource>)` parallel to `world.resources`.
    resources: Vec<(u64, Arc<dyn Any + Send + Sync>)>,
    /// Handle slot index -> canonical ordered position (`u32::MAX` if absent).
    handle_to_pos: Vec<u32>,
    /// Reusable O(dirty) scratch buffers.
    dirty_positions: Vec<u32>,
    comp_dirty_positions: Vec<u32>,
    recycled_columns: Vec<Option<Arc<dyn Any + Send + Sync>>>,
}

#[derive(Clone, Copy)]
struct SnapshotCacheMeta<'a> {
    topology_token: &'a Arc<TopologyToken>,
    ecs_id: bevy_ecs::world::WorldId,
    world_swap_epoch: u64,
    mutation_seq: u64,
    hash_step_seq: u64,
    scan_seq: u64,
    change_tick: bevy_ecs::change_detection::Tick,
    component_count: usize,
    resource_count: usize,
}

impl FastSnapshotCache {
    #[inline]
    fn matches_meta(&self, meta: SnapshotCacheMeta<'_>) -> bool {
        self.topology_token
            .as_ref()
            .is_some_and(|tok| Arc::ptr_eq(tok, meta.topology_token))
            && self.ecs_id == Some(meta.ecs_id)
            && self.world_swap_epoch == meta.world_swap_epoch
            && self.columns.len() == meta.component_count
            && self.resources.len() == meta.resource_count
            && meta
                .change_tick
                .get()
                .wrapping_sub(self.last_capture_change_tick.get())
                < MAX_SAFE_SNAPSHOT_TICK_DELTA
    }

    #[inline]
    fn matches_world(
        &self,
        world: &EngineWorld,
        this_run: bevy_ecs::change_detection::Tick,
    ) -> bool {
        self.matches_meta(SnapshotCacheMeta {
            topology_token: &world.topology_token,
            ecs_id: world.ecs.id(),
            world_swap_epoch: world.tick_dirty.world_swap_epoch(),
            mutation_seq: world.tick_dirty.mutation_seq(),
            hash_step_seq: world.tick_dirty.hash_step_seq(),
            scan_seq: world.tick_dirty.scan_mark_seq(),
            change_tick: this_run,
            component_count: world.registry.components.len(),
            resource_count: world.resources.len(),
        })
    }

    #[inline]
    fn can_use_fast_log(&self, tick_dirty: &tick_dirty::TickDirty) -> bool {
        let step_seq = tick_dirty.hash_step_seq();
        let scan_seq = tick_dirty.scan_mark_seq();
        scan_seq == self.last_capture_scan_seq
            && (step_seq == self.last_capture_hash_step_seq
                || step_seq == self.last_capture_hash_step_seq.wrapping_add(1))
    }

    fn populate_handle_to_pos(&mut self, table: &EntityTable) {
        let slot_cap = table.slot_capacity();
        self.handle_to_pos.clear();
        self.handle_to_pos.resize(slot_cap, u32::MAX);
        for (pos, &handle) in table.ordered_handles().iter().enumerate() {
            self.handle_to_pos[handle.index()] = pos as u32;
        }
    }

    fn collect_fast_dirty_positions(&mut self, tick_dirty: &tick_dirty::TickDirty) {
        self.dirty_positions.clear();
        let step_seq = tick_dirty.hash_step_seq();
        if step_seq == self.last_capture_hash_step_seq.wrapping_add(1) {
            for &raw in tick_dirty.prev_hash_dirty_handles() {
                if let Some(&pos) = self.handle_to_pos.get(raw as usize)
                    && pos != u32::MAX
                {
                    self.dirty_positions.push(pos);
                }
            }
        }
        for &raw in tick_dirty.curr_hash_dirty_handles() {
            if let Some(&pos) = self.handle_to_pos.get(raw as usize)
                && pos != u32::MAX
            {
                self.dirty_positions.push(pos);
            }
        }
        if self.dirty_positions.len() > 1 {
            self.dirty_positions.sort_unstable();
            self.dirty_positions.dedup();
        }
    }

    fn seed_from_restore(
        &mut self,
        registry: &Registry,
        ecs: &EcsWorld,
        entities: &EntityTable,
        tick_dirty: &tick_dirty::TickDirty,
        meta: SnapshotCacheMeta<'_>,
        snapshot: &FastSnapshot,
    ) {
        let topology_changed = !self
            .topology_token
            .as_ref()
            .is_some_and(|tok| Arc::ptr_eq(tok, meta.topology_token))
            || self.ecs_id != Some(meta.ecs_id);
        self.columns.clear();
        self.columns.resize_with(meta.component_count, || None);
        self.present_comp_indices.clear();
        for (idx, col) in &snapshot.columns {
            if let Some(slot) = self.columns.get_mut(*idx) {
                *slot = Some(Arc::clone(col));
            }
            if let Some(binding) = registry.components.values().nth(*idx)
                && let Some(comp_id) = ecs.components().get_id(binding.ty)
            {
                self.present_comp_indices.push((*idx, comp_id));
            }
        }
        if topology_changed || self.handle_to_pos.len() != entities.slot_capacity() {
            self.populate_handle_to_pos(entities);
        }
        self.resources.clear();
        self.resources.reserve(snapshot.resources.len());
        for (slot, res) in snapshot.resources.iter().enumerate() {
            self.resources
                .push((tick_dirty.resource_version(slot), Arc::clone(res)));
        }
        self.topology_token = Some(Arc::clone(meta.topology_token));
        self.ecs_id = Some(meta.ecs_id);
        self.world_swap_epoch = meta.world_swap_epoch;
        self.last_capture_mutation_seq = meta.mutation_seq;
        self.last_capture_hash_step_seq = meta.hash_step_seq;
        self.last_capture_scan_seq = meta.scan_seq;
        self.last_capture_change_tick = meta.change_tick;
    }
}

fn collect_changed_positions_in_subset(
    ecs: &EcsWorld,
    ordered_ecs: &[Entity],
    positions: &[u32],
    comp_id: ComponentId,
    boundary: bevy_ecs::change_detection::Tick,
    this_run: bevy_ecs::change_detection::Tick,
    out: &mut Vec<u32>,
) {
    out.clear();
    for &pos in positions {
        let entity_ref = ecs.entity(ordered_ecs[pos as usize]);
        if entity_ref.archetype().contains(comp_id)
            && entity_ref
                .get_change_ticks_by_id(comp_id)
                .is_some_and(|ticks| ticks.is_changed(boundary, this_run))
        {
            out.push(pos);
        }
    }
}

fn collect_changed_positions_full(
    ecs: &EcsWorld,
    ordered_ecs: &[Entity],
    comp_id: ComponentId,
    boundary: bevy_ecs::change_detection::Tick,
    this_run: bevy_ecs::change_detection::Tick,
    out: &mut Vec<u32>,
) {
    out.clear();
    for (pos, &ent) in ordered_ecs.iter().enumerate() {
        let entity_ref = ecs.entity(ent);
        if entity_ref.archetype().contains(comp_id)
            && entity_ref
                .get_change_ticks_by_id(comp_id)
                .is_some_and(|ticks| ticks.is_changed(boundary, this_run))
        {
            out.push(pos as u32);
        }
    }
}

fn column_changed_since_by_id(
    ecs: &EcsWorld,
    ordered_ecs: &[Entity],
    comp_id: ComponentId,
    boundary: bevy_ecs::change_detection::Tick,
    this_run: bevy_ecs::change_detection::Tick,
) -> bool {
    ordered_ecs.iter().any(|&ent| {
        let entity_ref = ecs.entity(ent);
        entity_ref.archetype().contains(comp_id)
            && entity_ref
                .get_change_ticks_by_id(comp_id)
                .is_some_and(|ticks| ticks.is_changed(boundary, this_run))
    })
}

/// Summary of what `EngineWorld::fast_restore_with_delta` actually modified, used by
/// `Engine::fast_restore` to patch `OnDemandPresentation` in O(dirty) when possible.
pub(crate) struct FastRestoreDelta {
    pub(crate) same_topology: bool,
    pub(crate) transform_only: bool,
    pub(crate) skin_changed: bool,
    pub(crate) has_exact_positions: bool,
}

/// Fast, typed, in-memory snapshot of an [`EngineWorld`] or [`Engine`] for rollback and
/// replay scrubbing.
///
/// Captures authoritative world state directly from typed Rust memory without JSON
/// encoding, hashing, or schema re-validation. Restoring via [`EngineWorld::fast_restore`]
/// or [`Engine::fast_restore`] reproduces bit-identical `state_hash()` and canonical
/// JSON `checkpoint()` output.
pub struct FastSnapshot {
    registry: Arc<Registry>,
    topology_token: Arc<TopologyToken>,
    scene_id: String,
    scene_label: String,
    tick: u64,
    seed: u64,
    events: Vec<GameEvent>,
    events_emitted: u64,
    previous_actions: BTreeMap<String, f32>,
    /// Compact columnar component snapshots: `(component_index, Arc<SnapshotColumn<T>>)`.
    columns: Vec<(usize, Arc<dyn Any + Send + Sync>)>,
    /// Shared immutable resource snapshots parallel to `registry.resources`.
    resources: Vec<Arc<dyn Any + Send + Sync>>,
}

impl FastSnapshot {
    /// The simulation tick captured by this snapshot.
    #[inline]
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// The deterministic RNG seed captured by this snapshot.
    #[inline]
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Number of live entities captured by this snapshot.
    #[inline]
    pub fn entity_count(&self) -> usize {
        self.topology_token
            .entities
            .get()
            .map_or(0, |slice| slice.len())
    }
}

fn sync_previous_actions_in_place(dst: &mut BTreeMap<String, f32>, src: &BTreeMap<String, f32>) {
    if src.is_empty() {
        dst.clear();
    } else if dst.len() == src.len() && dst.keys().eq(src.keys()) {
        for (d, s) in dst.values_mut().zip(src.values()) {
            *d = *s;
        }
    } else {
        dst.clone_from(src);
    }
}

impl EngineWorld {
    /// Capture a fast typed in-memory snapshot of all authoritative world state.
    pub fn fast_snapshot(&self) -> FastSnapshot {
        let mut dst = FastSnapshot {
            registry: Arc::clone(&self.registry),
            topology_token: Arc::clone(&self.topology_token),
            scene_id: String::new(),
            scene_label: String::new(),
            tick: 0,
            seed: 0,
            events: Vec::new(),
            events_emitted: 0,
            previous_actions: BTreeMap::new(),
            columns: Vec::with_capacity(
                self.ecs
                    .components()
                    .len()
                    .min(self.registry.components.len()),
            ),
            resources: Vec::with_capacity(self.resources.len()),
        };
        self.fast_snapshot_into(&mut dst);
        dst
    }

    /// Capture authoritative world state into an existing [`FastSnapshot`], reusing its
    /// heap allocations (`Vec`, `String`, `BTreeMap`, and sole-owner column buffers)
    /// across steady-state rollback/prediction ring captures.
    pub fn fast_snapshot_into(&self, dst: &mut FastSnapshot) {
        // Ensure entity metadata is populated once per topology token (subsequent snapshots
        // on unchanged topology reuse the `Arc<[EntitySnapshotMeta]>` with zero allocations).
        let _ = self.topology_token.cached_entities(&self.entities);
        let ordered_ecs = self.entities.ordered_ecs();
        let this_run = self.ecs.read_change_tick();
        let comp_count = self.registry.components.len();
        let res_count = self.resources.len();

        if !Arc::ptr_eq(&dst.registry, &self.registry) {
            dst.registry = Arc::clone(&self.registry);
            dst.columns.clear();
            dst.resources.clear();
        }
        if !Arc::ptr_eq(&dst.topology_token, &self.topology_token) {
            dst.topology_token = Arc::clone(&self.topology_token);
        }

        if let Ok(mut cache) = self.snapshot_column_cache.try_lock() {
            // Move any recycled column Arcs out of `dst.columns` before we overwrite it.
            cache.recycled_columns.clear();
            cache.recycled_columns.resize_with(comp_count, || None);
            for (idx, col) in dst.columns.drain(..) {
                if let Some(slot) = cache.recycled_columns.get_mut(idx) {
                    *slot = Some(col);
                }
            }

            if cache.matches_world(self, this_run) {
                let no_mutations =
                    cache.last_capture_mutation_seq == self.tick_dirty.mutation_seq();
                let boundary = bevy_ecs::change_detection::Tick::new(
                    cache.last_capture_change_tick.get().wrapping_sub(1),
                );
                let use_fast_log = !no_mutations && cache.can_use_fast_log(&self.tick_dirty);
                if use_fast_log {
                    cache.collect_fast_dirty_positions(&self.tick_dirty);
                }
                let present_len = cache.present_comp_indices.len();
                let mut bindings = self.registry.components.values().enumerate();
                let mut current = bindings.next();
                for p_idx in 0..present_len {
                    let (idx, comp_id) = cache.present_comp_indices[p_idx];
                    let binding = loop {
                        let (b_idx, b) = current.expect("present component index in registry");
                        current = bindings.next();
                        if b_idx == idx {
                            break b;
                        }
                    };
                    if no_mutations {
                        if let Some(col) = cache.columns[idx].as_ref() {
                            dst.columns.push((idx, Arc::clone(col)));
                        }
                        continue;
                    }
                    if use_fast_log {
                        let FastSnapshotCache {
                            dirty_positions,
                            comp_dirty_positions,
                            ..
                        } = &mut *cache;
                        collect_changed_positions_in_subset(
                            &self.ecs,
                            ordered_ecs,
                            dirty_positions,
                            comp_id,
                            boundary,
                            this_run,
                            comp_dirty_positions,
                        );
                        if cache.comp_dirty_positions.is_empty() {
                            if let Some(col) = cache.columns[idx].as_ref() {
                                dst.columns.push((idx, Arc::clone(col)));
                            }
                        } else {
                            let recycled = cache.recycled_columns[idx].take();
                            let col = if let Some(prev_col) = cache.columns[idx].as_ref() {
                                (binding.snapshot_column_delta)(
                                    prev_col,
                                    &self.ecs,
                                    ordered_ecs,
                                    &cache.comp_dirty_positions,
                                    recycled,
                                )
                            } else {
                                (binding.snapshot_column_into)(&self.ecs, ordered_ecs, recycled)
                            };
                            if let Some(arc) = col.as_ref() {
                                dst.columns.push((idx, Arc::clone(arc)));
                            }
                            cache.columns[idx] = col;
                        }
                    } else if !column_changed_since_by_id(
                        &self.ecs,
                        ordered_ecs,
                        comp_id,
                        boundary,
                        this_run,
                    ) {
                        if let Some(col) = cache.columns[idx].as_ref() {
                            dst.columns.push((idx, Arc::clone(col)));
                        }
                    } else {
                        let recycled = cache.recycled_columns[idx].take();
                        let col = (binding.snapshot_column_into)(&self.ecs, ordered_ecs, recycled);
                        if let Some(arc) = col.as_ref() {
                            dst.columns.push((idx, Arc::clone(arc)));
                        }
                        cache.columns[idx] = col;
                    }
                }

                // Reuse cached Arc resources whenever `resource_version(slot)` is unchanged.
                dst.resources.clear();
                for (slot, (binding, value)) in self
                    .registry
                    .resources
                    .values()
                    .zip(&self.resources)
                    .enumerate()
                {
                    let ver = self.tick_dirty.resource_version(slot);
                    if cache.resources[slot].0 == ver {
                        dst.resources.push(Arc::clone(&cache.resources[slot].1));
                    } else {
                        let cloned = (binding.clone_arc)(value.as_ref());
                        cache.resources[slot] = (ver, Arc::clone(&cloned));
                        dst.resources.push(cloned);
                    }
                }

                cache.last_capture_mutation_seq = self.tick_dirty.mutation_seq();
                cache.last_capture_hash_step_seq = self.tick_dirty.hash_step_seq();
                cache.last_capture_scan_seq = self.tick_dirty.scan_mark_seq();
                cache.last_capture_change_tick = this_run;
            } else {
                cache.columns.clear();
                cache.columns.resize_with(comp_count, || None);
                cache.present_comp_indices.clear();
                for (idx, binding) in self.registry.components.values().enumerate() {
                    let recycled = cache.recycled_columns[idx].take();
                    if let Some(column) =
                        (binding.snapshot_column_into)(&self.ecs, ordered_ecs, recycled)
                    {
                        cache.columns[idx] = Some(Arc::clone(&column));
                        if let Some(comp_id) = self.ecs.components().get_id(binding.ty) {
                            cache.present_comp_indices.push((idx, comp_id));
                        }
                        dst.columns.push((idx, column));
                    }
                }
                cache.populate_handle_to_pos(&self.entities);
                cache.resources.clear();
                cache.resources.reserve(res_count);
                dst.resources.clear();
                for (slot, (binding, value)) in self
                    .registry
                    .resources
                    .values()
                    .zip(&self.resources)
                    .enumerate()
                {
                    let ver = self.tick_dirty.resource_version(slot);
                    let cloned = (binding.clone_arc)(value.as_ref());
                    cache.resources.push((ver, Arc::clone(&cloned)));
                    dst.resources.push(cloned);
                }
                cache.topology_token = Some(Arc::clone(&self.topology_token));
                cache.ecs_id = Some(self.ecs.id());
                cache.world_swap_epoch = self.tick_dirty.world_swap_epoch();
                cache.last_capture_mutation_seq = self.tick_dirty.mutation_seq();
                cache.last_capture_hash_step_seq = self.tick_dirty.hash_step_seq();
                cache.last_capture_scan_seq = self.tick_dirty.scan_mark_seq();
                cache.last_capture_change_tick = this_run;
            }
            cache.recycled_columns.clear();
        } else {
            dst.columns.clear();
            for (idx, binding) in self.registry.components.values().enumerate() {
                if let Some(column) = (binding.snapshot_column_into)(&self.ecs, ordered_ecs, None) {
                    dst.columns.push((idx, column));
                }
            }
            dst.resources.clear();
            for (binding, value) in self.registry.resources.values().zip(&self.resources) {
                dst.resources.push((binding.clone_arc)(value.as_ref()));
            }
        }

        dst.scene_id.clone_from(&self.scene_id);
        dst.scene_label.clone_from(&self.scene_label);
        dst.tick = self.tick;
        dst.seed = self.seed;
        dst.events.clone_from(&self.events);
        dst.events_emitted = self.events_emitted;
        sync_previous_actions_in_place(&mut dst.previous_actions, &self.previous_actions);
    }

    /// Restore authoritative world state from a [`FastSnapshot`] captured from a
    /// compatible world sharing the same component/resource registry.
    ///
    /// When the live entity/component topology matches the snapshot (`Arc::ptr_eq`),
    /// components are overwritten in place with zero entity spawns or archetype moves,
    /// unchanged static component columns sharing an `Arc` with the snapshot are
    /// skipped entirely, and delta columns restore only O(dirty) mutated entities.
    pub fn fast_restore(&mut self, snapshot: &FastSnapshot) -> Result<(), String> {
        let mut ignored = Vec::new();
        self.fast_restore_with_delta(snapshot, &mut ignored)
            .map(|_| ())
    }

    pub(crate) fn fast_restore_with_delta(
        &mut self,
        snapshot: &FastSnapshot,
        touched_positions: &mut Vec<u32>,
    ) -> Result<FastRestoreDelta, String> {
        if !Arc::ptr_eq(&self.registry, &snapshot.registry)
            || self.scene_id != snapshot.scene_id
            || self.scene_label != snapshot.scene_label
        {
            return Err("FastSnapshot registry or scene identity mismatch".into());
        }

        touched_positions.clear();
        let same_topology = Arc::ptr_eq(&self.topology_token, &snapshot.topology_token);
        let mut transform_only = true;
        let mut skin_changed = false;
        let mut has_exact_positions = same_topology;
        let transform_ty = TypeId::of::<Transform>();
        let skin_ty = TypeId::of::<Skin>();
        let sprite_skin_ty = TypeId::of::<SpriteSkin2d>();

        let cache_matches_before = if same_topology {
            let this_run = self.ecs.read_change_tick();
            let meta = SnapshotCacheMeta {
                topology_token: &self.topology_token,
                ecs_id: self.ecs.id(),
                world_swap_epoch: self.tick_dirty.world_swap_epoch(),
                mutation_seq: self.tick_dirty.mutation_seq(),
                hash_step_seq: self.tick_dirty.hash_step_seq(),
                scan_seq: self.tick_dirty.scan_mark_seq(),
                change_tick: this_run,
                component_count: self.registry.components.len(),
                resource_count: self.resources.len(),
            };
            if let Ok(cache) = self.snapshot_column_cache.get_mut()
                && cache.matches_meta(meta)
            {
                let no_mutations = cache.last_capture_mutation_seq == meta.mutation_seq;
                let use_fast_log = !no_mutations && cache.can_use_fast_log(&self.tick_dirty);
                if use_fast_log {
                    cache.collect_fast_dirty_positions(&self.tick_dirty);
                } else {
                    cache.dirty_positions.clear();
                }
                let boundary = bevy_ecs::change_detection::Tick::new(
                    cache.last_capture_change_tick.get().wrapping_sub(1),
                );
                Some((no_mutations, use_fast_log, boundary, this_run))
            } else {
                None
            }
        } else {
            None
        };

        if same_topology {
            let ordered_ecs = self.entities.ordered_ecs();
            let mut bindings = self.registry.components.values().enumerate();
            let mut current = bindings.next();
            for (col_idx, column) in &snapshot.columns {
                while let Some((idx, binding)) = current {
                    if idx == *col_idx {
                        let (skip_unchanged, cached_col, live_dirty_opt) =
                            if let Some((no_mutations, use_fast_log, boundary, this_run)) =
                                cache_matches_before
                                && let Ok(cache) = self.snapshot_column_cache.get_mut()
                            {
                                let cached_col = cache.columns[*col_idx].clone();
                                let ptr_same = cached_col
                                    .as_ref()
                                    .is_some_and(|cached| Arc::ptr_eq(cached, column));
                                let (unchanged, live_dirty_slice): (bool, Option<&[u32]>) =
                                    if no_mutations {
                                        (ptr_same, Some(&[]))
                                    } else if let Some(comp_id) =
                                        self.ecs.components().get_id(binding.ty)
                                    {
                                        if use_fast_log {
                                            let FastSnapshotCache {
                                                dirty_positions,
                                                comp_dirty_positions,
                                                ..
                                            } = &mut *cache;
                                            collect_changed_positions_in_subset(
                                                &self.ecs,
                                                ordered_ecs,
                                                dirty_positions,
                                                comp_id,
                                                boundary,
                                                this_run,
                                                comp_dirty_positions,
                                            );
                                            let empty = cache.comp_dirty_positions.is_empty();
                                            (
                                                ptr_same && empty,
                                                Some(cache.comp_dirty_positions.as_slice()),
                                            )
                                        } else {
                                            collect_changed_positions_full(
                                                &self.ecs,
                                                ordered_ecs,
                                                comp_id,
                                                boundary,
                                                this_run,
                                                &mut cache.comp_dirty_positions,
                                            );
                                            let empty = cache.comp_dirty_positions.is_empty();
                                            (
                                                ptr_same && empty,
                                                Some(cache.comp_dirty_positions.as_slice()),
                                            )
                                        }
                                    } else {
                                        (ptr_same, Some(&[]))
                                    };
                                (unchanged, cached_col, live_dirty_slice)
                            } else {
                                (false, None, None)
                            };

                        if !skip_unchanged {
                            if binding.ty != transform_ty {
                                transform_only = false;
                            }
                            if binding.ty == skin_ty || binding.ty == sprite_skin_ty {
                                skin_changed = true;
                            }
                            let delta_ok = (binding.restore_column_in_place_delta)(
                                column,
                                cached_col.as_ref(),
                                live_dirty_opt,
                                &mut self.ecs,
                                ordered_ecs,
                                touched_positions,
                            );
                            if !delta_ok {
                                has_exact_positions = false;
                            }
                        }
                        current = bindings.next();
                        break;
                    }
                    current = bindings.next();
                }
            }
            self.clear_hierarchy_value_caches();
        } else {
            transform_only = false;
            skin_changed = true;
            has_exact_positions = false;
            let metas = snapshot
                .topology_token
                .entities
                .get()
                .expect("FastSnapshot populated entity metadata");
            let mut ecs = EcsWorld::new();
            let mut entities = EntityTable::with_capacity(metas.len());
            for meta in metas.iter() {
                let entity = ecs
                    .spawn(typed_queries::RuntimeEntityId {
                        id: Arc::clone(&meta.id),
                        uuid: meta.uuid,
                        handle: crate::EntityHandle(u32::MAX),
                    })
                    .id();
                let handle = entities.insert(
                    Arc::clone(&meta.id),
                    EntityMeta {
                        label: meta.label.clone(),
                        parent: meta.parent.clone(),
                        entity,
                        canonical_uuid: meta.canonical_uuid,
                        label_valid: meta.label_valid,
                    },
                );
                ecs.get_mut::<typed_queries::RuntimeEntityId>(entity)
                    .expect("restored entity has RuntimeEntityId")
                    .handle = handle;
            }
            let ordered_ecs = entities.ordered_ecs();
            let mut bindings = self.registry.components.values().enumerate();
            let mut current = bindings.next();
            for (col_idx, column) in &snapshot.columns {
                while let Some((idx, binding)) = current {
                    if idx == *col_idx {
                        (binding.restore_column_insert)(column.as_ref(), &mut ecs, ordered_ecs);
                        current = bindings.next();
                        break;
                    }
                    current = bindings.next();
                }
            }
            let tick_dirty = tick_dirty::TickDirty::new(&mut ecs);
            self.derived_identity = Arc::new(());
            self.ecs = ecs;
            self.entities = entities;
            self.tick_dirty = tick_dirty;
            self.hierarchy = hierarchy::new_hierarchy();
            self.rebuild_hierarchy();
            self.topology_token = Arc::clone(&snapshot.topology_token);
        }

        // Restore registered resources in canonical registry order, skipping unchanged
        // Arc-identical resources and reusing existing Box allocations via `clone_into`.
        let cache_valid_for_resources = cache_matches_before.is_some();
        for (slot, ((binding, dst), src)) in self
            .registry
            .resources
            .values()
            .zip(&mut self.resources)
            .zip(&snapshot.resources)
            .enumerate()
        {
            let skip_res = cache_valid_for_resources
                && self.snapshot_column_cache.get_mut().is_ok_and(|cache| {
                    cache.resources.get(slot).is_some_and(|(ver, cached_arc)| {
                        *ver == self.tick_dirty.resource_version(slot)
                            && Arc::ptr_eq(cached_arc, src)
                    })
                });
            if !skip_res {
                (binding.clone_into)(src.as_ref(), dst.as_mut());
            }
        }

        self.tick = snapshot.tick;
        self.seed = snapshot.seed;
        self.events.clone_from(&snapshot.events);
        self.events_emitted = snapshot.events_emitted;
        sync_previous_actions_in_place(&mut self.previous_actions, &snapshot.previous_actions);
        self.trace_events = None;
        self.trace_events_dropped = 0;
        self.causal_recorder = None;
        self.presentation_epoch = self.presentation_epoch.wrapping_add(1);
        self.presentation_reset_epoch = self.presentation_reset_epoch.wrapping_add(1);
        self.presentation_entity_versions.clear();
        self.tick_dirty.mark_world_swapped();
        self.bump_world_swap_epochs();
        let meta = SnapshotCacheMeta {
            topology_token: &self.topology_token,
            ecs_id: self.ecs.id(),
            world_swap_epoch: self.tick_dirty.world_swap_epoch(),
            mutation_seq: self.tick_dirty.mutation_seq(),
            hash_step_seq: self.tick_dirty.hash_step_seq(),
            scan_seq: self.tick_dirty.scan_mark_seq(),
            change_tick: self.ecs.read_change_tick(),
            component_count: self.registry.components.len(),
            resource_count: self.resources.len(),
        };
        if let Ok(cache) = self.snapshot_column_cache.get_mut() {
            cache.seed_from_restore(
                &self.registry,
                &self.ecs,
                &self.entities,
                &self.tick_dirty,
                meta,
                snapshot,
            );
        }
        if let Ok(cache) = self.state_hash_cache.get_mut() {
            cache.invalidate();
        }
        if let Ok(cache) = self.validation_cache.get_mut() {
            cache.invalidate();
        }
        Ok(FastRestoreDelta {
            same_topology,
            transform_only,
            skin_changed,
            has_exact_positions,
        })
    }
}

/// Bounded in-memory timeline ring buffer of [`FastSnapshot`]s keyed by strictly
/// ascending simulation tick for sub-millisecond rollback, co-op reconciliation,
/// and replay scrubbing.
pub struct FastSnapshotRing {
    capacity: usize,
    entries: VecDeque<FastSnapshot>,
}

impl FastSnapshotRing {
    /// Create a new bounded ring retaining at most `capacity` snapshots.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: VecDeque::with_capacity(capacity.min(64)),
        }
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Push a snapshot in tick order. Any existing snapshots at `>= snapshot.tick()`
    /// (e.g., invalidated future timeline after a rollback) are truncated first, and
    /// oldest entries are evicted once `capacity` is exceeded.
    pub fn push(&mut self, snapshot: FastSnapshot) {
        if self.capacity == 0 {
            return;
        }
        let tick = snapshot.tick();
        while self.entries.back().is_some_and(|back| back.tick() >= tick) {
            self.entries.pop_back();
        }
        while self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(snapshot);
    }

    /// Capture a [`FastSnapshot`] from `engine`, push it into this ring, and return its tick.
    ///
    /// Reuses an evicted or truncated ring slot's heap allocations in place once the ring
    /// reaches steady-state capacity, eliminating per-tick snapshot container reallocations.
    pub fn capture(&mut self, engine: &Engine) -> Result<u64, String> {
        if engine.fault.is_some() {
            return Err("Cannot snapshot a faulted world".into());
        }
        let tick = engine.tick();
        if self.capacity == 0 {
            return Ok(tick);
        }
        let mut recycled: Option<FastSnapshot> = None;
        while self.entries.back().is_some_and(|back| back.tick() >= tick) {
            recycled = self.entries.pop_back();
        }
        while self.entries.len() >= self.capacity {
            let evicted = self.entries.pop_front();
            if recycled.is_none() {
                recycled = evicted;
            }
        }
        if let Some(mut slot) = recycled {
            engine.world.fast_snapshot_into(&mut slot);
            self.entries.push_back(slot);
        } else {
            let snapshot = engine.world.fast_snapshot();
            self.entries.push_back(snapshot);
        }
        Ok(tick)
    }

    /// Look up the snapshot recorded at exact `tick` in O(log N).
    pub fn get(&self, tick: u64) -> Option<&FastSnapshot> {
        self.entries
            .binary_search_by_key(&tick, FastSnapshot::tick)
            .ok()
            .and_then(|idx| self.entries.get(idx))
    }

    /// Return the newest snapshot at or before `tick` in O(log N).
    pub fn latest_at_or_before(&self, tick: u64) -> Option<&FastSnapshot> {
        match self.entries.binary_search_by_key(&tick, FastSnapshot::tick) {
            Ok(idx) => self.entries.get(idx),
            Err(0) => None,
            Err(idx) => self.entries.get(idx - 1),
        }
    }

    #[inline]
    pub fn oldest(&self) -> Option<&FastSnapshot> {
        self.entries.front()
    }

    #[inline]
    pub fn latest(&self) -> Option<&FastSnapshot> {
        self.entries.back()
    }

    /// Evict all snapshots older than `min_tick`.
    pub fn retain_since(&mut self, min_tick: u64) {
        while self
            .entries
            .front()
            .is_some_and(|front| front.tick() < min_tick)
        {
            self.entries.pop_front();
        }
    }

    /// Truncate all snapshots strictly newer than `max_tick`.
    pub fn truncate_after(&mut self, max_tick: u64) {
        while self
            .entries
            .back()
            .is_some_and(|back| back.tick() > max_tick)
        {
            self.entries.pop_back();
        }
    }

    /// Restore `engine` from the snapshot at exact `tick` without modifying this ring.
    pub fn restore_tick(&self, engine: &mut Engine, tick: u64) -> Result<(), String> {
        let snapshot = self
            .get(tick)
            .ok_or_else(|| format!("Missing FastSnapshot for tick {tick}"))?;
        engine.fast_restore(snapshot)
    }

    /// Restore `engine` to exact `tick` and discard any snapshots recorded after `tick`.
    pub fn rewind_to(&mut self, engine: &mut Engine, tick: u64) -> Result<(), String> {
        self.restore_tick(engine, tick)?;
        self.truncate_after(tick);
        Ok(())
    }
}

impl Engine {
    /// Capture a fast typed in-memory snapshot of this engine's authoritative state for
    /// rollback and replay scrubbing. Rejects faulted engines identically to [`Self::checkpoint`].
    pub fn fast_snapshot(&self) -> Result<FastSnapshot, String> {
        if self.fault.is_some() {
            return Err("Cannot snapshot a faulted world".into());
        }
        Ok(self.world.fast_snapshot())
    }

    /// Capture authoritative state into an existing [`FastSnapshot`], reusing its heap
    /// allocations in place. Rejects faulted engines identically to [`Self::checkpoint`].
    pub fn fast_snapshot_into(&self, dst: &mut FastSnapshot) -> Result<(), String> {
        if self.fault.is_some() {
            return Err("Cannot snapshot a faulted world".into());
        }
        self.world.fast_snapshot_into(dst);
        Ok(())
    }

    /// Restore this engine's authoritative state from a [`FastSnapshot`], producing
    /// bit-identical `state_hash()` and canonical JSON `checkpoint()` output.
    pub fn fast_restore(&mut self, snapshot: &FastSnapshot) -> Result<(), String> {
        let mut restore_positions = self.presentation.take_restore_positions_scratch();
        let restore_res = self
            .world
            .fast_restore_with_delta(snapshot, &mut restore_positions);
        let delta = match restore_res {
            Ok(delta) => delta,
            Err(err) => {
                self.presentation
                    .return_restore_positions_scratch(restore_positions);
                return Err(err);
            }
        };
        self.fault = None;
        self.restore_validator_stamps.fill(None);
        self.last_change_tick_check = self.world.ecs.read_change_tick().get();
        self.last_step = crate::LastStepRecord::default();
        self.component_check = crate::ComponentCheck::default();
        self.validation.reset(
            &self.world,
            crate::validation_policy::ForcedValidation::Restore,
        );
        let pres_res = self.presentation.restore_from_fast_snapshot(
            &self.world,
            delta,
            &mut restore_positions,
        );
        self.presentation
            .return_restore_positions_scratch(restore_positions);
        pres_res
    }
}
