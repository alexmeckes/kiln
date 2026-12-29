use crate::{
    CausalScriptExecution, Component, ComponentBinding, EntityHandle, EntityMeta, FastMap,
    GameEvent, InputState, PreviousActions, Registry, ResourceBinding, ResourceScope,
    SpriteBatches2d, activation, archetype_index, canonical_hash, causal_trace, change_tracking,
    entity_lifecycle,
    entity_table::{EntityTable, parse_canonical_uuid},
    fast_snapshot, hierarchy, is_valid_label, scene_projection, tick_dirty, typed_queries,
    world_validation,
};
use bevy_ecs::{
    component::Mutable,
    prelude::{Entity, World as EcsWorld},
};
use engine_model::{ComponentRegistry, EntityDef, Scene};
use serde::Serialize;
use serde_json::Value;
use std::{
    any::{Any, TypeId},
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

static NEXT_WORLD_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

#[inline]
fn next_world_instance_id() -> u64 {
    NEXT_WORLD_INSTANCE_ID.fetch_add(1, Ordering::Relaxed)
}

/// Host-only monotonic fine-grained invalidation epochs (never serialized, hashed,
/// or included in checkpoints).
#[derive(Clone, Copy, Debug)]
pub(crate) struct WorldEpochs {
    pub(crate) world_swap: u64,
    pub(crate) topology: u64,
    pub(crate) asset_ref: u64,
    pub(crate) ui_component: u64,
    pub(crate) ui_mutation: u64,
    pub(crate) audio_mutation: u64,
    pub(crate) input_map: u64,
    pub(crate) persistent: u64,
    pub(crate) particle_trail: u64,
    pub(crate) physics3d_mutation: u64,
    pub(crate) physics2d_mutation: u64,
}

impl WorldEpochs {
    fn initial() -> Self {
        Self {
            world_swap: 1,
            topology: 1,
            asset_ref: 1,
            ui_component: 1,
            ui_mutation: 1,
            audio_mutation: 1,
            input_map: 1,
            persistent: 1,
            particle_trail: 1,
            physics3d_mutation: 1,
            physics2d_mutation: 1,
        }
    }

    #[inline]
    pub(crate) fn bump_topology(&mut self) {
        self.topology = self.topology.wrapping_add(1);
        self.asset_ref = self.asset_ref.wrapping_add(1);
        self.ui_component = self.ui_component.wrapping_add(1);
        self.ui_mutation = self.ui_mutation.wrapping_add(1);
        self.audio_mutation = self.audio_mutation.wrapping_add(1);
        self.input_map = self.input_map.wrapping_add(1);
        self.persistent = self.persistent.wrapping_add(1);
        self.particle_trail = self.particle_trail.wrapping_add(1);
        self.physics3d_mutation = self.physics3d_mutation.wrapping_add(1);
        self.physics2d_mutation = self.physics2d_mutation.wrapping_add(1);
    }

    #[inline]
    pub(crate) fn bump_world_swap(&mut self) {
        self.world_swap = self.world_swap.wrapping_add(1);
        self.bump_topology();
    }

    #[inline]
    pub(crate) fn bump_component_flags(&mut self, flags: u8) {
        if flags == 0 {
            return;
        }
        use crate::registry::epoch_flags;
        if (flags & epoch_flags::ASSET_REF) != 0 {
            self.asset_ref = self.asset_ref.wrapping_add(1);
        }
        if (flags & epoch_flags::UI) != 0 {
            self.ui_component = self.ui_component.wrapping_add(1);
            self.ui_mutation = self.ui_mutation.wrapping_add(1);
        }
        if (flags & epoch_flags::AUDIO) != 0 {
            self.audio_mutation = self.audio_mutation.wrapping_add(1);
        }
        if (flags & epoch_flags::INPUT_MAP) != 0 {
            self.input_map = self.input_map.wrapping_add(1);
        }
        if (flags & epoch_flags::PERSISTENT) != 0 {
            self.persistent = self.persistent.wrapping_add(1);
        }
        if (flags & epoch_flags::PARTICLE_TRAIL) != 0 {
            self.particle_trail = self.particle_trail.wrapping_add(1);
        }
        if (flags & epoch_flags::PHYSICS3D) != 0 {
            self.physics3d_mutation = self.physics3d_mutation.wrapping_add(1);
        }
        if (flags & epoch_flags::PHYSICS2D) != 0 {
            self.physics2d_mutation = self.physics2d_mutation.wrapping_add(1);
        }
    }

    #[inline]
    pub(crate) fn bump_resource_flags(&mut self, flags: u8) {
        if flags == 0 {
            return;
        }
        use crate::registry::epoch_flags;
        if (flags & epoch_flags::ASSET_REF) != 0 {
            self.asset_ref = self.asset_ref.wrapping_add(1);
        }
        if (flags & epoch_flags::UI) != 0 {
            self.ui_mutation = self.ui_mutation.wrapping_add(1);
        }
        if (flags & epoch_flags::AUDIO) != 0 {
            self.audio_mutation = self.audio_mutation.wrapping_add(1);
        }
        if (flags & epoch_flags::PERSISTENT) != 0 {
            self.persistent = self.persistent.wrapping_add(1);
        }
        if (flags & epoch_flags::PHYSICS3D) != 0 {
            self.physics3d_mutation = self.physics3d_mutation.wrapping_add(1);
        }
        if (flags & epoch_flags::PHYSICS2D) != 0 {
            self.physics2d_mutation = self.physics2d_mutation.wrapping_add(1);
        }
    }
}

const MAX_BOUNDED_DIRTY_HANDLES: usize = 512;

/// Host-only bounded per-epoch dirty-handle log (never serialized or hashed).
/// Retains `(epoch, EntityHandle)` mutations across the previous and current step
/// up to 512 entries so subsystem reconcilers can process O(k) dirty handles since
/// their last reconciled epoch and fall back cleanly on overflow or topology changes.
pub(crate) struct BoundedDirtyHandleLog {
    entries: Vec<(u64, EntityHandle)>,
    overflow_epoch: u64,
    prev_step_start_epoch: u64,
    curr_step_start_epoch: u64,
}

impl BoundedDirtyHandleLog {
    fn initial(epoch: u64) -> Self {
        Self {
            entries: Vec::new(),
            overflow_epoch: epoch,
            prev_step_start_epoch: epoch,
            curr_step_start_epoch: epoch,
        }
    }

    #[inline]
    pub(crate) fn record(&mut self, epoch: u64, handle: EntityHandle) {
        if let Some(last) = self.entries.last_mut()
            && last.1 == handle
        {
            last.0 = epoch;
            return;
        }
        if self.entries.len() < MAX_BOUNDED_DIRTY_HANDLES {
            self.entries.push((epoch, handle));
        } else {
            self.entries.clear();
            self.overflow_epoch = epoch;
        }
    }

    #[inline]
    fn mark_overflow(&mut self, epoch: u64) {
        self.entries.clear();
        self.overflow_epoch = epoch;
        self.prev_step_start_epoch = epoch;
        self.curr_step_start_epoch = epoch;
    }

    #[inline]
    fn finish_step(&mut self, current_epoch: u64) {
        let cutoff = self.prev_step_start_epoch;
        if cutoff > self.overflow_epoch {
            let drop_n = self.entries.partition_point(|&(e, _)| e <= cutoff);
            if drop_n > 0 {
                self.entries.drain(..drop_n);
            }
            self.overflow_epoch = cutoff;
        }
        self.prev_step_start_epoch = self.curr_step_start_epoch;
        self.curr_step_start_epoch = current_epoch;
    }

    #[inline]
    fn handles_since(
        &self,
        since_epoch: u64,
        current_epoch: u64,
    ) -> Option<&[(u64, EntityHandle)]> {
        if since_epoch >= current_epoch {
            return Some(&[]);
        }
        if since_epoch < self.overflow_epoch {
            return None;
        }
        let start = self.entries.partition_point(|&(e, _)| e <= since_epoch);
        Some(&self.entries[start..])
    }
}

/// Borrowed single-lookup view of a live entity for zero-lookup multi-component reads.
#[derive(Clone, Copy)]
pub struct EntityView<'a> {
    world: &'a EngineWorld,
    handle: EntityHandle,
    id: &'a str,
    meta: &'a EntityMeta,
    entity_ref: bevy_ecs::world::EntityRef<'a>,
}

impl<'a> EntityView<'a> {
    #[inline]
    pub(crate) fn new_unchecked(
        world: &'a EngineWorld,
        handle: EntityHandle,
        id: &'a str,
        meta: &'a EntityMeta,
        entity_ref: bevy_ecs::world::EntityRef<'a>,
    ) -> Self {
        Self {
            world,
            handle,
            id,
            meta,
            entity_ref,
        }
    }
    #[inline]
    pub fn handle(&self) -> EntityHandle {
        self.handle
    }
    #[inline]
    pub fn id(&self) -> &'a str {
        self.id
    }
    #[inline]
    pub fn label(&self) -> &'a str {
        self.meta.label.as_str()
    }
    #[inline]
    pub fn parent(&self) -> Option<&'a str> {
        self.meta.parent.as_deref()
    }
    #[inline]
    pub fn get<T: Component>(&self) -> Option<&'a T> {
        self.entity_ref.get::<T>()
    }
    #[inline]
    pub fn is_active(&self) -> bool {
        if !self.world.has_activation_overrides() {
            return true;
        }
        self.world.cached_entity_active(self.id)
    }
    /// Incarnation generation of this live entity without re-looking up the entity map.
    #[inline]
    pub fn generation(&self) -> u64 {
        self.world.entity_generation_live(self.id)
    }
}

/// Transient per-world cache of compiled `bevy_ecs::query::QueryState<&'static mut T>`
/// handles used by [`ComponentWriteAccessor`] and [`EngineWorld::commit_handle_component_slab`]
/// so handle-indexed component write loops perform zero per-entity `TypeId` HashMap lookups
/// and zero steady-state heap allocations.
#[derive(Default)]
pub(crate) struct WriteQueryCache {
    ecs_id: Option<bevy_ecs::world::WorldId>,
    entries: FastMap<TypeId, Option<Box<dyn Any + Send + Sync>>>,
}

impl WriteQueryCache {
    fn take<T: Component<Mutability = Mutable>>(
        &mut self,
        ecs: &mut EcsWorld,
    ) -> Box<bevy_ecs::query::QueryState<&'static mut T>> {
        let current_id = ecs.id();
        if self.ecs_id != Some(current_id) {
            self.entries.clear();
            self.ecs_id = Some(current_id);
        }
        let ty = TypeId::of::<T>();
        if let Some(slot) = self.entries.get_mut(&ty)
            && let Some(boxed) = slot.take()
            && let Ok(mut state) = boxed.downcast::<bevy_ecs::query::QueryState<&'static mut T>>()
        {
            state.update_archetypes(ecs);
            return state;
        }
        Box::new(bevy_ecs::query::QueryState::<&'static mut T>::new(ecs))
    }

    fn put<T: Component<Mutability = Mutable>>(
        &mut self,
        ecs_id: bevy_ecs::world::WorldId,
        state: Box<bevy_ecs::query::QueryState<&'static mut T>>,
    ) {
        if self.ecs_id == Some(ecs_id) {
            self.entries.insert(TypeId::of::<T>(), Some(state));
        }
    }
}

/// Pre-resolved mutable handle-indexed accessor for a single component type `T`.
///
/// Resolves `ComponentId`, epoch flags, hierarchy/change-tracking metadata, and the
/// underlying `bevy_ecs` query state once before a loop, then provides O(1) direct
/// handle-indexed mutable access ([`Self::get_mut`], [`Self::set`]) with zero per-entity
/// `TypeId` HashMap lookups while preserving all mutation epochs (`PHYSICS3D`/`PHYSICS2D`,
/// `ASSET_REF`, `UI`, `AUDIO`, etc.), `BoundedDirtyHandleLog`, `bevy_ecs` change ticks,
/// `TickDirty` hash-dirty tracking, hierarchy invalidation, and change tracking.
pub struct ComponentWriteAccessor<'w, T: Component<Mutability = Mutable>> {
    world: &'w mut EngineWorld,
    query: Option<Box<bevy_ecs::query::QueryState<&'static mut T>>>,
    ecs_id: bevy_ecs::world::WorldId,
    epoch_flags: u8,
    is_hierarchy: bool,
    has_phys3d: bool,
    has_phys2d: bool,
    tracked_name: Option<String>,
}

