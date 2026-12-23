//! Fast in-memory typed snapshot/restore (`FastSnapshot`) for sub-50µs rollback and
//! replay scrubbing without JSON encoding or model re-validation.
//!
//! Canonical JSON `Engine::checkpoint()` / `Engine::restore()` remain the portable
//! wire/save contract and are 100% bit-identical before and after a `fast_restore()`.

use crate::{
    Component, EcsWorld, Engine, EngineWorld, Entity, EntityMeta, GameEvent, Mutable, Registry,
    entity_table::EntityTable, hierarchy, on_demand_presentation::FullPresentationReason,
    tick_dirty, typed_queries,
};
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
}

pub(crate) fn snapshot_column_typed<T: Component<Mutability = Mutable> + Clone>(
    ecs: &EcsWorld,
    ordered_ecs: &[Entity],
) -> Option<Arc<dyn Any + Send + Sync>> {
    ecs.components().get_id(TypeId::of::<T>())?;
    if ordered_ecs.is_empty() {
        return None;
    }
    let n = ordered_ecs.len();
    // Optimistically capture as Dense when entity 0 has T; switch to Sparse on first gap.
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
                return Some(Arc::new(SnapshotColumn::Sparse(sparse)));
            }
        }
        return Some(Arc::new(SnapshotColumn::Dense(dense)));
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
        Some(Arc::new(SnapshotColumn::Sparse(sparse)))
    }
}

pub(crate) fn restore_column_in_place_typed<T: Component<Mutability = Mutable> + Clone>(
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
                if let Some(mut dst) = ecs.get_mut::<T>(entity) {
                    dst.as_mut().clone_from(val);
                } else {
                    ecs.entity_mut(entity).insert(val.clone());
                }
            }
        }
        SnapshotColumn::Sparse(entries) => {
            for &(pos, ref val) in entries {
                let entity = ordered_ecs[pos as usize];
                if let Some(mut dst) = ecs.get_mut::<T>(entity) {
                    dst.as_mut().clone_from(val);
                } else {
                    ecs.entity_mut(entity).insert(val.clone());
                }
            }
        }
    }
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

/// Per-world immutable column cache for [`EngineWorld::fast_snapshot`] and
/// [`EngineWorld::fast_restore`]. Unchanged component columns (e.g. static `Rig`, `Mesh`,
/// `Material`, `Collider`, `NavigationMesh`) are shared via `Arc::clone` in O(1) across
/// consecutive snapshots and skipped during same-topology restores.
#[derive(Default)]
pub(crate) struct FastSnapshotCache {
    topology_token: Option<Arc<TopologyToken>>,
    ecs_id: Option<bevy_ecs::world::WorldId>,
    world_swap_epoch: u64,
    last_capture_mutation_seq: u64,
    last_capture_change_tick: bevy_ecs::change_detection::Tick,
    columns: Vec<Option<Arc<dyn Any + Send + Sync>>>,
}

#[derive(Clone, Copy)]
struct SnapshotCacheMeta<'a> {
    topology_token: &'a Arc<TopologyToken>,
    ecs_id: bevy_ecs::world::WorldId,
    world_swap_epoch: u64,
    mutation_seq: u64,
    change_tick: bevy_ecs::change_detection::Tick,
    component_count: usize,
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
            change_tick: this_run,
            component_count: world.registry.components.len(),
        })
    }

    fn seed_from_meta(
        &mut self,
        meta: SnapshotCacheMeta<'_>,
        snapshot_columns: &[(usize, Arc<dyn Any + Send + Sync>)],
    ) {
        self.columns.clear();
        self.columns.resize_with(meta.component_count, || None);
        for (idx, col) in snapshot_columns {
            if let Some(slot) = self.columns.get_mut(*idx) {
                *slot = Some(Arc::clone(col));
            }
        }
        self.topology_token = Some(Arc::clone(meta.topology_token));
        self.ecs_id = Some(meta.ecs_id);
        self.world_swap_epoch = meta.world_swap_epoch;
        self.last_capture_mutation_seq = meta.mutation_seq;
        self.last_capture_change_tick = meta.change_tick;
    }
}