impl<'w, T: Component<Mutability = Mutable>> ComponentWriteAccessor<'w, T> {
    pub(crate) fn new(world: &'w mut EngineWorld) -> Self {
        let ecs_id = world.ecs.id();
        let comp_id = world.ecs.components().get_id(TypeId::of::<T>());
        let epoch_flags = world
            .registry
            .component_epoch_flags_by_type
            .get(&TypeId::of::<T>())
            .copied()
            .unwrap_or(0);
        let is_hierarchy = EngineWorld::is_hierarchy_component::<T>();
        let tracked_name = if world.change_tracking_enabled() {
            world
                .registry
                .component_names_by_type
                .get(&TypeId::of::<T>())
                .cloned()
        } else {
            None
        };
        let query = comp_id.map(|_| world.write_query_cache.take::<T>(&mut world.ecs));
        Self {
            world,
            query,
            ecs_id,
            epoch_flags,
            is_hierarchy,
            has_phys3d: (epoch_flags & crate::registry::epoch_flags::PHYSICS3D) != 0,
            has_phys2d: (epoch_flags & crate::registry::epoch_flags::PHYSICS2D) != 0,
            tracked_name,
        }
    }

    /// Returns `true` if component type `T` is present in this ECS world.
    #[inline]
    pub fn is_present(&self) -> bool {
        self.query.is_some()
    }

    /// Read component `T` by [`EntityHandle`] using the pre-resolved accessor with zero
    /// per-entity `TypeId` HashMap lookups.
    #[inline]
    pub fn get(&self, handle: EntityHandle) -> Option<&T> {
        let query = self.query.as_ref()?;
        let entity = self.world.entities.ecs_by_handle(handle)?;
        query.get_manual(&self.world.ecs, entity).ok()
    }

    /// Mutably borrow component `T` directly by [`EntityHandle`] in O(1) with zero
    /// per-entity `TypeId` HashMap lookups, preserving all mutation epochs,
    /// `BoundedDirtyHandleLog`, change ticks, hierarchy invalidation, and change tracking.
    #[inline]
    pub fn get_mut(&mut self, handle: EntityHandle) -> Option<&mut T> {
        let query = self.query.as_mut()?;
        let entity = self.world.entities.ecs_by_handle(handle)?;
        let need_invalidate = self.is_hierarchy && !self.world.hierarchy_cache_is_empty();
        if need_invalidate || self.tracked_name.is_some() {
            if query.get(&self.world.ecs, entity).is_err() {
                return None;
            }
            if need_invalidate {
                self.world
                    .invalidate_hierarchy_component_for::<T>("", entity);
            }
            if let Some(name) = self.tracked_name.as_deref() {
                let id = self.world.entities.id_by_handle_live(handle).to_owned();
                let owned_name = name.to_owned();
                self.world.record_component_change(
                    &id,
                    &owned_name,
                    change_tracking::ChangeKind::ComponentChanged {
                        component: owned_name.clone(),
                    },
                );
            }
        }
        let val = query
            .get_mut(&mut self.world.ecs, entity)
            .ok()?
            .into_inner();
        self.world.tick_dirty.mark_hash_dirty_handle(handle);
        if self.epoch_flags != 0 {
            self.world.epochs.bump_component_flags(self.epoch_flags);
            if self.has_phys3d {
                self.world
                    .physics3d_dirty_log
                    .record(self.world.epochs.physics3d_mutation, handle);
            }
            if self.has_phys2d {
                self.world
                    .physics2d_dirty_log
                    .record(self.world.epochs.physics2d_mutation, handle);
            }
        }
        Some(val)
    }

    /// Overwrite an existing component `T` on `handle` in-place in O(1) with zero
    /// per-entity `TypeId` HashMap lookups. Returns `true` if `handle` was live and
    /// carried `T`, or `false` otherwise.
    #[inline]
    pub fn set(&mut self, handle: EntityHandle, value: T) -> bool {
        if let Some(slot) = self.get_mut(handle) {
            *slot = value;
            true
        } else {
            false
        }
    }
}

impl<T: Component<Mutability = Mutable>> Drop for ComponentWriteAccessor<'_, T> {
    fn drop(&mut self) {
        if let Some(query) = self.query.take() {
            self.world.write_query_cache.put::<T>(self.ecs_id, query);
        }
    }
}

/// Transient identity of one entity's listed component values. Within one
/// `(world_instance_id, world_swap_epoch)` and one component list, equal stamps mean equal values.
/// Never serialized or hashed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ComponentValuesStamp {
    entity: u64,
    archetype: usize,
    newest: u32,
}

pub struct EngineWorld {
    pub(crate) world_instance_id: u64,
    pub(crate) derived_identity: Arc<()>,
    pub(crate) topology_token: Arc<fast_snapshot::TopologyToken>,
    pub(crate) epochs: WorldEpochs,
    pub(crate) physics3d_dirty_log: BoundedDirtyHandleLog,
    pub(crate) physics2d_dirty_log: BoundedDirtyHandleLog,
    pub(crate) hierarchy: std::sync::Mutex<hierarchy::Hierarchy>,
    pub(crate) scene_codecs_scratch: std::sync::Mutex<scene_projection::SceneCodecsScratch>,
    pub(crate) state_hash_cache: std::sync::Mutex<canonical_hash::state::StateHashCache>,
    pub(crate) snapshot_column_cache: std::sync::Mutex<fast_snapshot::FastSnapshotCache>,
    pub(crate) validation_cache: std::sync::Mutex<world_validation::WorldValidationCache>,
    pub(crate) presentation_arch_cache:
        std::sync::Mutex<crate::world_presentation::PresentationArchCache>,
    pub(crate) archetype_order_index: std::sync::RwLock<archetype_index::ArchetypeOrderIndex>,
    pub(crate) typed_query_cache: typed_queries::QueryCache,
    pub(crate) write_query_cache: WriteQueryCache,
    pub(crate) restore_projection: entity_lifecycle::RestoreProjection,
    pub(crate) ecs: EcsWorld,
    pub(crate) entities: EntityTable,
    /// Dense resource storage parallel to `registry.resources` in canonical key order.
    pub(crate) resources: Vec<Box<dyn Any + Send + Sync>>,
    pub(crate) registry: Arc<Registry>,
    pub(crate) scene_id: String,
    pub(crate) scene_label: String,
    pub(crate) tick: u64,
    pub(crate) seed: u64,
    pub(crate) events: Vec<GameEvent>,
    pub(crate) events_emitted: u64,
    // Debug observations are ephemeral and never participate in checkpoints or gameplay.
    pub(crate) trace_events: Option<Vec<GameEvent>>,
    pub(crate) trace_events_dropped: usize,
    pub(crate) causal_recorder: Option<causal_trace::ActiveCausalRecorder>,
    // Presentation-only discontinuities invalidate host interpolation history.
    pub(crate) presentation_epoch: u64,
    pub(crate) presentation_reset_epoch: u64,
    pub(crate) presentation_entity_versions: FastMap<String, u64>,
    // Values and resources written since the previous step boundary (never state).
    pub(crate) tick_dirty: tick_dirty::TickDirty,
    // Cached membership of CHANGE_TRACKING in `self.resources` (invariant per world).
    pub(crate) change_tracking_enabled: bool,
    // Non-zero action values from the previous gameplay tick (mirrors `PreviousActions`
    // resource when `enable_action_edges()` is enabled).
    pub(crate) previous_actions: BTreeMap<String, f32>,
}
impl EngineWorld {
    pub(crate) fn from_scene(
        scene: Scene,
        seed: u64,
        registry: Arc<Registry>,
    ) -> Result<Self, String> {
        let errors = {
            #[cfg(all(test, not(target_arch = "wasm32")))]
            let _staging_phase = entity_lifecycle::staging_bench::enter(
                entity_lifecycle::staging_bench::Phase::ModelValidation,
            );
            scene.validate_with_registry(&registry.model)
        };
        if !errors.is_empty() {
            return Err(serde_json::to_string(&errors).unwrap());
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let staging_setup = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::WorldSetup,
        );
        let mut ecs = EcsWorld::new();
        let tick_dirty = tick_dirty::TickDirty::new(&mut ecs);
        let change_tracking_enabled = registry
            .resources
            .contains_key(change_tracking::CHANGE_TRACKING);
        let mut world = Self {
            world_instance_id: next_world_instance_id(),
            derived_identity: Arc::new(()),
            topology_token: Arc::new(fast_snapshot::TopologyToken::default()),
            epochs: WorldEpochs::initial(),
            physics3d_dirty_log: BoundedDirtyHandleLog::initial(1),
            physics2d_dirty_log: BoundedDirtyHandleLog::initial(1),
            hierarchy: hierarchy::new_hierarchy(),
            scene_codecs_scratch: std::sync::Mutex::new(
                scene_projection::SceneCodecsScratch::default(),
            ),
            state_hash_cache: std::sync::Mutex::new(
                canonical_hash::state::StateHashCache::default(),
            ),
            snapshot_column_cache: std::sync::Mutex::new(
                fast_snapshot::FastSnapshotCache::default(),
            ),
            validation_cache: std::sync::Mutex::new(
                world_validation::WorldValidationCache::default(),
            ),
            presentation_arch_cache: std::sync::Mutex::new(
                crate::world_presentation::PresentationArchCache::default(),
            ),
            archetype_order_index: std::sync::RwLock::new(
                archetype_index::ArchetypeOrderIndex::default(),
            ),
            typed_query_cache: typed_queries::QueryCache::default(),
            write_query_cache: WriteQueryCache::default(),
            restore_projection: Default::default(),
            ecs,
            entities: EntityTable::with_capacity(scene.entities.len()),
            resources: registry.resources.values().map(|b| (b.initial)()).collect(),
            registry,
            scene_id: scene.id,
            scene_label: scene.label,
            tick: 0,
            seed,
            events: vec![],
            events_emitted: 0,
            trace_events: None,
            trace_events_dropped: 0,
            causal_recorder: None,
            presentation_epoch: 0,
            presentation_reset_epoch: 0,
            presentation_entity_versions: FastMap::default(),
            tick_dirty,
            change_tracking_enabled,
            previous_actions: BTreeMap::new(),
        };
        #[cfg(all(test, not(target_arch = "wasm32")))]
        drop(staging_setup);
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let staging_decode = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::EntityDecoding,
        );
        for (id, entity) in scene.entities {
            world.insert_entity(&id, entity)?;
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        drop(staging_decode);
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let _staging_hierarchy = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::HierarchySetup,
        );
        world.rebuild_hierarchy();
        Ok(world)
    }
    #[inline]
    pub(crate) fn bump_topology_token(&mut self) {
        self.topology_token = Arc::new(fast_snapshot::TopologyToken::default());
        self.epochs.bump_topology();
        self.physics3d_dirty_log
            .mark_overflow(self.epochs.physics3d_mutation);
        self.physics2d_dirty_log
            .mark_overflow(self.epochs.physics2d_mutation);
    }
    /// Bump topology epochs while partially invalidating ONLY `touched` component IDs
    /// in `ArchetypeOrderIndex` instead of wiping all unaffected cached component slices.
    #[inline]
    pub(crate) fn bump_topology_for_components(
        &mut self,
        touched: &[bevy_ecs::component::ComponentId],
    ) {
        self.bump_topology_token();
        if let Ok(index) = self.archetype_order_index.get_mut() {
            index.invalidate_components(
                &self.ecs,
                self.entities.len(),
                self.epochs.topology,
                self.epochs.world_swap,
                touched,
            );
        }
    }
    #[inline]
    pub(crate) fn bump_world_swap_epochs(&mut self) {
        self.epochs.bump_world_swap();
        self.physics3d_dirty_log
            .mark_overflow(self.epochs.physics3d_mutation);
        self.physics2d_dirty_log
            .mark_overflow(self.epochs.physics2d_mutation);
    }
    #[inline]
    pub(crate) fn finish_physics_dirty_logs(&mut self) {
        self.physics3d_dirty_log
            .finish_step(self.epochs.physics3d_mutation);
        self.physics2d_dirty_log
            .finish_step(self.epochs.physics2d_mutation);
    }
    #[inline]
    pub(crate) fn record_physics_dirty_flags(&mut self, flags: u8, handle: EntityHandle) {
        use crate::registry::epoch_flags;
        if (flags & epoch_flags::PHYSICS3D) != 0 {
            self.physics3d_dirty_log
                .record(self.epochs.physics3d_mutation, handle);
        }
        if (flags & epoch_flags::PHYSICS2D) != 0 {
            self.physics2d_dirty_log
                .record(self.epochs.physics2d_mutation, handle);
        }
    }
    #[inline]
    pub(crate) fn bump_component_epoch_for_handle<T: 'static>(&mut self, handle: EntityHandle) {
        if let Some(&flags) = self
            .registry
            .component_epoch_flags_by_type
            .get(&TypeId::of::<T>())
        {
            self.epochs.bump_component_flags(flags);
            self.record_physics_dirty_flags(flags, handle);
        }
    }
    #[inline]
    pub(crate) fn bump_resource_epoch_slot(&mut self, slot: usize) {
        if let Some(&flags) = self.registry.resource_epoch_flags_by_slot.get(slot) {
            self.epochs.bump_resource_flags(flags);
            use crate::registry::epoch_flags;
            if (flags & epoch_flags::PHYSICS3D) != 0 {
                self.physics3d_dirty_log
                    .mark_overflow(self.epochs.physics3d_mutation);
            }
            if (flags & epoch_flags::PHYSICS2D) != 0 {
                self.physics2d_dirty_log
                    .mark_overflow(self.epochs.physics2d_mutation);
            }
        }
    }
    pub(crate) fn insert_entity(&mut self, id: &str, definition: EntityDef) -> Result<(), String> {
        let id_arc: Arc<str> = Arc::from(id);
        let uuid = parse_canonical_uuid(id);
        let entity = self
            .ecs
            .spawn(typed_queries::RuntimeEntityId {
                id: Arc::clone(&id_arc),
                uuid,
                handle: EntityHandle(u32::MAX),
            })
            .id();
        let inserted = (|| {
            for (name, value) in definition.components {
                let binding = self
                    .registry
                    .components
                    .get(&name)
                    .ok_or_else(|| format!("No runtime codec for component {name}"))?;
                (binding.insert)(&mut self.ecs, entity, value)?;
            }
            Ok::<(), String>(())
        })();
        if let Err(error) = inserted {
            self.ecs.despawn(entity);
            return Err(error);
        }
        let label_valid = is_valid_label(&definition.label);
        let handle = self.entities.insert(
            id_arc,
            EntityMeta {
                label: definition.label,
                parent: definition.parent,
                entity,
                canonical_uuid: uuid.is_some(),
                label_valid,
            },
        );
        self.ecs
            .get_mut::<typed_queries::RuntimeEntityId>(entity)
            .expect("inserted entity has RuntimeEntityId")
            .handle = handle;
        Ok(())
    }
    /// Copy selected entities from `self.ecs` into `dst_ecs` / `dst_entities`
    /// using an `ArchetypeId`-indexed table of `ComponentBinding::copy` hooks
    /// (zero JSON encode/decode).
    fn copy_entities_into(
        &self,
        dst_ecs: &mut EcsWorld,
        dst_entities: &mut EntityTable,
        skip: impl Fn(&str) -> bool,
    ) {
        let mut copy_codecs = Vec::with_capacity(
            self.registry
                .components
                .len()
                .min(self.ecs.components().len()),
        );
        for binding in self.registry.components.values() {
            let Some(comp_id) = self.ecs.components().get_id(binding.ty) else {
                continue;
            };
            copy_codecs.push((comp_id, binding.copy));
        }
        let archetype_count = self.ecs.archetypes().len();
        let mut arch_ranges: Vec<Option<(usize, usize)>> = vec![None; archetype_count];
        let mut arch_copiers: Vec<fn(&EcsWorld, Entity, &mut EcsWorld, Entity)> =
            Vec::with_capacity(copy_codecs.len().saturating_mul(2));
        for (id_arc, meta) in self.entities.iter_arcs() {
            let id = id_arc.as_ref();
            if skip(id) {
                continue;
            }
            let src_entity = self.ecs.entity(meta.entity);
            let archetype = src_entity.archetype();
            let arch_idx = archetype.id().index();
            let (start, end) = *arch_ranges[arch_idx].get_or_insert_with(|| {
                let s = arch_copiers.len();
                for &(comp_id, copy_fn) in &copy_codecs {
                    if archetype.contains(comp_id) {
                        arch_copiers.push(copy_fn);
                    }
                }
                (s, arch_copiers.len())
            });
            let uuid = parse_canonical_uuid(id);
            let dst_entity = dst_ecs
                .spawn(typed_queries::RuntimeEntityId {
                    id: Arc::clone(id_arc),
                    uuid,
                    handle: EntityHandle(u32::MAX),
                })
                .id();
            for &copy_fn in &arch_copiers[start..end] {
                copy_fn(&self.ecs, meta.entity, dst_ecs, dst_entity);
            }
            let handle = dst_entities.insert(
                Arc::clone(id_arc),
                EntityMeta {
                    label: meta.label.clone(),
                    parent: meta.parent.clone(),
                    entity: dst_entity,
                    canonical_uuid: meta.canonical_uuid,
                    label_valid: meta.label_valid,
                },
            );
            dst_ecs
                .get_mut::<typed_queries::RuntimeEntityId>(dst_entity)
                .expect("copied entity has RuntimeEntityId")
                .handle = handle;
        }
    }
    /// Clone this live world directly in Rust memory without JSON round-trip.
    pub(crate) fn clone_live(&self) -> Self {
        let mut ecs = EcsWorld::new();
        let tick_dirty = tick_dirty::TickDirty::new(&mut ecs);
        let mut entities = EntityTable::with_capacity(self.entities.len());
        self.copy_entities_into(&mut ecs, &mut entities, |_| false);
        let resources = self
            .registry
            .resources
            .values()
            .zip(&self.resources)
            .map(|(binding, value)| (binding.clone)(value.as_ref()))
            .collect();
        let mut cloned = Self {
            world_instance_id: next_world_instance_id(),
            derived_identity: Arc::new(()),
            topology_token: Arc::new(fast_snapshot::TopologyToken::default()),
            epochs: WorldEpochs::initial(),
            physics3d_dirty_log: BoundedDirtyHandleLog::initial(1),
            physics2d_dirty_log: BoundedDirtyHandleLog::initial(1),
            hierarchy: hierarchy::new_hierarchy(),
            scene_codecs_scratch: std::sync::Mutex::new(
                scene_projection::SceneCodecsScratch::default(),
            ),
            state_hash_cache: std::sync::Mutex::new(
                canonical_hash::state::StateHashCache::default(),
            ),
            snapshot_column_cache: std::sync::Mutex::new(
                fast_snapshot::FastSnapshotCache::default(),
            ),
            validation_cache: std::sync::Mutex::new(
                world_validation::WorldValidationCache::default(),
            ),
            presentation_arch_cache: std::sync::Mutex::new(
                crate::world_presentation::PresentationArchCache::default(),
            ),
            archetype_order_index: std::sync::RwLock::new(
                archetype_index::ArchetypeOrderIndex::default(),
            ),
            typed_query_cache: typed_queries::QueryCache::default(),
            write_query_cache: WriteQueryCache::default(),
            restore_projection: Default::default(),
            ecs,
            entities,
            resources,
            registry: self.registry.clone(),
            scene_id: self.scene_id.clone(),
            scene_label: self.scene_label.clone(),
            tick: self.tick,
            seed: self.seed,
            events: self.events.clone(),
            events_emitted: self.events_emitted,
            trace_events: None,
            trace_events_dropped: 0,
            causal_recorder: None,
            presentation_epoch: self.presentation_epoch.wrapping_add(1),
            presentation_reset_epoch: self.presentation_reset_epoch.wrapping_add(1),
            presentation_entity_versions: FastMap::default(),
            tick_dirty,
            change_tracking_enabled: self.change_tracking_enabled,
            previous_actions: self.previous_actions.clone(),
        };
        cloned.rebuild_hierarchy();
        cloned
    }
    /// Build a private staged world for `prepare_entity_batch` by copying
    /// untouched entities directly from `self.ecs` and decoding only `replace`
    /// and `spawn` entities. Skips unused resource initialization and hierarchy
    /// rebuild because `commit_entity_batch` only consumes `ecs` and `entities`.
    pub(crate) fn stage_copied_world(
        &self,
        removed: &BTreeSet<String>,
        replace: BTreeMap<String, EntityDef>,
        spawn: BTreeMap<String, EntityDef>,
    ) -> Result<Self, String> {
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let staging_setup = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::WorldSetup,
        );
        let mut ecs = EcsWorld::new();
        let tick_dirty = tick_dirty::TickDirty::new(&mut ecs);
        let mut entities = EntityTable::with_capacity(
            self.entities
                .len()
                .saturating_sub(removed.len())
                .saturating_add(spawn.len()),
        );
        #[cfg(all(test, not(target_arch = "wasm32")))]
        drop(staging_setup);
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let staging_decode = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::EntityDecoding,
        );
        self.copy_entities_into(&mut ecs, &mut entities, |id| {
            removed.contains(id) || replace.contains_key(id)
        });
        let mut staged = Self {
            world_instance_id: next_world_instance_id(),
            derived_identity: Arc::new(()),
            topology_token: Arc::new(fast_snapshot::TopologyToken::default()),
            epochs: WorldEpochs::initial(),
            physics3d_dirty_log: BoundedDirtyHandleLog::initial(1),
            physics2d_dirty_log: BoundedDirtyHandleLog::initial(1),
            hierarchy: hierarchy::new_hierarchy(),
            scene_codecs_scratch: std::sync::Mutex::new(
                scene_projection::SceneCodecsScratch::default(),
            ),
            state_hash_cache: std::sync::Mutex::new(
                canonical_hash::state::StateHashCache::default(),
            ),
            snapshot_column_cache: std::sync::Mutex::new(
                fast_snapshot::FastSnapshotCache::default(),
            ),
            validation_cache: std::sync::Mutex::new(
                world_validation::WorldValidationCache::default(),
            ),
            presentation_arch_cache: std::sync::Mutex::new(
                crate::world_presentation::PresentationArchCache::default(),
            ),
            archetype_order_index: std::sync::RwLock::new(
                archetype_index::ArchetypeOrderIndex::default(),
            ),
            typed_query_cache: typed_queries::QueryCache::default(),
            write_query_cache: WriteQueryCache::default(),
            restore_projection: Default::default(),
            ecs,
            entities,
            resources: Vec::new(),
            registry: self.registry.clone(),
            scene_id: self.scene_id.clone(),
            scene_label: self.scene_label.clone(),
            tick: 0,
            seed: self.seed,
            events: Vec::new(),
            events_emitted: 0,
            trace_events: None,
            trace_events_dropped: 0,
            causal_recorder: None,
            presentation_epoch: 0,
            presentation_reset_epoch: 0,
            presentation_entity_versions: FastMap::default(),
            tick_dirty,
            change_tracking_enabled: self.change_tracking_enabled,
            previous_actions: BTreeMap::new(),
        };
        for (id, definition) in replace {
            staged.insert_entity(&id, definition)?;
        }
        for (id, definition) in spawn {
            staged.insert_entity(&id, definition)?;
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        drop(staging_decode);
        Ok(staged)
    }
    /// Encode a single live entity with wire-checked codecs (matching `scene()` for that entity).
    pub fn encode_entity_checked(&self, id: &str) -> Result<EntityDef, String> {
        self.encode_entity(id, true)
    }
    /// Visit entities carrying at least one of the listed registered components,
    /// encoding only present matching components with wire-checked codecs while
    /// skipping archetypes that carry none of the listed components.
    pub fn visit_entity_components_json(
        &self,
        components: &[String],
        mut visitor: impl FnMut(&str, &mut BTreeMap<String, Value>) -> Result<(), String>,
    ) -> Result<(), String> {
        self.visit_changed_entity_components_json(
            components,
            |_| false,
            |id, _, encoded| visitor(id, encoded),
        )
    }
    /// Like [`Self::visit_entity_components_json`], but an entity whose listed
    /// values have a stamp that `known` accepts is not encoded or visited. The
    /// visitor receives no stamp for an entity written in the still-open change
    /// tick; such an entity cannot be skipped later.
    pub fn visit_changed_entity_components_json(
        &self,
        components: &[String],
        mut known: impl FnMut(ComponentValuesStamp) -> bool,
        mut visitor: impl FnMut(
            &str,
            Option<ComponentValuesStamp>,
            &mut BTreeMap<String, Value>,
        ) -> Result<(), String>,
    ) -> Result<(), String> {
        if components.is_empty() || self.entities.len() == 0 {
            return Ok(());
        }
        let mut active: Vec<(bevy_ecs::component::ComponentId, &str, &ComponentBinding)> =
            Vec::with_capacity(components.len());
        for name in components {
            let Some(binding) = self.registry.components.get(name.as_str()) else {
                continue;
            };
            let Some(comp_id) = self.ecs.components().get_id(binding.ty) else {
                continue;
            };
            active.push((comp_id, name.as_str(), binding));
        }
        if active.is_empty() {
            return Ok(());
        }
        let archetype_count = self.ecs.archetypes().len();
        let mut arch_ranges: Vec<Option<(usize, usize)>> = vec![None; archetype_count];
        let mut arch_indices: Vec<usize> = Vec::with_capacity(active.len().saturating_mul(2));
        let mut encoded: BTreeMap<String, Value> = BTreeMap::new();
        let now = self.ecs.read_change_tick().get();
        for (&handle, &ecs_entity) in self
            .entities
            .ordered_handles()
            .iter()
            .zip(self.entities.ordered_ecs().iter())
        {
            let entity_ref = self.ecs.entity(ecs_entity);
            let archetype = entity_ref.archetype();
            let arch_idx = archetype.id().index();
            let (start, end) = *arch_ranges[arch_idx].get_or_insert_with(|| {
                let s = arch_indices.len();
                for (idx, &(comp_id, _, _)) in active.iter().enumerate() {
                    if archetype.contains(comp_id) {
                        arch_indices.push(idx);
                    }
                }
                (s, arch_indices.len())
            });
            if start == end {
                continue;
            }
            // Age 0 is a write in the still-open change tick: a later write would carry the same tick.
            let age = arch_indices[start..end]
                .iter()
                .filter_map(|&idx| entity_ref.get_change_ticks_by_id(active[idx].0))
                .map(|ticks| now.wrapping_sub(ticks.changed.get()))
                .min()
                .unwrap_or(0);
            let stamp = (age != 0).then(|| ComponentValuesStamp {
                entity: ecs_entity.to_bits(),
                archetype: arch_idx,
                newest: now.wrapping_sub(age),
            });
            if stamp.is_some_and(&mut known) {
                continue;
            }
            encoded.clear();
            for &idx in &arch_indices[start..end] {
                let (_, name, binding) = active[idx];
                if let Some(value) = (binding.encode_checked)(&self.ecs, ecs_entity, name)? {
                    encoded.insert(name.to_owned(), value);
                }
            }
            if !encoded.is_empty() {
                let id = self.entities.id_by_handle_live(handle);
                visitor(id, stamp, &mut encoded)?;
            }
        }
        Ok(())
    }
    pub(crate) fn encode_entity(&self, id: &str, check_wire: bool) -> Result<EntityDef, String> {
        let meta = self.entities.get(id).ok_or("Unknown entity")?;
        let entity = self.ecs.entity(meta.entity);
        let archetype = entity.archetype();
        let mut components = BTreeMap::new();
        for (name, binding) in &self.registry.components {
            let Some(comp_id) = self.ecs.components().get_id(binding.ty) else {
                continue;
            };
            if !archetype.contains(comp_id) {
                continue;
            }
            let encoded = if check_wire {
                (binding.encode_checked)(&self.ecs, meta.entity, name)?
            } else {
                (binding.encode)(&self.ecs, meta.entity)?
            };
            if let Some(value) = encoded {
                components.insert(name.clone(), value);
            }
        }
        Ok(EntityDef {
            label: meta.label.clone(),
            parent: meta.parent.clone(),
            components,
        })
    }
    pub fn ids(&self) -> Vec<String> {
        self.entities.keys().map(str::to_owned).collect()
    }
    /// Reusable-buffer variant of [`Self::ids`], preserving `out`'s outer and
    /// inner `String` capacities across steady-state calls in ascending UUID order.
    pub fn ids_into(&self, out: &mut Vec<String>) {
        let mut written = 0usize;
        for id in self.entities.keys() {
            if written < out.len() {
                let slot = &mut out[written];
                slot.clear();
                slot.push_str(id);
            } else {
                out.push(id.to_owned());
            }
            written += 1;
        }
        out.truncate(written);
    }
    /// Zero-allocation slice of live [`EntityHandle`]s in strict canonical UUID order.
    #[inline]
    pub fn handles(&self) -> &[EntityHandle] {
        self.entities.ordered_handles()
    }
    /// Resolve a string entity ID to its compact `Copy` [`EntityHandle`] in O(1).
    #[inline]
    pub fn entity_handle(&self, id: &str) -> Option<EntityHandle> {
        self.entities.handle(id)
    }
    /// Resolve a live [`EntityHandle`] back to its canonical entity ID string in O(1).
    #[inline]
    pub fn entity_id(&self, handle: EntityHandle) -> Option<&str> {
        self.entities.id_by_handle(handle)
    }
    /// Whether `handle` currently points to a live entity in this world.
    #[inline]
    pub fn contains_handle(&self, handle: EntityHandle) -> bool {
        self.entities.contains_handle(handle)
    }
    /// Read an entity's label directly by [`EntityHandle`] in O(1) without hashing.
    #[inline]
    pub fn label_by_handle(&self, handle: EntityHandle) -> Option<&str> {
        self.entities
            .meta_by_handle(handle)
            .map(|m| m.label.as_str())
    }
    /// Read an entity's parent ID directly by [`EntityHandle`] in O(1) without hashing.
    #[inline]
    pub fn parent_by_handle(&self, handle: EntityHandle) -> Option<&str> {
        self.entities
            .meta_by_handle(handle)
            .and_then(|m| m.parent.as_deref())
    }
    /// Resolve an entity's parent directly to its [`EntityHandle`].
    #[inline]
    pub fn parent_handle(&self, handle: EntityHandle) -> Option<EntityHandle> {
        let parent = self.parent_by_handle(handle)?;
        self.entities.handle(parent)
    }
    /// Resolve a single-lookup read-only view of a live entity directly by [`EntityHandle`].
    #[inline]
    pub fn entity_view_by_handle(&self, handle: EntityHandle) -> Option<EntityView<'_>> {
        let (id, meta) = self.entities.get_by_handle(handle)?;
        Some(EntityView {
            world: self,
            handle,
            id,
            meta,
            entity_ref: self.ecs.entity(meta.entity),
        })
    }
    /// Read component `T` directly by [`EntityHandle`] in O(1) without string parsing or hashing.
    #[inline]
    pub fn get_by_handle<T: Component>(&self, handle: EntityHandle) -> Option<&T> {
        let entity = self.entities.ecs_by_handle(handle)?;
        self.ecs.get::<T>(entity)
    }
    /// Mutably borrow component `T` directly by [`EntityHandle`] in O(1) without string hashing.
    pub fn get_mut_by_handle<T: Component<Mutability = Mutable>>(
        &mut self,
        handle: EntityHandle,
    ) -> Option<&mut T> {
        self.ecs.components().get_id(TypeId::of::<T>())?;
        let entity = self.entities.ecs_by_handle(handle)?;
        let need_invalidate =
            Self::is_hierarchy_component::<T>() && !self.hierarchy_cache_is_empty();
        let track = self.change_tracking_enabled();
        if need_invalidate || track {
            self.ecs.get::<T>(entity)?;
            if need_invalidate {
                self.invalidate_hierarchy_component_for::<T>("", entity);
            }
            if track
                && let Some(name) = self
                    .registry
                    .component_names_by_type
                    .get(&TypeId::of::<T>())
                    .cloned()
            {
                let id = self.entities.id_by_handle_live(handle).to_owned();
                self.record_component_change(
                    &id,
                    &name,
                    change_tracking::ChangeKind::ComponentChanged {
                        component: name.clone(),
                    },
                );
            }
        }
        let val = self.ecs.get_mut::<T>(entity).map(|v| v.into_inner())?;
        self.tick_dirty.mark_hash_dirty_handle(handle);
        if let Some(&flags) = self
            .registry
            .component_epoch_flags_by_type
            .get(&TypeId::of::<T>())
        {
            self.epochs.bump_component_flags(flags);
            if (flags & crate::registry::epoch_flags::PHYSICS3D) != 0 {
                self.physics3d_dirty_log
                    .record(self.epochs.physics3d_mutation, handle);
            }
            if (flags & crate::registry::epoch_flags::PHYSICS2D) != 0 {
                self.physics2d_dirty_log
                    .record(self.epochs.physics2d_mutation, handle);
            }
        }
        Some(val)
    }

    /// Create a pre-resolved [`ComponentWriteAccessor`] for component type `T`.
    ///
    /// Resolves `ComponentId`, mutation epoch flags, hierarchy/change-tracking flags,
    /// and the cached `bevy_ecs` query state once before a loop so repeated handle-indexed
    /// writes via [`ComponentWriteAccessor::get_mut`] or [`ComponentWriteAccessor::set`]
    /// perform zero per-entity `TypeId` HashMap lookups.
    #[inline]
    pub fn component_write_accessor<T: Component<Mutability = Mutable>>(
        &mut self,
    ) -> ComponentWriteAccessor<'_, T> {
        ComponentWriteAccessor::new(self)
    }

    /// Scoped helper around [`Self::component_write_accessor`] that runs `f` with a
    /// pre-resolved mutable accessor for component `T` and returns its result.
    #[inline]
    pub fn with_component_writer<T: Component<Mutability = Mutable>, R>(
        &mut self,
        f: impl FnOnce(&mut ComponentWriteAccessor<'_, T>) -> R,
    ) -> R {
        let mut writer = self.component_write_accessor::<T>();
        f(&mut writer)
    }

    /// Direct dense handle-based slab commit used by `ParallelWriteBuffer` typed slabs.
    ///
    /// Hoists all per-type metadata lookups (`ComponentId`, epoch flags, hierarchy flag,
    /// change-tracking metadata, and cached `QueryState<&mut T>`) once for the entire slab
    /// instead of repeating `TypeId` `HashMap` lookups per write, while preserving exact
    /// validation, epoch, dirty-handle, hierarchy, and change-tracking semantics.
    pub(crate) fn commit_handle_component_slab<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        entries: impl Iterator<Item = (EntityHandle, T)>,
    ) -> Result<(), String> {
        let comp_id = self.ecs.components().get_id(TypeId::of::<T>());
        let epoch_flags = self
            .registry
            .component_epoch_flags_by_type
            .get(&TypeId::of::<T>())
            .copied()
            .unwrap_or(0);
        let is_hierarchy = Self::is_hierarchy_component::<T>();
        let track = self.change_tracking_enabled();
        let fast_path =
            comp_id.is_some() && !track && (!is_hierarchy || self.hierarchy_cache_is_empty());
        if fast_path {
            let ecs_id = self.ecs.id();
            let mut query = self.write_query_cache.take::<T>(&mut self.ecs);
            let has_phys3d = (epoch_flags & crate::registry::epoch_flags::PHYSICS3D) != 0;
            let has_phys2d = (epoch_flags & crate::registry::epoch_flags::PHYSICS2D) != 0;
            let mut bumped_epoch = false;
            let mut result = Ok(());
            for (handle, value) in entries {
                if let Some(entity) = self.entities.ecs_by_handle(handle)
                    && let Ok(mut slot) = query.get_mut(&mut self.ecs, entity)
                {
                    *slot = value;
                    self.tick_dirty.mark_hash_dirty_handle(handle);
                    if !bumped_epoch && epoch_flags != 0 {
                        self.epochs.bump_component_flags(epoch_flags);
                        bumped_epoch = true;
                    }
                    if has_phys3d {
                        self.physics3d_dirty_log
                            .record(self.epochs.physics3d_mutation, handle);
                    }
                    if has_phys2d {
                        self.physics2d_dirty_log
                            .record(self.epochs.physics2d_mutation, handle);
                    }
                } else {
                    if let Err(err) = self.insert_by_handle(handle, value) {
                        result = Err(err);
                        break;
                    }
                    query.update_archetypes(&self.ecs);
                    bumped_epoch = false;
                }
            }
            self.write_query_cache.put::<T>(ecs_id, query);
            return result;
        }
        let tracked_name = if track {
            self.registry
                .component_names_by_type
                .get(&TypeId::of::<T>())
                .cloned()
        } else {
            None
        };
        for (handle, value) in entries {
            let existing_entity = comp_id.and_then(|_| self.entities.ecs_by_handle(handle));
            if let Some(entity) = existing_entity
                && self.ecs.get::<T>(entity).is_some()
            {
                if is_hierarchy && !self.hierarchy_cache_is_empty() {
                    self.invalidate_hierarchy_component_for::<T>("", entity);
                }
                if let Some(name) = tracked_name.as_ref() {
                    let id = self.entities.id_by_handle_live(handle).to_owned();
                    self.record_component_change(
                        &id,
                        name,
                        change_tracking::ChangeKind::ComponentChanged {
                            component: name.clone(),
                        },
                    );
                }
                if let Some(mut slot) = self.ecs.get_mut::<T>(entity) {
                    *slot = value;
                }
                self.tick_dirty.mark_hash_dirty_handle(handle);
                if epoch_flags != 0 {
                    self.epochs.bump_component_flags(epoch_flags);
                    self.record_physics_dirty_flags(epoch_flags, handle);
                }
            } else {
                self.insert_by_handle(handle, value)?;
            }
        }
        Ok(())
    }
    #[inline]
    pub(crate) fn cached_component_order_by_id(
        &self,
        comp_id: bevy_ecs::component::ComponentId,
    ) -> Option<archetype_index::OrderedEntitySlice> {
        archetype_index::ArchetypeOrderIndex::get_or_build(
            &self.archetype_order_index,
            &self.ecs,
            &self.entities,
            self.epochs.topology,
            self.epochs.world_swap,
            comp_id,
        )
    }
    #[inline]
    pub(crate) fn cached_component_order_by_type(
        &self,
        ty: TypeId,
    ) -> Option<archetype_index::OrderedEntitySlice> {
        let comp_id = self.ecs.components().get_id(ty)?;
        self.cached_component_order_by_id(comp_id)
    }
    #[inline]
    pub(crate) fn cached_component_order_for<T: Component>(
        &self,
    ) -> Option<archetype_index::OrderedEntitySlice> {
        self.cached_component_order_by_type(TypeId::of::<T>())
    }
    #[inline]
    fn cached_pair_order_for<A: Component, B: Component>(
        &self,
    ) -> (Option<archetype_index::OrderedEntitySlice>, bool) {
        let Some(comp_a) = self.ecs.components().get_id(TypeId::of::<A>()) else {
            return (None, true);
        };
        let Some(comp_b) = self.ecs.components().get_id(TypeId::of::<B>()) else {
            return (None, true);
        };
        let Some(entries_a) = self.cached_component_order_by_id(comp_a) else {
            return (None, true);
        };
        let Some(entries_b) = self.cached_component_order_by_id(comp_b) else {
            return (None, true);
        };
        if entries_a.len() <= entries_b.len() {
            (Some(entries_a), true)
        } else {
            (Some(entries_b), false)
        }
    }
    /// Allocation-free, canonical UUID order iteration yielding compact `Copy` [`EntityHandle`]s
    /// alongside component `T`, touching only archetypes carrying `T`.
    pub fn iter_handles<T: Component>(&self) -> impl Iterator<Item = (EntityHandle, &T)> {
        let entries = self.cached_component_order_for::<T>();
        archetype_index::ComponentHandleIter::new(&self.ecs, entries)
    }
    /// Allocation-free, canonical UUID order iteration yielding compact `Copy` [`EntityHandle`]s
    /// alongside components `A` and `B`, iterating the smaller component's cached archetype slice.
    pub fn iter_pair_handles<A: Component, B: Component>(
        &self,
    ) -> impl Iterator<Item = (EntityHandle, &A, &B)> {
        let (entries, probe_b_first) = self.cached_pair_order_for::<A, B>();
        archetype_index::ComponentPairHandleIter::new(&self.ecs, entries, probe_b_first)
    }
    /// Read-only authored registry for runtime fragment preparation. The live
    /// registry cannot be changed after the application's schedule is built.
    pub fn model_registry(&self) -> &ComponentRegistry {
        &self.registry.model
    }
    /// Whether this ECS world has ever registered component type `T`.
    /// When `false`, no live entity currently holds `T`.
    #[inline]
    pub fn has_component_type<T: Component>(&self) -> bool {
        self.ecs.components().get_id(TypeId::of::<T>()).is_some()
    }
    /// Whether any `Activation` override has ever been registered in this ECS world.
    #[inline]
    pub fn has_activation_overrides(&self) -> bool {
        self.has_component_type::<activation::Activation>()
    }
    /// Resolve a single-lookup read-only view of a live entity.
    #[inline]
    pub fn entity_view(&self, id: &str) -> Option<EntityView<'_>> {
        let handle = self.entities.handle(id)?;
        let (key, meta) = self.entities.get_by_handle(handle)?;
        Some(EntityView {
            world: self,
            handle,
            id: key,
            meta,
            entity_ref: self.ecs.entity(meta.entity),
        })
    }
    /// Allocation-free, stable UUID order iteration yielding a single-lookup
    /// `EntityView` alongside component `T`, touching only archetypes carrying `T`.
    pub fn iter_views_with<T: Component>(&self) -> impl Iterator<Item = (EntityView<'_>, &T)> {
        let entries = self.cached_component_order_for::<T>();
        archetype_index::ComponentViewIter::new(self, entries)
    }
    /// Allocation-free, stable UUID order. Collect IDs first if the caller needs
    /// to mutate this world; the iterator intentionally retains a shared borrow.
    pub fn iter<T: Component>(&self) -> impl Iterator<Item = (&str, &T)> {
        // Bevy registers a component when it first enters this world. For a
        // dormant type there is no matching UUID, even in a populated world.
        let entries = self.cached_component_order_for::<T>();
        archetype_index::ComponentIter::new(self, entries)
    }
    /// Read two components together without allocating or cloning UUIDs, iterating
    /// the smaller component's cached canonical slice.
    pub fn iter_pair<A: Component, B: Component>(&self) -> impl Iterator<Item = (&str, &A, &B)> {
        let (entries, probe_b_first) = self.cached_pair_order_for::<A, B>();
        archetype_index::ComponentPairIter::new(self, entries, probe_b_first)
    }
    pub fn query<T: Component>(&self) -> Vec<String> {
        let Some(entries) = self.cached_component_order_for::<T>() else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(entries.len());
        for &(handle, _) in entries.iter() {
            out.push(self.entities.id_by_handle_live(handle).to_owned());
        }
        out
    }
    /// Reusable-buffer variant of [`Self::query`], preserving `out`'s outer and
    /// inner `String` capacities across steady-state calls in ascending UUID order.
    pub fn query_into<T: Component>(&self, out: &mut Vec<String>) {
        let Some(entries) = self.cached_component_order_for::<T>() else {
            out.clear();
            return;
        };
        let mut written = 0usize;
        for &(handle, _) in entries.iter() {
            let id = self.entities.id_by_handle_live(handle);
            if written < out.len() {
                let slot = &mut out[written];
                slot.clear();
                slot.push_str(id);
            } else {
                out.push(id.to_owned());
            }
            written += 1;
        }
        out.truncate(written);
    }
    #[inline]
    pub fn contains(&self, id: &str) -> bool {
        self.entities.contains_key(id)
    }
    #[cfg(test)]
    pub(crate) fn assert_entity_index_in_sync(&self) {
        self.entities.assert_in_sync();
        for (&handle, &entity) in self
            .entities
            .ordered_handles()
            .iter()
            .zip(self.entities.ordered_ecs().iter())
        {
            let rt = self
                .ecs
                .get::<typed_queries::RuntimeEntityId>(entity)
                .expect("live entity has RuntimeEntityId");
            assert_eq!(
                rt.handle, handle,
                "RuntimeEntityId handle desynced for {}",
                rt.id
            );
        }
    }
    pub fn presentation_epoch(&self) -> u64 {
        self.presentation_epoch
    }
    /// Process-unique transient identity for this `EngineWorld` instance (never serialized or hashed).
    #[inline]
    pub fn world_instance_id(&self) -> u64 {
        self.world_instance_id
    }
    /// Monotonic epoch bumped whenever the backing ECS world is replaced in-place.
    #[inline]
    pub fn world_swap_epoch(&self) -> u64 {
        self.epochs.world_swap
    }
    /// Monotonic epoch bumped on every structural change (spawn, despawn, insert/remove component, reparent, swap).
    #[inline]
    pub fn topology_epoch(&self) -> u64 {
        self.epochs.topology
    }
    /// Monotonic epoch bumped on structural changes, world swaps, and writes to asset-referencing components/resources.
    #[inline]
    pub fn asset_ref_epoch(&self) -> u64 {
        self.epochs.asset_ref
    }
    /// Monotonic epoch bumped on structural changes, world swaps, and writes to UI/activation components.
    #[inline]
    pub fn ui_component_epoch(&self) -> u64 {
        self.epochs.ui_component
    }
    /// Monotonic epoch bumped on structural changes, world swaps, UI/activation component writes, and UI/game resource writes.
    #[inline]
    pub fn ui_mutation_epoch(&self) -> u64 {
        self.epochs.ui_mutation
    }
    /// Monotonic epoch bumped on structural changes, world swaps, and writes to audio components/resources.
    #[inline]
    pub fn audio_mutation_epoch(&self) -> u64 {
        self.epochs.audio_mutation
    }
    /// Monotonic epoch bumped on structural changes, world swaps, and writes to `InputMap` components.
    #[inline]
    pub fn input_map_epoch(&self) -> u64 {
        self.epochs.input_map
    }
    /// Monotonic epoch bumped on structural changes, world swaps, and writes to persistent/layer/entity-reference components/resources.
    #[inline]
    pub fn persistent_epoch(&self) -> u64 {
        self.epochs.persistent
    }
    /// Monotonic epoch bumped on structural changes, world swaps, and writes to particle/trail/transform/activation components.
    #[inline]
    pub fn particle_trail_epoch(&self) -> u64 {
        self.epochs.particle_trail
    }
    /// Monotonic epoch bumped on structural changes, world swaps, and writes to 3D physics components/resources.
    #[inline]
    pub fn physics3d_mutation_epoch(&self) -> u64 {
        self.epochs.physics3d_mutation
    }
    /// Monotonic epoch bumped on structural changes, world swaps, and writes to 2D physics components/resources.
    #[inline]
    pub fn physics2d_mutation_epoch(&self) -> u64 {
        self.epochs.physics2d_mutation
    }
    /// Bounded `(epoch, EntityHandle)` log of 3D physics component writes strictly newer than
    /// `since_epoch` (up to 512 entries). Returns `None` if a topology change, world swap,
    /// resource write, or log overflow invalidated incremental tracking since `since_epoch`.
    #[inline]
    pub fn physics3d_dirty_handles_since(
        &self,
        since_epoch: u64,
    ) -> Option<&[(u64, EntityHandle)]> {
        self.physics3d_dirty_log
            .handles_since(since_epoch, self.epochs.physics3d_mutation)
    }
    /// Bounded `(epoch, EntityHandle)` log of 2D physics component writes strictly newer than
    /// `since_epoch` (up to 512 entries). Returns `None` if a topology change, world swap,
    /// resource write, or log overflow invalidated incremental tracking since `since_epoch`.
    #[inline]
    pub fn physics2d_dirty_handles_since(
        &self,
        since_epoch: u64,
    ) -> Option<&[(u64, EntityHandle)]> {
        self.physics2d_dirty_log
            .handles_since(since_epoch, self.epochs.physics2d_mutation)
    }
    /// Monotonic per-resource write counter for a registered resource name (never serialized or hashed).
    #[inline]
    pub fn resource_version_by_name(&self, name: &str) -> Option<u64> {
        let slot = self.resource_slot_by_name(name)?;
        Some(self.tick_dirty.resource_version(slot))
    }
    /// Global pose discontinuities (teleport/load), distinct from local topology changes.
    /// Presentation observations only; neither value participates in checkpoints.
    pub fn presentation_reset_epoch(&self) -> u64 {
        self.presentation_reset_epoch
    }
    pub fn presentation_entity_version(&self, id: &str) -> Option<u64> {
        self.contains(id).then(|| {
            self.presentation_entity_versions
                .get(id)
                .copied()
                .unwrap_or(0)
        })
    }
    pub(crate) fn mark_presentation_structure_change(
        &mut self,
        ids: impl IntoIterator<Item = String>,
    ) {
        self.presentation_epoch = self.presentation_epoch.wrapping_add(1);
        self.presentation_entity_versions
            .retain(|id, _| self.entities.contains_key(id));
        for id in ids {
            if self.contains(&id) {
                self.presentation_entity_versions
                    .insert(id.clone(), self.presentation_epoch);
            }
            self.tick_dirty.mark_structural([id]);
        }
    }
    pub fn scene_id(&self) -> &str {
        &self.scene_id
    }
    /// Call after a teleport or other discontinuous pose change. Hosts snap to
    /// the new pose; this presentation hint never affects saves or state hashes.
    /// Successful topology changes already invalidate history automatically.
    pub fn mark_presentation_discontinuity(&mut self) {
        self.presentation_epoch = self.presentation_epoch.wrapping_add(1);
        self.presentation_reset_epoch = self.presentation_reset_epoch.wrapping_add(1);
    }
    pub fn label(&self, id: &str) -> Option<&str> {
        self.entities.get(id).map(|m| m.label.as_str())
    }
    /// Returns the number of currently live entities in this world.
    #[inline]
    pub fn entity_count(&self) -> usize {
        self.entities.len()
    }
    /// Returns `true` only while an opt-in [`Engine::step_causal`] pass is recording.
    #[inline]
    pub fn is_causal_recording(&self) -> bool {
        self.causal_recorder.is_some()
    }
    /// Record a per-entity script execution when opt-in causal recording is active.
    pub fn record_script_execution(&mut self, execution: CausalScriptExecution) {
        if let Some(rec) = &mut self.causal_recorder {
            rec.script_executions.push(execution);
        }
    }
    /// Read a targeted RFC 6901 snapshot pointer directly from live world state.
    pub fn read_snapshot_pointer(&self, pointer: &str) -> Result<Option<Value>, String> {
        causal_trace::read_snapshot_pointer(self, pointer)
    }
    pub fn parent(&self, id: &str) -> Option<&str> {
        self.entities.get(id).and_then(|m| m.parent.as_deref())
    }
    pub fn get<T: Component>(&self, id: &str) -> Option<&T> {
        // Dormant feature types need no UUID lookup. Bevy's membership registry
        // is authoritative across insertion, restoration and entity recycling.
        self.ecs.components().get_id(TypeId::of::<T>())?;
        let entity = self.entities.ecs_entity(id)?;
        self.ecs.get::<T>(entity)
    }
    pub fn get_mut<T: Component<Mutability = Mutable>>(&mut self, id: &str) -> Option<&mut T> {
        self.ecs.components().get_id(TypeId::of::<T>())?;
        let (handle, entity) = self.entities.lookup(id)?;
        let need_invalidate =
            Self::is_hierarchy_component::<T>() && !self.hierarchy_cache_is_empty();
        let track = self.change_tracking_enabled();
        if need_invalidate || track {
            self.ecs.get::<T>(entity)?;
            if need_invalidate {
                self.invalidate_hierarchy_component_for::<T>(id, entity);
            }
            if track
                && let Some(name) = self
                    .registry
                    .component_names_by_type
                    .get(&TypeId::of::<T>())
                    .cloned()
            {
                self.record_component_change(
                    id,
                    &name,
                    change_tracking::ChangeKind::ComponentChanged {
                        component: name.clone(),
                    },
                );
            }
        }
        let val = self.ecs.get_mut::<T>(entity).map(|v| v.into_inner())?;
        self.tick_dirty.mark_hash_dirty_handle(handle);
        if let Some(&flags) = self
            .registry
            .component_epoch_flags_by_type
            .get(&TypeId::of::<T>())
        {
            self.epochs.bump_component_flags(flags);
            if (flags & crate::registry::epoch_flags::PHYSICS3D) != 0 {
                self.physics3d_dirty_log
                    .record(self.epochs.physics3d_mutation, handle);
            }
            if (flags & crate::registry::epoch_flags::PHYSICS2D) != 0 {
                self.physics2d_dirty_log
                    .record(self.epochs.physics2d_mutation, handle);
            }
        }
        Some(val)
    }
    /// Returns true if entity `id` currently holds the registered component `name`.
    pub fn has_component_named(&self, id: &str, name: &str) -> bool {
        let Some(binding) = self.registry.components.get(name) else {
            return false;
        };
        let Some(entity) = self.entities.ecs_entity(id) else {
            return false;
        };
        (binding.read)(&self.ecs, entity).is_some()
    }
    /// Read one component from the current entity using the scene's checked wire codec.
    ///
    /// A registered component absent from an existing entity returns `None`. An
    /// encoded JSON null is `Some(Value::Null)`. Unknown names and IDs are errors.
    /// This observes only the requested value and does not validate or hash the world.
    pub fn component_json(&self, id: &str, name: &str) -> Result<Option<Value>, String> {
        let binding = self
            .registry
            .components
            .get(name)
            .ok_or_else(|| format!("Unknown component {name}"))?;
        let entity = self
            .entities
            .ecs_entity(id)
            .ok_or_else(|| format!("Unknown entity {id}"))?;
        (binding.encode_checked)(&self.ecs, entity, name)
    }

    /// Read a batch of `(entity_id, component_name)` pairs using the exact same wire-checked
    /// encoder as `component_json`, returning `Ok(None)` for absent components on live entities.
    pub fn checked_components_batch(
        &self,
        requests: &[(&str, &str)],
    ) -> Result<Vec<Option<Value>>, String> {
        let mut results = Vec::with_capacity(requests.len());
        let mut last_entity: Option<(&str, Entity)> = None;
        let mut last_binding: Option<(&str, &ComponentBinding)> = None;
        for &(id, name) in requests {
            let binding = match last_binding {
                Some((cached_name, cached_binding)) if cached_name == name => cached_binding,
                _ => {
                    let found = self
                        .registry
                        .components
                        .get(name)
                        .ok_or_else(|| format!("Unknown component {name}"))?;
                    last_binding = Some((name, found));
                    found
                }
            };
            let entity = match last_entity {
                Some((cached_id, cached_entity)) if cached_id == id => cached_entity,
                _ => {
                    let entity = self
                        .entities
                        .ecs_entity(id)
                        .ok_or_else(|| format!("Unknown entity {id}"))?;
                    last_entity = Some((id, entity));
                    entity
                }
            };
            results.push((binding.encode_checked)(&self.ecs, entity, name)?);
        }
        Ok(results)
    }

    #[inline]
    pub(crate) fn resource_slot_by_name(&self, name: &str) -> Option<usize> {
        self.registry.resource_indices_by_name.get(name).copied()
    }

    #[inline]
    pub(crate) fn resource_by_name(&self, name: &str) -> Option<&dyn Any> {
        let slot = self.resource_slot_by_name(name)?;
        self.resources
            .get(slot)
            .map(|value| value.as_ref() as &dyn Any)
    }

    #[inline]
    pub(crate) fn replace_resource_by_name(
        &mut self,
        name: &str,
        value: Box<dyn Any + Send + Sync>,
    ) -> Option<Box<dyn Any + Send + Sync>> {
        let slot = self.resource_slot_by_name(name)?;
        self.tick_dirty.bump_resource_version(slot);
        self.bump_resource_epoch_slot(slot);
        self.resources
            .get_mut(slot)
            .map(|existing| std::mem::replace(existing, value))
    }

    fn resource_binding(&self, name: &str) -> Result<(&ResourceBinding, &dyn Any), String> {
        let binding = self
            .registry
            .resources
            .get(name)
            .ok_or_else(|| format!("Unknown resource {name}"))?;
        let resource = self
            .resource_by_name(name)
            .ok_or_else(|| format!("Missing resource {name}"))?;
        Ok((binding, resource))
    }

    /// Serialize one registered resource for local use without checking its wire format.
    pub fn resource_json(&self, name: &str) -> Result<Value, String> {
        let (binding, resource) = self.resource_binding(name)?;
        (binding.encode)(resource)
    }

    /// Resolve one or more RFC 6901 JSON pointers against a registered resource via a single
    /// zero-DOM streaming `Serialize` pass, allocating `serde_json::Value` ONLY at matched
    /// target nodes instead of serializing the entire resource to a JSON tree.
    pub fn read_resource_pointers(
        &self,
        name: &str,
        pointers: &[&str],
    ) -> Result<Vec<Option<Value>>, String> {
        let (binding, resource) = self.resource_binding(name)?;
        (binding.read_pointers)(resource, pointers)
    }

    /// Read one resource with the same numeric and decode checks as a snapshot.
    /// This runs no semantic validators and reads no other resources or components.
    pub fn checked_resource_json(&self, name: &str) -> Result<Value, String> {
        let (binding, resource) = self.resource_binding(name)?;
        binding.encode_checked(name, resource)
    }

    /// Encode only one declared resource scope, avoiding unrelated backend state.
    /// Transfer rejects invalid or nonroundtrippable values before candidate work.
    pub fn resource_values_with_scope(
        &self,
        scope: ResourceScope,
    ) -> Result<BTreeMap<String, Value>, String> {
        self.registry
            .resources
            .iter()
            .zip(&self.resources)
            .filter(|((_, binding), _)| binding.scope == scope)
            .map(|((name, binding), resource)| {
                let resource = resource.as_ref();
                (binding.validate)(resource)
                    .map_err(|error| format!("Resource {name}: {error}"))?;
                let value = binding.encode_checked(name, resource)?;
                Ok((name.clone(), value))
            })
            .collect()
    }
    pub fn has_action(&self, name: &str) -> bool {
        self.registry.actions.contains_key(name)
    }
    #[inline]
    pub fn resource<T: 'static>(&self) -> Option<&T> {
        let &slot = self
            .registry
            .resource_indices_by_type
            .get(&TypeId::of::<T>())?;
        self.resources.get(slot)?.downcast_ref()
    }
    #[inline]
    pub fn resource_mut<T: 'static>(&mut self) -> Option<&mut T> {
        let &slot = self
            .registry
            .resource_indices_by_type
            .get(&TypeId::of::<T>())?;
        self.tick_dirty.touch_resource(slot);
        self.bump_resource_epoch_slot(slot);
        if self.change_tracking_enabled() {
            let name = self.registry.resource_names_by_type[&TypeId::of::<T>()].clone();
            self.record_resource_change(&name);
        }
        self.resources.get_mut(slot)?.downcast_mut()
    }
    pub fn tick(&self) -> u64 {
        self.tick
    }
    /// Borrow the opt-in `engine.sprite_batches@1` resource if registered.
    pub fn sprite_batches(&self) -> Option<&SpriteBatches2d> {
        self.resource::<SpriteBatches2d>()
    }
    /// Mutably borrow the opt-in `engine.sprite_batches@1` resource if registered.
    pub fn sprite_batches_mut(&mut self) -> Option<&mut SpriteBatches2d> {
        self.resource_mut::<SpriteBatches2d>()
    }
    pub fn seed(&self) -> u64 {
        self.seed
    }
    /// Non-zero action values admitted on the previous gameplay tick (empty on tick 0).
    pub fn previous_actions(&self) -> &BTreeMap<String, f32> {
        if let Some(saved) = self.resource::<PreviousActions>() {
            &saved.actions
        } else {
            &self.previous_actions
        }
    }
    /// Previous gameplay tick's value for `name` (`0.0` if absent or on tick 0).
    pub fn previous_action(&self, name: &str) -> f32 {
        self.previous_actions().get(name).copied().unwrap_or(0.)
    }
    /// Rising-edge check: `input.action(name) > 0.5 && self.previous_action(name) <= 0.5`.
    pub fn action_pressed(&self, input: &InputState, name: &str) -> bool {
        input.pressed_since(self.previous_actions(), name)
    }
    /// Falling-edge check: `input.action(name) <= 0.5 && self.previous_action(name) > 0.5`.
    pub fn action_released(&self, input: &InputState, name: &str) -> bool {
        input.released_since(self.previous_actions(), name)
    }
    pub(crate) fn record_previous_actions(&mut self, actions: &BTreeMap<String, f32>) {
        // Zero-allocation steady-state check: held/noop ticks match existing non-zero actions.
        let matches_existing = |current: &BTreeMap<String, f32>| {
            current
                .iter()
                .eq(actions.iter().filter(|(_, value)| **value != 0.))
        };
        if let Some(saved) = self.resource::<PreviousActions>() {
            if matches_existing(&saved.actions) {
                return;
            }
            let target = &mut self.resource_mut::<PreviousActions>().unwrap().actions;
            sync_nonzero_actions(target, actions);
        } else if !matches_existing(&self.previous_actions) {
            sync_nonzero_actions(&mut self.previous_actions, actions);
        }
    }
    fn validate_typed_insert<T: Component<Mutability = Mutable> + Serialize>(
        &self,
        value: &T,
    ) -> Result<&String, String> {
        let name = self
            .registry
            .component_names_by_type
            .get(&TypeId::of::<T>())
            .ok_or("Unregistered component Rust type")?;
        let errors = if self.registry.model.can_validate_typed_component::<T>(name) {
            match canonical_hash::check_insert_wire(value)? {
                canonical_hash::InsertWireStatus::Clean => {
                    if let Some(errors) = self.registry.model.validate_typed_component(name, value)
                    {
                        errors
                    } else {
                        let encoded = serde_json::to_value(value).map_err(|e| e.to_string())?;
                        self.registry.model.validate_component(name, &encoded)
                    }
                }
                canonical_hash::InsertWireStatus::NeedsJsonFallback => {
                    let encoded = serde_json::to_value(value).map_err(|e| e.to_string())?;
                    self.registry.model.validate_component(name, &encoded)
                }
            }
        } else {
            let encoded = serde_json::to_value(value).map_err(|e| e.to_string())?;
            self.registry.model.validate_component(name, &encoded)
        };
        if !errors.is_empty() {
            return Err(serde_json::to_string(&errors).unwrap());
        }
        Ok(name)
    }
    pub fn insert<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        id: &str,
        value: T,
    ) -> Result<(), String> {
        let tracked_change = {
            let name = self.validate_typed_insert(&value)?;
            self.change_tracking_enabled().then(|| name.clone())
        };
        let (handle, entity) = self.entities.lookup(id).ok_or("Unknown entity")?;
        let existed = self.ecs.get::<T>(entity).is_some();
        self.ecs.entity_mut(entity).insert(value);
        if !existed {
            if let Some(comp_id) = self.ecs.components().get_id(TypeId::of::<T>()) {
                self.bump_topology_for_components(&[comp_id]);
            } else {
                self.bump_topology_token();
            }
            self.tick_dirty.record_structural_modified_handle(handle);
        } else {
            self.tick_dirty.mark_hash_dirty_handle(handle);
            self.bump_component_epoch_for_handle::<T>(handle);
        }
        self.invalidate_hierarchy_component_for::<T>(id, entity);
        if let Some(name) = tracked_change {
            let change = if existed {
                change_tracking::ChangeKind::ComponentChanged {
                    component: name.clone(),
                }
            } else {
                change_tracking::ChangeKind::ComponentAdded {
                    component: name.clone(),
                }
            };
            self.record_component_change(id, &name, change);
        }
        Ok(())
    }
    /// Insert component `T` on an entity identified by [`EntityHandle`] without string
    /// lookup/hashing. Validates wire format and component schema, updates topology or
    /// dirty/epoch flags cleanly, and records change tracking if enabled.
    pub fn insert_by_handle<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        handle: EntityHandle,
        value: T,
    ) -> Result<(), String> {
        let tracked_change = {
            let name = self.validate_typed_insert(&value)?;
            self.change_tracking_enabled().then(|| name.clone())
        };
        let entity = self
            .entities
            .ecs_by_handle(handle)
            .ok_or("Unknown entity")?;
        let existed = self.ecs.get::<T>(entity).is_some();
        self.ecs.entity_mut(entity).insert(value);
        if !existed {
            if let Some(comp_id) = self.ecs.components().get_id(TypeId::of::<T>()) {
                self.bump_topology_for_components(&[comp_id]);
            } else {
                self.bump_topology_token();
            }
            self.tick_dirty.record_structural_modified_handle(handle);
        } else {
            self.tick_dirty.mark_hash_dirty_handle(handle);
            self.bump_component_epoch_for_handle::<T>(handle);
        }
        self.invalidate_hierarchy_component_for::<T>("", entity);
        if let Some(name) = tracked_change {
            let id = self.entities.id_by_handle_live(handle).to_owned();
            let change = if existed {
                change_tracking::ChangeKind::ComponentChanged {
                    component: name.clone(),
                }
            } else {
                change_tracking::ChangeKind::ComponentAdded {
                    component: name.clone(),
                }
            };
            self.record_component_change(&id, &name, change);
        }
        Ok(())
    }
    /// Remove one registered typed component without despawning its entity.
    /// As with insert, systems may coordinate several edits before the engine
    /// validates the complete world at the tick/admission boundary. Callers must
    /// also release dependent subsystem authority and update required bindings.
    /// Returns false for an absent component; unknown entities/types are errors.
    pub fn remove_component<T: Component>(&mut self, id: &str) -> Result<bool, String> {
        if !self
            .registry
            .component_names_by_type
            .contains_key(&TypeId::of::<T>())
        {
            return Err("Unregistered component Rust type".into());
        }
        let (handle, entity) = self.entities.lookup(id).ok_or("Unknown entity")?;
        if self.ecs.get::<T>(entity).is_none() {
            return Ok(false);
        }
        let tracked_name = self
            .change_tracking_enabled()
            .then(|| self.registry.component_names_by_type[&TypeId::of::<T>()].clone());
        let comp_id = self.ecs.components().get_id(TypeId::of::<T>());
        self.ecs.entity_mut(entity).remove::<T>();
        if let Some(comp_id) = comp_id {
            self.bump_topology_for_components(&[comp_id]);
        } else {
            self.bump_topology_token();
        }
        self.tick_dirty.record_structural_modified_handle(handle);
        self.invalidate_hierarchy_component_for::<T>(id, entity);
        if let Some(name) = tracked_name {
            self.record_component_change(
                id,
                &name,
                change_tracking::ChangeKind::ComponentRemoved {
                    component: name.clone(),
                },
            );
        }
        self.mark_presentation_structure_change([id.to_owned()]);
        Ok(true)
    }
    pub fn emit(&mut self, kind: &str, entity_id: &str, other_id: Option<&str>, message: &str) {
        if self.events.len() == 256 {
            self.events.remove(0);
        }
        let event = GameEvent {
            tick: self.tick,
            kind: kind.into(),
            entity_id: entity_id.into(),
            other_id: other_id.map(str::to_owned),
            message: message.into(),
        };
        if let Some(observed) = &mut self.trace_events {
            if observed.len() < 256 {
                observed.push(event.clone());
            } else {
                self.trace_events_dropped += 1;
            }
        }
        self.events.push(event);
        self.events_emitted = self.events_emitted.saturating_add(1);
    }
    pub fn events(&self) -> &[GameEvent] {
        &self.events
    }
}