fn column_changed_since(
    ecs: &EcsWorld,
    ordered_ecs: &[Entity],
    ty: TypeId,
    boundary: bevy_ecs::change_detection::Tick,
    this_run: bevy_ecs::change_detection::Tick,
) -> bool {
    let Some(comp_id) = ecs.components().get_id(ty) else {
        return false;
    };
    ordered_ecs.iter().any(|&ent| {
        let entity_ref = ecs.entity(ent);
        entity_ref.archetype().contains(comp_id)
            && entity_ref
                .get_change_ticks_by_id(comp_id)
                .is_some_and(|ticks| ticks.is_changed(boundary, this_run))
    })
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
    /// Cloned registered resources parallel to `registry.resources`.
    resources: Vec<Box<dyn Any + Send + Sync>>,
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

impl EngineWorld {
    /// Capture a fast typed in-memory snapshot of all authoritative world state.
    pub fn fast_snapshot(&self) -> FastSnapshot {
        // Ensure entity metadata is populated once per topology token (subsequent snapshots
        // on unchanged topology reuse the `Arc<[EntitySnapshotMeta]>` with zero allocations).
        let _ = self.topology_token.cached_entities(&self.entities);
        let ordered_ecs = self.entities.ordered_ecs();
        let this_run = self.ecs.read_change_tick();
        let mut columns = Vec::with_capacity(
            self.ecs
                .components()
                .len()
                .min(self.registry.components.len()),
        );
        if let Ok(mut cache) = self.snapshot_column_cache.try_lock() {
            if cache.matches_world(self, this_run) {
                let no_mutations =
                    cache.last_capture_mutation_seq == self.tick_dirty.mutation_seq();
                let boundary = bevy_ecs::change_detection::Tick::new(
                    cache.last_capture_change_tick.get().wrapping_sub(1),
                );
                for (idx, binding) in self.registry.components.values().enumerate() {
                    if no_mutations
                        || !column_changed_since(
                            &self.ecs,
                            ordered_ecs,
                            binding.ty,
                            boundary,
                            this_run,
                        )
                    {
                        if let Some(col) = cache.columns[idx].as_ref() {
                            columns.push((idx, Arc::clone(col)));
                        }
                    } else {
                        let col = (binding.snapshot_column)(&self.ecs, ordered_ecs);
                        if let Some(arc) = col.as_ref() {
                            columns.push((idx, Arc::clone(arc)));
                        }
                        cache.columns[idx] = col;
                    }
                }
                cache.last_capture_mutation_seq = self.tick_dirty.mutation_seq();
                cache.last_capture_change_tick = this_run;
            } else {
                let comp_count = self.registry.components.len();
                cache.columns.clear();
                cache.columns.resize_with(comp_count, || None);
                for (idx, binding) in self.registry.components.values().enumerate() {
                    if let Some(column) = (binding.snapshot_column)(&self.ecs, ordered_ecs) {
                        cache.columns[idx] = Some(Arc::clone(&column));
                        columns.push((idx, column));
                    }
                }
                cache.topology_token = Some(Arc::clone(&self.topology_token));
                cache.ecs_id = Some(self.ecs.id());
                cache.world_swap_epoch = self.tick_dirty.world_swap_epoch();
                cache.last_capture_mutation_seq = self.tick_dirty.mutation_seq();
                cache.last_capture_change_tick = this_run;
            }
        } else {
            for (idx, binding) in self.registry.components.values().enumerate() {
                if let Some(column) = (binding.snapshot_column)(&self.ecs, ordered_ecs) {
                    columns.push((idx, column));
                }
            }
        }
        let resources = self
            .registry
            .resources
            .values()
            .zip(&self.resources)
            .map(|(binding, value)| (binding.clone)(value.as_ref()))
            .collect();
        FastSnapshot {
            registry: Arc::clone(&self.registry),
            topology_token: Arc::clone(&self.topology_token),
            scene_id: self.scene_id.clone(),
            scene_label: self.scene_label.clone(),
            tick: self.tick,
            seed: self.seed,
            events: self.events.clone(),
            events_emitted: self.events_emitted,
            previous_actions: self.previous_actions.clone(),
            columns,
            resources,
        }
    }

    /// Restore authoritative world state from a [`FastSnapshot`] captured from a
    /// compatible world sharing the same component/resource registry.
    ///
    /// When the live entity/component topology matches the snapshot (`Arc::ptr_eq`),
    /// components are overwritten in place with zero entity spawns or archetype moves,
    /// and unchanged static component columns sharing an `Arc` with the snapshot are
    /// skipped entirely.
    pub fn fast_restore(&mut self, snapshot: &FastSnapshot) -> Result<(), String> {
        if !Arc::ptr_eq(&self.registry, &snapshot.registry)
            || self.scene_id != snapshot.scene_id
            || self.scene_label != snapshot.scene_label
        {
            return Err("FastSnapshot registry or scene identity mismatch".into());
        }

        let same_topology = Arc::ptr_eq(&self.topology_token, &snapshot.topology_token);
        if same_topology {
            let this_run = self.ecs.read_change_tick();
            let meta = SnapshotCacheMeta {
                topology_token: &self.topology_token,
                ecs_id: self.ecs.id(),
                world_swap_epoch: self.tick_dirty.world_swap_epoch(),
                mutation_seq: self.tick_dirty.mutation_seq(),
                change_tick: this_run,
                component_count: self.registry.components.len(),
            };
            let cache_info = self
                .snapshot_column_cache
                .get_mut()
                .ok()
                .filter(|cache| cache.matches_meta(meta))
                .map(|cache| {
                    (
                        cache.last_capture_mutation_seq == meta.mutation_seq,
                        bevy_ecs::change_detection::Tick::new(
                            cache.last_capture_change_tick.get().wrapping_sub(1),
                        ),
                    )
                });
            let ordered_ecs = self.entities.ordered_ecs();
            let mut bindings = self.registry.components.values().enumerate();
            let mut current = bindings.next();
            for (col_idx, column) in &snapshot.columns {
                while let Some((idx, binding)) = current {
                    if idx == *col_idx {
                        let skip_unchanged = if let Some((no_mutations, boundary)) = cache_info
                            && let Ok(cache) = self.snapshot_column_cache.get_mut()
                            && cache.columns[*col_idx]
                                .as_ref()
                                .is_some_and(|cached| Arc::ptr_eq(cached, column))
                        {
                            no_mutations
                                || !column_changed_since(
                                    &self.ecs,
                                    ordered_ecs,
                                    binding.ty,
                                    boundary,
                                    this_run,
                                )
                        } else {
                            false
                        };
                        if !skip_unchanged {
                            (binding.restore_column_in_place)(
                                column.as_ref(),
                                &mut self.ecs,
                                ordered_ecs,
                            );
                        }
                        current = bindings.next();
                        break;
                    }
                    current = bindings.next();
                }
            }
            self.clear_hierarchy_value_caches();
        } else {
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
                    })
                    .id();
                entities.insert(
                    Arc::clone(&meta.id),
                    EntityMeta {
                        label: meta.label.clone(),
                        parent: meta.parent.clone(),
                        entity,
                        canonical_uuid: meta.canonical_uuid,
                        label_valid: meta.label_valid,
                    },
                );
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

        // Restore registered resources in canonical registry order.
        for ((binding, dst), src) in self
            .registry
            .resources
            .values()
            .zip(&mut self.resources)
            .zip(&snapshot.resources)
        {
            *dst = (binding.clone)(src.as_ref());
        }

        self.tick = snapshot.tick;
        self.seed = snapshot.seed;
        self.events.clone_from(&snapshot.events);
        self.events_emitted = snapshot.events_emitted;
        self.previous_actions.clone_from(&snapshot.previous_actions);
        self.trace_events = None;
        self.trace_events_dropped = 0;
        self.causal_recorder = None;
        self.presentation_epoch = self.presentation_epoch.wrapping_add(1);
        self.presentation_reset_epoch = self.presentation_reset_epoch.wrapping_add(1);
        self.presentation_entity_versions.clear();
        self.tick_dirty.mark_world_swapped();
        let meta = SnapshotCacheMeta {
            topology_token: &self.topology_token,
            ecs_id: self.ecs.id(),
            world_swap_epoch: self.tick_dirty.world_swap_epoch(),
            mutation_seq: self.tick_dirty.mutation_seq(),
            change_tick: self.ecs.read_change_tick(),
            component_count: self.registry.components.len(),
        };
        if let Ok(cache) = self.snapshot_column_cache.get_mut() {
            cache.seed_from_meta(meta, &snapshot.columns);
        }
        if let Ok(cache) = self.state_hash_cache.get_mut() {
            cache.invalidate();
        }
        if let Ok(cache) = self.validation_cache.get_mut() {
            cache.invalidate();
        }
        Ok(())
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
    pub fn capture(&mut self, engine: &Engine) -> Result<u64, String> {
        let snapshot = engine.fast_snapshot()?;
        let tick = snapshot.tick();
        self.push(snapshot);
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

    /// Restore this engine's authoritative state from a [`FastSnapshot`], producing
    /// bit-identical `state_hash()` and canonical JSON `checkpoint()` output.
    pub fn fast_restore(&mut self, snapshot: &FastSnapshot) -> Result<(), String> {
        self.world.fast_restore(snapshot)?;
        self.fault = None;
        self.last_step = crate::LastStepRecord::default();
        self.component_check = crate::ComponentCheck::default();
        self.validation.reset(
            &self.world,
            crate::validation_policy::ForcedValidation::Restore,
        );
        self.presentation = self
            .presentation
            .rebuilt(&self.world, FullPresentationReason::Restore)?;
        Ok(())
    }
}