fn sync_nonzero_actions(target: &mut BTreeMap<String, f32>, actions: &BTreeMap<String, f32>) {
    target.retain(|name, _| actions.get(name).is_some_and(|v| *v != 0.));
    for (name, &value) in actions {
        if value != 0. {
            if let Some(slot) = target.get_mut(name) {
                *slot = value;
            } else {
                target.insert(name.clone(), value);
            }
        }
    }
}

#[cfg(test)]
mod component_write_accessor_tests {
    use crate::{
        EngineBuilder, InputState, Material, SystemDescriptor, Transform,
        change_tracking::{CHANGE_TRACKING, ChangeKind, ChangeTrackingPlugin},
    };
    use bevy_ecs::prelude::Component;
    use engine_model::{EntityDef, Scene};
    use serde::{Deserialize, Serialize};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
    struct MockBody3d {
        vx: f32,
    }

    #[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
    struct MockBody2d {
        vx: f32,
    }

    #[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
    struct DormantTag {
        flag: bool,
    }

    const E_ROOT: &str = "fa000000-0000-4000-8000-000000000001";
    const E_CHILD: &str = "fa000000-0000-4000-8000-000000000002";
    const E_OTHER: &str = "fa000000-0000-4000-8000-000000000003";

    fn build_parity_scene() -> Scene {
        Scene {
            schema_version: 1,
            id: "fa000000-0000-4000-8000-000000000000".into(),
            label: "ComponentWriteAccessor parity".into(),
            entities: BTreeMap::from([
                (
                    E_ROOT.into(),
                    EntityDef {
                        label: "root".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            ("engine.rigid_body3d@1".into(), json!({"vx": 1.0})),
                            ("engine.rigid_body2d@1".into(), json!({"vx": 2.0})),
                            (
                                "engine.material@1".into(),
                                json!({"color": [0.2, 0.3, 0.4], "roughness": 0.5, "metallic": 0.1}),
                            ),
                        ]),
                    },
                ),
                (
                    E_CHILD.into(),
                    EntityDef {
                        label: "child".into(),
                        parent: Some(E_ROOT.into()),
                        components: BTreeMap::from([(
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [1.0, 0.0, 0.0],
                                ..Default::default()
                            }),
                        )]),
                    },
                ),
                (
                    E_OTHER.into(),
                    EntityDef {
                        label: "other".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            ("engine.rigid_body3d@1".into(), json!({"vx": 5.0})),
                        ]),
                    },
                ),
            ]),
        }
    }

    fn base_builder() -> EngineBuilder {
        let mut b = EngineBuilder::new();
        b.register_component::<MockBody3d>("engine.rigid_body3d@1", json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<MockBody2d>("engine.rigid_body2d@1", json!({}), |_| Ok(()))
            .unwrap();
        b.register_component::<DormantTag>("test.dormant_tag@1", json!({}), |_| Ok(()))
            .unwrap();
        b
    }

    #[test]
    fn write_accessor_matches_get_mut_by_handle_epochs_dirty_logs_hierarchy_and_state_hash() {
        let mut b_acc = base_builder();
        b_acc
            .add_system(SystemDescriptor::new("move"), |world, ctx| {
                let h_root = world.entity_handle(E_ROOT).unwrap();
                let h_other = world.entity_handle(E_OTHER).unwrap();
                let h_child = world.entity_handle(E_CHILD).unwrap();
                // Prime hierarchy cache so we prove invalidation works identically.
                let _ = world.world_matrix(E_CHILD)?;
                let delta = (ctx.tick + 1) as f32 * 0.5;
                world.with_component_writer::<Transform, _>(|w| {
                    assert!(w.is_present());
                    assert!(w.get(h_root).is_some());
                    let t = w.get_mut(h_root).unwrap();
                    t.translation[0] += delta;
                    assert!(w.set(
                        h_other,
                        Transform {
                            translation: [0.0, delta, 0.0],
                            ..Default::default()
                        }
                    ));
                });
                world.with_component_writer::<MockBody3d, _>(|w| {
                    w.get_mut(h_root).unwrap().vx += 1.0;
                    assert!(w.get_mut(h_child).is_none());
                    assert!(!w.set(h_child, MockBody3d { vx: 0.0 }));
                });
                world.with_component_writer::<MockBody2d, _>(|w| {
                    w.get_mut(h_root).unwrap().vx += 2.0;
                });
                world.with_component_writer::<Material, _>(|w| {
                    w.get_mut(h_root).unwrap().roughness = 0.25 + (ctx.tick as f32) * 0.05;
                });
                // Dormant type must stay unregistered after acquiring an accessor.
                let mut dormant = world.component_write_accessor::<DormantTag>();
                assert!(!dormant.is_present());
                assert!(dormant.get(h_root).is_none());
                assert!(dormant.get_mut(h_root).is_none());
                assert!(!dormant.set(h_root, DormantTag { flag: true }));
                drop(dormant);
                assert!(!world.has_component_type::<DormantTag>());
                Ok(())
            })
            .unwrap();

        let mut b_ref = base_builder();
        b_ref
            .add_system(SystemDescriptor::new("move"), |world, ctx| {
                let h_root = world.entity_handle(E_ROOT).unwrap();
                let h_other = world.entity_handle(E_OTHER).unwrap();
                let _ = world.world_matrix(E_CHILD)?;
                let delta = (ctx.tick + 1) as f32 * 0.5;
                world
                    .get_mut_by_handle::<Transform>(h_root)
                    .unwrap()
                    .translation[0] += delta;
                *world.get_mut_by_handle::<Transform>(h_other).unwrap() = Transform {
                    translation: [0.0, delta, 0.0],
                    ..Default::default()
                };
                world.get_mut_by_handle::<MockBody3d>(h_root).unwrap().vx += 1.0;
                world.get_mut_by_handle::<MockBody2d>(h_root).unwrap().vx += 2.0;
                world
                    .get_mut_by_handle::<Material>(h_root)
                    .unwrap()
                    .roughness = 0.25 + (ctx.tick as f32) * 0.05;
                Ok(())
            })
            .unwrap();

        let scene = build_parity_scene();
        let mut eng_acc = b_acc.build(scene.clone(), 11).unwrap();
        let mut eng_ref = b_ref.build(scene, 11).unwrap();

        for tick in 0..8 {
            let p3d_acc_before = eng_acc.world().physics3d_mutation_epoch();
            let p2d_acc_before = eng_acc.world().physics2d_mutation_epoch();
            let asset_acc_before = eng_acc.world().asset_ref_epoch();

            eng_acc.step(InputState::default()).unwrap();
            eng_ref.step(InputState::default()).unwrap();

            assert_eq!(
                eng_acc.state_hash().unwrap(),
                eng_ref.state_hash().unwrap(),
                "state_hash diverged at tick {tick}"
            );
            assert_eq!(
                eng_acc.presentation_ref(),
                eng_ref.presentation_ref(),
                "presentation_ref diverged at tick {tick}"
            );
            assert_eq!(
                eng_acc.world().world_matrix(E_CHILD).unwrap(),
                eng_ref.world().world_matrix(E_CHILD).unwrap(),
                "child world_matrix hierarchy invalidation diverged at tick {tick}"
            );
            assert_eq!(
                eng_acc.world().physics3d_mutation_epoch(),
                eng_ref.world().physics3d_mutation_epoch(),
                "physics3d_mutation_epoch diverged at tick {tick}"
            );
            assert_eq!(
                eng_acc.world().physics2d_mutation_epoch(),
                eng_ref.world().physics2d_mutation_epoch(),
                "physics2d_mutation_epoch diverged at tick {tick}"
            );
            assert_eq!(
                eng_acc.world().asset_ref_epoch(),
                eng_ref.world().asset_ref_epoch(),
                "asset_ref_epoch diverged at tick {tick}"
            );
            assert!(eng_acc.world().physics3d_mutation_epoch() > p3d_acc_before);
            assert!(eng_acc.world().physics2d_mutation_epoch() > p2d_acc_before);
            assert!(eng_acc.world().asset_ref_epoch() > asset_acc_before);
            assert_eq!(
                eng_acc
                    .world()
                    .physics3d_dirty_handles_since(p3d_acc_before),
                eng_ref
                    .world()
                    .physics3d_dirty_handles_since(p3d_acc_before),
                "physics3d_dirty_log diverged at tick {tick}"
            );
            assert_eq!(
                eng_acc
                    .world()
                    .physics2d_dirty_handles_since(p2d_acc_before),
                eng_ref
                    .world()
                    .physics2d_dirty_handles_since(p2d_acc_before),
                "physics2d_dirty_log diverged at tick {tick}"
            );
        }
        assert_eq!(eng_acc.checkpoint().unwrap(), eng_ref.checkpoint().unwrap());
    }

    #[test]
    fn write_accessor_preserves_change_tracking_and_system_world_access_checks() {
        let mut b = base_builder();
        b.add_plugin(ChangeTrackingPlugin::default()).unwrap();
        b.add_checked_system(
            SystemDescriptor::new("checked_writer").writes("engine.transform3d@1"),
            |world, _| {
                let h = world
                    .component_write_accessor::<Transform>()?
                    .world
                    .entity_handle(E_ROOT)
                    .unwrap();
                let mut writer = world.component_write_accessor::<Transform>()?;
                writer.get_mut(h).unwrap().translation[0] += 1.0;
                drop(writer);
                // Undeclared write of Material must fail and latch access violation.
                assert!(world.component_write_accessor::<Material>().is_err());
                Ok(())
            },
        )
        .unwrap();
        let mut engine = b.build(build_parity_scene(), 5).unwrap();
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(
            err.contains("undeclared write of engine.material@1"),
            "unexpected error: {err}"
        );

        // Verify change-tracking journal records match `get_mut_by_handle`.
        let mut b2 = base_builder();
        b2.add_plugin(ChangeTrackingPlugin::default()).unwrap();
        b2.add_system(
            SystemDescriptor::new("tracked").writes(CHANGE_TRACKING),
            |world, _| {
                let h = world.entity_handle(E_ROOT).unwrap();
                world.with_component_writer::<Transform, _>(|w| {
                    w.get_mut(h).unwrap().translation[2] += 3.0;
                });
                Ok(())
            },
        )
        .unwrap();
        let mut eng2 = b2.build(build_parity_scene(), 5).unwrap();
        eng2 = eng2
            .edited_candidate(|w| {
                w.subscribe_changes("c1")?;
                Ok(())
            })
            .unwrap();
        eng2.step(InputState::default()).unwrap();
        let batch = eng2.world().read_change_cursor("c1").unwrap();
        assert!(batch.records.iter().any(|r| {
            r.entity_id.as_deref() == Some(E_ROOT)
                && matches!(
                    &r.change,
                    ChangeKind::ComponentChanged { component } if component == "engine.transform3d@1"
                )
        }));
    }
}

#[cfg(test)]
mod component_value_stamp_tests {
    use super::ComponentValuesStamp;
    use crate::{Engine, EngineBuilder, EngineWorld, InputState, Material, Mesh};
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, HashSet};

    const FIRST: &str = "fb000000-0000-4000-8000-000000000001";
    const SECOND: &str = "fb000000-0000-4000-8000-000000000002";

    fn names() -> Vec<String> {
        vec!["engine.material@1".into(), "engine.mesh@1".into()]
    }

    fn entity() -> Value {
        json!({"label":"entity","parent":null,"components":{
            "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
            "engine.mesh@1":{"asset":"a".repeat(64)},
            "engine.material@1":{"color":[0.2,0.3,0.4],"roughness":0.5,"metallic":0.1}
        }})
    }

    fn engine() -> Engine {
        EngineBuilder::new()
            .build(
                serde_json::from_value(
                    json!({"schema_version":1,"id":"fb000000-0000-4000-8000-000000000000",
                    "label":"Stamps","entities":{FIRST:entity(),SECOND:entity()}}),
                )
                .unwrap(),
                1,
            )
            .unwrap()
    }

    /// Encoded entities and their stamps, skipping the known stamps.
    fn visit(
        world: &EngineWorld,
        known: &HashSet<ComponentValuesStamp>,
    ) -> BTreeMap<String, Option<ComponentValuesStamp>> {
        let mut seen = BTreeMap::new();
        world
            .visit_changed_entity_components_json(
                &names(),
                |stamp| known.contains(&stamp),
                |id, stamp, _| {
                    seen.insert(id.to_owned(), stamp);
                    Ok(())
                },
            )
            .unwrap();
        seen
    }

    fn settled(world: &EngineWorld) -> HashSet<ComponentValuesStamp> {
        visit(world, &HashSet::new())
            .into_values()
            .map(|stamp| stamp.expect("settled stamp"))
            .collect()
    }

    #[test]
    fn component_value_stamps_never_match_after_a_change() {
        let mut engine = engine();
        let built = visit(engine.world(), &HashSet::new());
        assert_eq!(built.len(), 2);
        assert!(built.values().all(Option::is_none));

        engine.step(InputState::default()).unwrap();
        let known = settled(engine.world());
        assert_eq!(known.len(), 2);
        assert!(visit(engine.world(), &known).is_empty());

        // A write in the open tick has no stamp, also when repeated.
        for _ in 0..2 {
            engine.world.get_mut::<Mesh>(FIRST).unwrap().asset = "b".repeat(64);
            assert_eq!(
                visit(engine.world(), &known),
                BTreeMap::from([(FIRST.to_owned(), None)])
            );
        }
        engine.step(InputState::default()).unwrap();
        let written = visit(engine.world(), &known);
        assert_eq!(written.keys().collect::<Vec<_>>(), [FIRST]);
        assert!(written[FIRST].is_some());

        // Removing the component that is not the newest changes no remaining tick.
        let known = settled(engine.world());
        assert!(engine.world.remove_component::<Material>(FIRST).unwrap());
        assert_eq!(
            visit(engine.world(), &known).keys().collect::<Vec<_>>(),
            [FIRST]
        );

        engine.step(InputState::default()).unwrap();
        let known = settled(engine.world());
        engine.world.despawn(SECOND).unwrap();
        engine
            .world
            .spawn(SECOND, serde_json::from_value(entity()).unwrap())
            .unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(
            visit(engine.world(), &known).keys().collect::<Vec<_>>(),
            [SECOND]
        );

        // The plain visit still yields every entity with the listed wire values.
        let mut plain = Vec::new();
        engine
            .world()
            .visit_entity_components_json(&names(), |id, encoded| {
                plain.push((id.to_owned(), encoded.clone()));
                Ok(())
            })
            .unwrap();
        let expected = [FIRST, SECOND].map(|id| {
            let mut components = engine.world().encode_entity_checked(id).unwrap().components;
            components.retain(|name, _| names().contains(name));
            (id.to_owned(), components)
        });
        assert_eq!(plain, expected);
    }
}
