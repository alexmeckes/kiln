//! The per-step dirty set (reused by both periodic validation and dirty-row presentation).
//!
//! Component values: bevy_ecs change ticks. Every mutable path in this crate goes through
//! `Mut<T>` (`EngineWorld::get_mut`, typed `Write<T>` queries) or a bevy insert (insert,
//! spawn, pool reuse, batch staging), all of which stamp the world's current change tick,
//! even when the stored value is equal. Nothing else in the engine advances that tick, so
//! the boundary calls `World::increment_change_tick` itself: at every step boundary and on
//! every world it creates. A value is dirty when its change tick is newer than the boundary.
//!
//! A step during which the ECS world was replaced (entity-batch commit, a pause toggle or a
//! restore, which build a new world) treats every entity and resource as dirty: a boundary
//! tick of the old world means nothing in the new one.
//!
//! Structural changes are the ids passed to the presentation structure marks (spawn,
//! despawn, insert, remove, reparent, pools, batches). Resources: a per-step touched set
//! filled by `EngineWorld::resource_mut` (and so `SystemWorld::resource_mut`), the change
//! journal's internal borrow and every internal resource replacement.
//!
//! The set never enters state, a checkpoint or a hash. The step sequence is serial and
//! deterministic, so the set for the same tape is the same on native and Wasm.
use crate::*;
use bevy_ecs::{change_detection::Tick, component::ComponentId};

struct CachedCodec {
    component_id: ComponentId,
    ty: TypeId,
    name: String,
    encode_checked: fn(&EcsWorld, Entity, &str) -> Result<Option<Value>, String>,
    read: for<'world> fn(&'world EcsWorld, Entity) -> Option<&'world (dyn Any + Sync)>,
    runtime_eligible: Option<RuntimeComponentBinding>,
    live_validator: Option<engine_model::LiveComponentValidation>,
    can_validate_typed: bool,
    validate_typed_streaming: registry::ValidateTypedStreamingFn,
}

#[derive(Default)]
struct ArchetypeCodecCache {
    valid: bool,
    topology_token: Option<Arc<fast_snapshot::TopologyToken>>,
    archetype_count: usize,
    component_count: usize,
    entity_count: usize,
    total_present_count: usize,
    handle_to_pos: Vec<u32>,
    handle_to_pos_valid: bool,
    codecs: Vec<CachedCodec>,
    by_archetype: Vec<Vec<usize>>,
    populated: Vec<bool>,
}

#[derive(Clone, Copy)]
struct DirtyEntry {
    entity: Entity,
    entity_pos: usize,
    codec_idx: usize,
}

const MAX_TICK_DIRTY_SCRATCH_CAP: usize = engine_model::MAX_ENTITIES * 4;
const MAX_RESOURCE_NAME_POOL_LEN: usize = 64;
const MAX_RESOURCE_NAME_STRING_CAP: usize = 256;
const MAX_STRUCTURAL_DELTA_HANDLES: usize = 64;

pub(crate) struct TickDirty {
    boundary: Tick,
    world_swapped: bool,
    structural: BTreeSet<String>,
    touched: Vec<usize>,
    cache: ArchetypeCodecCache,
    dirty_scratch: Vec<DirtyEntry>,
    dirty_pos_scratch: Vec<(usize, Entity)>,
    dirty_codecs: Vec<bool>,
    resource_name_pool: Vec<String>,
    present_count: usize,
    dirty_entity_count: usize,
    component_write_count: u32,
    computed: bool,
    // Incremental canonical state_hash and validation tracking (never serialized or part of checkpoints).
    world_swap_epoch: u64,
    hash_step_seq: u64,
    scan_mark_seq: u64,
    mutation_seq: u64,
    prev_mutation_seq: u64,
    resource_versions: Vec<u64>,
    prev_hash_dirty_handles: Vec<u32>,
    prev_hash_needs_ecs_scan: bool,
    curr_hash_dirty_handles: Vec<u32>,
    curr_hash_dirty_bits: Vec<u64>,
    curr_hash_needs_ecs_scan: bool,
    // Compact per-tick structural delta logs for O(k) 1-spawn / 1-despawn handling.
    curr_spawned_handles: Vec<EntityHandle>,
    curr_despawned_handles: Vec<EntityHandle>,
    curr_structural_modified_handles: Vec<EntityHandle>,
    curr_structural_delta_overflow: bool,
    prev_spawned_handles: Vec<EntityHandle>,
    prev_despawned_handles: Vec<EntityHandle>,
    prev_structural_modified_handles: Vec<EntityHandle>,
    prev_structural_delta_overflow: bool,
}

impl TickDirty {
    /// A world just created: everything is dirty until its first boundary.
    pub(crate) fn new(ecs: &mut EcsWorld) -> Self {
        Self {
            boundary: ecs.increment_change_tick(),
            world_swapped: true,
            structural: BTreeSet::new(),
            touched: Vec::new(),
            cache: ArchetypeCodecCache::default(),
            dirty_scratch: Vec::new(),
            dirty_pos_scratch: Vec::new(),
            dirty_codecs: Vec::new(),
            resource_name_pool: Vec::new(),
            present_count: 0,
            dirty_entity_count: 0,
            component_write_count: 0,
            computed: false,
            world_swap_epoch: 1,
            hash_step_seq: 0,
            scan_mark_seq: 0,
            mutation_seq: 0,
            prev_mutation_seq: 0,
            resource_versions: Vec::new(),
            prev_hash_dirty_handles: Vec::new(),
            prev_hash_needs_ecs_scan: false,
            curr_hash_dirty_handles: Vec::new(),
            curr_hash_dirty_bits: Vec::new(),
            curr_hash_needs_ecs_scan: false,
            curr_spawned_handles: Vec::new(),
            curr_despawned_handles: Vec::new(),
            curr_structural_modified_handles: Vec::new(),
            curr_structural_delta_overflow: false,
            prev_spawned_handles: Vec::new(),
            prev_despawned_handles: Vec::new(),
            prev_structural_modified_handles: Vec::new(),
            prev_structural_delta_overflow: false,
        }
    }
    pub(crate) fn mark_world_swapped(&mut self) {
        self.world_swapped = true;
        self.cache.valid = false;
        self.computed = false;
        self.world_swap_epoch = self.world_swap_epoch.wrapping_add(1);
        self.scan_mark_seq = self.scan_mark_seq.wrapping_add(1);
        self.mutation_seq = self.mutation_seq.wrapping_add(1);
        self.curr_hash_needs_ecs_scan = true;
        self.curr_structural_delta_overflow = true;
    }
    #[inline]
    pub(crate) fn record_spawned_handle(&mut self, handle: EntityHandle) {
        self.mutation_seq = self.mutation_seq.wrapping_add(1);
        if self.curr_structural_delta_overflow {
            return;
        }
        if self.curr_spawned_handles.len()
            + self.curr_despawned_handles.len()
            + self.curr_structural_modified_handles.len()
            >= MAX_STRUCTURAL_DELTA_HANDLES
        {
            self.curr_structural_delta_overflow = true;
            self.curr_spawned_handles.clear();
            self.curr_despawned_handles.clear();
            self.curr_structural_modified_handles.clear();
        } else {
            self.curr_spawned_handles.push(handle);
        }
    }
    #[inline]
    pub(crate) fn record_despawned_handle(&mut self, handle: EntityHandle) {
        self.mutation_seq = self.mutation_seq.wrapping_add(1);
        if self.curr_structural_delta_overflow {
            return;
        }
        if self.curr_spawned_handles.len()
            + self.curr_despawned_handles.len()
            + self.curr_structural_modified_handles.len()
            >= MAX_STRUCTURAL_DELTA_HANDLES
        {
            self.curr_structural_delta_overflow = true;
            self.curr_spawned_handles.clear();
            self.curr_despawned_handles.clear();
            self.curr_structural_modified_handles.clear();
        } else {
            self.curr_despawned_handles.push(handle);
        }
    }
    #[inline]
    pub(crate) fn record_structural_modified_handle(&mut self, handle: EntityHandle) {
        self.mutation_seq = self.mutation_seq.wrapping_add(1);
        if self.curr_structural_delta_overflow {
            return;
        }
        if self.curr_spawned_handles.len()
            + self.curr_despawned_handles.len()
            + self.curr_structural_modified_handles.len()
            >= MAX_STRUCTURAL_DELTA_HANDLES
        {
            self.curr_structural_delta_overflow = true;
            self.curr_spawned_handles.clear();
            self.curr_despawned_handles.clear();
            self.curr_structural_modified_handles.clear();
        } else {
            self.curr_structural_modified_handles.push(handle);
        }
    }
    #[inline]
    pub(crate) fn curr_spawned_handles(&self) -> &[EntityHandle] {
        &self.curr_spawned_handles
    }
    #[inline]
    pub(crate) fn curr_despawned_handles(&self) -> &[EntityHandle] {
        &self.curr_despawned_handles
    }
    #[inline]
    pub(crate) fn curr_structural_modified_handles(&self) -> &[EntityHandle] {
        &self.curr_structural_modified_handles
    }
    #[inline]
    pub(crate) fn curr_structural_delta_overflow(&self) -> bool {
        self.curr_structural_delta_overflow
    }
    #[inline]
    pub(crate) fn prev_spawned_handles(&self) -> &[EntityHandle] {
        &self.prev_spawned_handles
    }
    #[inline]
    pub(crate) fn prev_despawned_handles(&self) -> &[EntityHandle] {
        &self.prev_despawned_handles
    }
    #[inline]
    pub(crate) fn prev_structural_modified_handles(&self) -> &[EntityHandle] {
        &self.prev_structural_modified_handles
    }
    #[inline]
    pub(crate) fn prev_structural_delta_overflow(&self) -> bool {
        self.prev_structural_delta_overflow
    }
    pub(crate) fn mark_structural(&mut self, ids: impl IntoIterator<Item = String>) {
        self.structural.extend(ids);
    }
    #[inline]
    pub(crate) fn structural_is_empty(&self) -> bool {
        self.structural.is_empty()
    }
    pub(crate) fn touch_resource(&mut self, slot: usize) {
        if !self.touched.contains(&slot) {
            self.touched.push(slot);
        }
        self.bump_resource_version(slot);
    }
    #[inline]
    pub(crate) fn bump_resource_version(&mut self, slot: usize) {
        if slot >= self.resource_versions.len() {
            self.resource_versions.resize(slot + 1, 1);
        }
        self.resource_versions[slot] = self.resource_versions[slot].wrapping_add(1);
    }
    #[inline]
    pub(crate) fn resource_version(&self, slot: usize) -> u64 {
        self.resource_versions.get(slot).copied().unwrap_or(1)
    }
    #[inline]
    pub(crate) fn mark_hash_dirty_handle(&mut self, handle: EntityHandle) {
        self.mark_hash_dirty_handle_writes(handle, 1);
    }
    #[inline]
    pub(crate) fn mark_hash_dirty_handle_writes(&mut self, handle: EntityHandle, writes: u32) {
        self.mutation_seq = self.mutation_seq.wrapping_add(1);
        self.component_write_count = self.component_write_count.saturating_add(writes);
        let idx = handle.index();
        let word = idx >> 6;
        let bit = 1u64 << (idx & 63);
        if word >= self.curr_hash_dirty_bits.len() {
            self.curr_hash_dirty_bits.resize(word + 1, 0);
        }
        if (self.curr_hash_dirty_bits[word] & bit) == 0 {
            self.curr_hash_dirty_bits[word] |= bit;
            self.curr_hash_dirty_handles.push(handle.raw());
        }
    }
    #[inline]
    pub(crate) fn world_swap_epoch(&self) -> u64 {
        self.world_swap_epoch
    }
    #[inline]
    pub(crate) fn hash_step_seq(&self) -> u64 {
        self.hash_step_seq
    }
    #[inline]
    pub(crate) fn scan_mark_seq(&self) -> u64 {
        self.scan_mark_seq
    }
    #[inline]
    pub(crate) fn mutation_seq(&self) -> u64 {
        self.mutation_seq
    }
    #[inline]
    pub(crate) fn prev_mutation_seq(&self) -> u64 {
        self.prev_mutation_seq
    }
    #[inline]
    pub(crate) fn prev_hash_dirty_handles(&self) -> &[u32] {
        &self.prev_hash_dirty_handles
    }
    #[inline]
    pub(crate) fn prev_hash_needs_ecs_scan(&self) -> bool {
        self.prev_hash_needs_ecs_scan
    }
    #[inline]
    pub(crate) fn curr_hash_dirty_handles(&self) -> &[u32] {
        &self.curr_hash_dirty_handles
    }
    #[inline]
    pub(crate) fn curr_hash_needs_ecs_scan(&self) -> bool {
        self.curr_hash_needs_ecs_scan
    }
}

/// Transient, non-serialized stamp capturing an [`EngineWorld`]'s current ECS
/// mutation sequence, swap epoch, and ABA-free topology identity. Used by
/// subsystem reconcilers to skip O(N) scans in O(1) when zero external
/// component/entity/topology mutations occurred since the previous pass.
#[derive(Clone, Default)]
pub struct WorldMutationStamp {
    topology_token: Option<Arc<fast_snapshot::TopologyToken>>,
    world_swap_epoch: u64,
    mutation_seq: u64,
}

impl WorldMutationStamp {
    #[inline]
    pub fn matches(&self, world: &EngineWorld) -> bool {
        self.topology_token
            .as_ref()
            .is_some_and(|tok| Arc::ptr_eq(tok, &world.topology_token))
            && self.world_swap_epoch == world.tick_dirty.world_swap_epoch()
            && self.mutation_seq == world.tick_dirty.mutation_seq()
    }

    #[inline]
    pub fn topology_matches(&self, world: &EngineWorld) -> bool {
        self.topology_token
            .as_ref()
            .is_some_and(|tok| Arc::ptr_eq(tok, &world.topology_token))
            && self.world_swap_epoch == world.tick_dirty.world_swap_epoch()
    }

    #[inline]
    pub fn swap_epoch(&self) -> u64 {
        self.world_swap_epoch
    }
}

/// What the latest step's component-local pass checked (O1 measurements). Diagnostics only.
#[doc(hidden)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComponentCheck {
    /// Changed (entity, component) values checked.
    pub components: usize,
    /// Registered component values present in the world.
    pub component_values: usize,
    /// Resource validators run, in registry name order.
    pub resources: Vec<String>,
    /// The ECS world was replaced during the step: every value was checked.
    pub world_swapped: bool,
}

/// One registered component value of the dirty set (read-only fallback for tests).
#[cfg(test)]
struct DirtyValue<'w> {
    id: &'w str,
    name: &'w str,
}

impl EngineWorld {
    /// Capture a transient stamp of the world's current ECS topology, swap epoch,
    /// and component mutation sequence. Never enters checkpoints or hashes.
    #[inline]
    pub fn world_mutation_stamp(&self) -> WorldMutationStamp {
        WorldMutationStamp {
            topology_token: Some(Arc::clone(&self.topology_token)),
            world_swap_epoch: self.tick_dirty.world_swap_epoch(),
            mutation_seq: self.tick_dirty.mutation_seq(),
        }
    }

    /// Transient monotonic version counter for resource `T` (never serialized).
    /// Advances on every `resource_mut::<T>()` or resource replacement.
    #[inline]
    pub fn resource_mutation_version<T: 'static>(&self) -> u64 {
        let Some(&slot) = self
            .registry
            .resource_indices_by_type
            .get(&TypeId::of::<T>())
        else {
            return 0;
        };
        self.tick_dirty.resource_version(slot)
    }

    /// Transient monotonic version counter for resource `name` (never serialized).
    /// Advances on every `resource_mut` or resource replacement for that slot.
    #[inline]
    pub fn resource_mutation_version_by_name(&self, name: &str) -> u64 {
        let Some(&slot) = self.registry.resource_indices_by_name.get(name) else {
            return 0;
        };
        self.tick_dirty.resource_version(slot)
    }

    /// Current monotonic ECS change tick (transient; never serialized).
    #[inline]
    pub fn ecs_change_tick(&self) -> u32 {
        self.ecs.read_change_tick().get()
    }

    /// Last ECS change tick at which component `T` on `handle` was added or mutated
    /// (transient; never serialized). Returns `None` if the entity or component is absent.
    #[inline]
    pub fn component_last_changed_by_handle<T: Component>(
        &self,
        handle: EntityHandle,
    ) -> Option<u32> {
        let entity = self.entities.ecs_by_handle(handle)?;
        self.ecs
            .entity(entity)
            .get_change_ticks::<T>()
            .map(|ticks| ticks.changed.get())
    }

    /// Close the step: later writes are newer than this boundary; the sets start empty.
    pub(crate) fn finish_tick_dirty(&mut self) {
        let dirty = &mut self.tick_dirty;
        dirty.boundary = self.ecs.increment_change_tick();
        dirty.world_swapped = false;
        dirty.structural.clear();
        dirty.touched.clear();
        dirty.dirty_scratch.clear();
        if dirty.dirty_scratch.capacity() > MAX_TICK_DIRTY_SCRATCH_CAP {
            dirty.dirty_scratch.shrink_to_fit();
        }
        dirty.dirty_codecs.fill(false);
        dirty.present_count = 0;
        dirty.dirty_entity_count = 0;
        dirty.component_write_count = 0;
        dirty.computed = false;
        for &raw in &dirty.curr_hash_dirty_handles {
            let word = (raw as usize) >> 6;
            if let Some(slot) = dirty.curr_hash_dirty_bits.get_mut(word) {
                *slot = 0;
            }
        }
        std::mem::swap(
            &mut dirty.prev_hash_dirty_handles,
            &mut dirty.curr_hash_dirty_handles,
        );
        dirty.curr_hash_dirty_handles.clear();
        if dirty.curr_hash_dirty_handles.capacity() > engine_model::MAX_ENTITIES {
            dirty.curr_hash_dirty_handles.shrink_to_fit();
        }
        dirty.prev_hash_needs_ecs_scan = dirty.curr_hash_needs_ecs_scan;
        dirty.curr_hash_needs_ecs_scan = false;
        std::mem::swap(
            &mut dirty.prev_spawned_handles,
            &mut dirty.curr_spawned_handles,
        );
        dirty.curr_spawned_handles.clear();
        std::mem::swap(
            &mut dirty.prev_despawned_handles,
            &mut dirty.curr_despawned_handles,
        );
        dirty.curr_despawned_handles.clear();
        std::mem::swap(
            &mut dirty.prev_structural_modified_handles,
            &mut dirty.curr_structural_modified_handles,
        );
        dirty.curr_structural_modified_handles.clear();
        dirty.prev_structural_delta_overflow = dirty.curr_structural_delta_overflow;
        dirty.curr_structural_delta_overflow = false;
        dirty.prev_mutation_seq = dirty.mutation_seq;
        dirty.hash_step_seq = dirty.hash_step_seq.wrapping_add(1);
        self.finish_physics_dirty_logs();
    }

    pub(crate) fn has_computed_dirty(&self) -> bool {
        self.tick_dirty.computed
    }

    /// Compute the step's dirty set once into reused scratch buffers, caching registered
    /// component membership per archetype and handle positions until topology changes
    /// or the world swaps. On steady-state ticks with no ECS-wide write queries, scans
    /// only the O(dirty) handles mutated during this step.
    pub(crate) fn compute_dirty_values(&mut self) {
        let all = self.tick_dirty.world_swapped;
        let boundary = self.tick_dirty.boundary;
        let this_run = self.ecs.read_change_tick();
        let archetype_count = self.ecs.archetypes().len();
        let component_count = self.ecs.components().len();
        let entity_count = self.entities.len();
        let topology_matches = self
            .tick_dirty
            .cache
            .topology_token
            .as_ref()
            .is_some_and(|tok| Arc::ptr_eq(tok, &self.topology_token));
        let cache = &mut self.tick_dirty.cache;
        let cache_fresh = cache.valid
            && topology_matches
            && cache.archetype_count == archetype_count
            && cache.component_count == component_count
            && cache.entity_count == entity_count;
        // Small structural delta fast path: when only a few entities spawned/despawned/changed
        // components and no new Bevy component type appeared, keep `cache.codecs` and existing
        // archetype membership entries intact and resolve ONLY the O(k) dirty/spawned/modified
        // handles in O(k log N) instead of wiping caches and scanning all N entities!
        let small_structural_delta = !cache_fresh
            && cache.valid
            && !all
            && !self.tick_dirty.curr_hash_needs_ecs_scan
            && !self.tick_dirty.curr_structural_delta_overflow
            && cache.component_count == component_count;
        if small_structural_delta {
            if cache.by_archetype.len() < archetype_count {
                cache.by_archetype.resize_with(archetype_count, Vec::new);
            }
            if cache.populated.len() < archetype_count {
                cache.populated.resize(archetype_count, false);
            }
            cache.topology_token = Some(Arc::clone(&self.topology_token));
            cache.archetype_count = archetype_count;
            cache.entity_count = entity_count;
            cache.handle_to_pos_valid = false;
            // Recompute exact total registered component value count in O(archetypes).
            let mut present = 0usize;
            for archetype in self.ecs.archetypes().iter() {
                if archetype.is_empty() {
                    continue;
                }
                let arch_idx = archetype.id().index();
                if !cache.populated[arch_idx] {
                    let members = &mut cache.by_archetype[arch_idx];
                    members.clear();
                    for (codec_idx, codec) in cache.codecs.iter().enumerate() {
                        if archetype.contains(codec.component_id) {
                            members.push(codec_idx);
                        }
                    }
                    cache.populated[arch_idx] = true;
                }
                present += (archetype.len() as usize) * cache.by_archetype[arch_idx].len();
            }
            cache.total_present_count = present;
        } else if !cache_fresh {
            cache.codecs.clear();
            for (name, binding) in &self.registry.components {
                if let Some(component_id) = self.ecs.components().get_id(binding.ty) {
                    let runtime_eligible = binding
                        .runtime_eligible
                        .as_ref()
                        .filter(|adapter| {
                            self.registry.model.runtime_validation_type(name) == Some(binding.ty)
                                && self.registry.model.runtime_component_registration_matches(
                                    name,
                                    &adapter.registration,
                                )
                        })
                        .cloned();
                    let live_validator = runtime_eligible
                        .as_ref()
                        .and_then(|_| self.registry.model.live_component_validator(name).cloned());
                    let can_validate_typed =
                        (binding.can_validate_typed)(&self.registry.model, name);
                    cache.codecs.push(CachedCodec {
                        component_id,
                        ty: binding.ty,
                        name: name.clone(),
                        encode_checked: binding.encode_checked,
                        read: binding.read,
                        runtime_eligible,
                        live_validator,
                        can_validate_typed,
                        validate_typed_streaming: binding.validate_typed_streaming,
                    });
                }
            }
            if cache.by_archetype.len() < archetype_count {
                cache.by_archetype.resize_with(archetype_count, Vec::new);
            }
            cache.populated.clear();
            cache.populated.resize(archetype_count, false);
            cache.handle_to_pos.clear();
            cache
                .handle_to_pos
                .resize(self.entities.slot_capacity(), u32::MAX);
            for (pos, &handle) in self.entities.ordered_handles().iter().enumerate() {
                cache.handle_to_pos[handle.index()] = pos as u32;
            }
            cache.handle_to_pos_valid = true;
            cache.topology_token = Some(Arc::clone(&self.topology_token));
            cache.archetype_count = archetype_count;
            cache.component_count = component_count;
            cache.entity_count = entity_count;
            cache.total_present_count = 0;
            cache.valid = true;
        }
        let ordered_entities = self.entities.ordered_ecs();
        let dirty = &mut self.tick_dirty.dirty_scratch;
        dirty.clear();
        let dirty_codecs = &mut self.tick_dirty.dirty_codecs;
        dirty_codecs.clear();
        dirty_codecs.resize(cache.codecs.len(), false);
        let can_use_dirty_log = (cache_fresh || small_structural_delta)
            && !all
            && !self.tick_dirty.curr_hash_needs_ecs_scan
            && (small_structural_delta || self.tick_dirty.structural.is_empty());
        if can_use_dirty_log {
            let pos_buf = &mut self.tick_dirty.dirty_pos_scratch;
            pos_buf.clear();
            if cache.handle_to_pos_valid && !small_structural_delta {
                for &raw in &self.tick_dirty.curr_hash_dirty_handles {
                    if let Some(&pos) = cache.handle_to_pos.get(raw as usize)
                        && pos != u32::MAX
                    {
                        let pos_usize = pos as usize;
                        pos_buf.push((pos_usize, ordered_entities[pos_usize]));
                    }
                }
            } else {
                for &raw in &self.tick_dirty.curr_hash_dirty_handles {
                    let handle = EntityHandle(raw);
                    if let Some(pos_usize) = self.entities.position_of_handle(handle) {
                        pos_buf.push((pos_usize, ordered_entities[pos_usize]));
                    }
                }
                for &handle in self
                    .tick_dirty
                    .curr_spawned_handles
                    .iter()
                    .chain(&self.tick_dirty.curr_structural_modified_handles)
                {
                    if let Some(pos_usize) = self.entities.position_of_handle(handle) {
                        pos_buf.push((pos_usize, ordered_entities[pos_usize]));
                    }
                }
            }
            if pos_buf.len() > 1 {
                pos_buf.sort_unstable_by_key(|&(pos, _)| pos);
                pos_buf.dedup_by_key(|entry| entry.0);
            }
            let mut dirty_entities = 0usize;
            for &(entity_pos, ent) in pos_buf.iter() {
                let entity = self.ecs.entity(ent);
                let archetype = entity.archetype();
                let arch_idx = archetype.id().index();
                if !cache.populated[arch_idx] {
                    let members = &mut cache.by_archetype[arch_idx];
                    members.clear();
                    for (codec_idx, codec) in cache.codecs.iter().enumerate() {
                        if archetype.contains(codec.component_id) {
                            members.push(codec_idx);
                        }
                    }
                    cache.populated[arch_idx] = true;
                }
                let members = &cache.by_archetype[arch_idx];
                let before = dirty.len();
                for &codec_idx in members {
                    let component = cache.codecs[codec_idx].component_id;
                    if entity
                        .get_change_ticks_by_id(component)
                        .is_some_and(|ticks| ticks.is_changed(boundary, this_run))
                    {
                        dirty_codecs[codec_idx] = true;
                        dirty.push(DirtyEntry {
                            entity: ent,
                            entity_pos,
                            codec_idx,
                        });
                    }
                }
                if dirty.len() > before {
                    dirty_entities += 1;
                }
            }
            self.tick_dirty.present_count = cache.total_present_count;
            self.tick_dirty.dirty_entity_count = dirty_entities;
            self.tick_dirty.computed = true;
            return;
        }
        let mut present = 0usize;
        let mut dirty_entities = 0usize;
        if all {
            for (entity_pos, &ent) in ordered_entities.iter().enumerate() {
                let entity = self.ecs.entity(ent);
                let archetype = entity.archetype();
                let arch_idx = archetype.id().index();
                if !cache.populated[arch_idx] {
                    let members = &mut cache.by_archetype[arch_idx];
                    members.clear();
                    for (codec_idx, codec) in cache.codecs.iter().enumerate() {
                        if archetype.contains(codec.component_id) {
                            members.push(codec_idx);
                        }
                    }
                    cache.populated[arch_idx] = true;
                }
                let members = &cache.by_archetype[arch_idx];
                present += members.len();
                if !members.is_empty() {
                    dirty_entities += 1;
                }
                for &codec_idx in members {
                    dirty_codecs[codec_idx] = true;
                    dirty.push(DirtyEntry {
                        entity: ent,
                        entity_pos,
                        codec_idx,
                    });
                }
            }
        } else {
            for (entity_pos, &ent) in ordered_entities.iter().enumerate() {
                let entity = self.ecs.entity(ent);
                let archetype = entity.archetype();
                let arch_idx = archetype.id().index();
                if !cache.populated[arch_idx] {
                    let members = &mut cache.by_archetype[arch_idx];
                    members.clear();
                    for (codec_idx, codec) in cache.codecs.iter().enumerate() {
                        if archetype.contains(codec.component_id) {
                            members.push(codec_idx);
                        }
                    }
                    cache.populated[arch_idx] = true;
                }
                let members = &cache.by_archetype[arch_idx];
                present += members.len();
                let before = dirty.len();
                for &codec_idx in members {
                    let component = cache.codecs[codec_idx].component_id;
                    if entity
                        .get_change_ticks_by_id(component)
                        .is_some_and(|ticks| ticks.is_changed(boundary, this_run))
                    {
                        dirty_codecs[codec_idx] = true;
                        dirty.push(DirtyEntry {
                            entity: ent,
                            entity_pos,
                            codec_idx,
                        });
                    }
                }
                if dirty.len() > before {
                    dirty_entities += 1;
                }
            }
        }
        cache.total_present_count = present;
        self.tick_dirty.present_count = present;
        self.tick_dirty.dirty_entity_count = dirty_entities;
        self.tick_dirty.computed = true;
    }

    /// O(1) snapshot of the current step's dirty-write counters captured before
    /// `finish_tick_dirty()` clears the tick buffers. Performs zero heap allocations.
    #[inline]
    pub(crate) fn tick_dirty_stats(&self) -> profiling::TickDirtyStats {
        let entity_count = self.entities.len().min(u32::MAX as usize) as u32;
        let structural_changes = self.tick_dirty.structural.len().min(u16::MAX as usize) as u16;
        let dirty_resources = if self.tick_dirty.world_swapped {
            self.registry.resources.len()
        } else {
            self.tick_dirty.touched.len()
        }
        .min(u16::MAX as usize) as u16;
        let (dirty_entities, dirty_components) = if self.tick_dirty.computed {
            let entities = if self.tick_dirty.world_swapped {
                entity_count
            } else {
                self.tick_dirty.dirty_entity_count.min(u32::MAX as usize) as u32
            };
            let components = self.tick_dirty.dirty_scratch.len().min(u32::MAX as usize) as u32;
            (entities, components)
        } else if self.tick_dirty.world_swapped {
            let components = self
                .tick_dirty
                .cache
                .total_present_count
                .min(u32::MAX as usize) as u32;
            (entity_count, components)
        } else {
            let entities = self
                .tick_dirty
                .curr_hash_dirty_handles
                .len()
                .max(self.tick_dirty.structural.len())
                .min(self.entities.len())
                .min(u32::MAX as usize) as u32;
            let components = self.tick_dirty.component_write_count.max(entities);
            (entities, components)
        };
        profiling::TickDirtyStats {
            dirty_entities,
            dirty_components,
            dirty_resources,
            structural_changes,
            entity_count,
        }
    }

    /// O(codecs) zero-allocation check for whether a registered component name was dirtied this step.
    pub(crate) fn is_component_dirty_by_name(&self, name: &str) -> bool {
        debug_assert!(
            self.tick_dirty.computed,
            "compute_dirty_values must run before reading is_component_dirty_by_name"
        );
        self.tick_dirty
            .cache
            .codecs
            .iter()
            .enumerate()
            .any(|(idx, codec)| self.tick_dirty.dirty_codecs[idx] && codec.name == name)
    }

    /// O(1) zero-allocation check for whether a registered resource name was touched this step.
    pub(crate) fn is_resource_touched_by_name(&self, name: &str) -> bool {
        let Some(&slot) = self.registry.resource_indices_by_name.get(name) else {
            return false;
        };
        self.tick_dirty.world_swapped || self.tick_dirty.touched.contains(&slot)
    }

    /// Borrow the already-computed step dirty `(entity, entity_pos, component TypeId, name)`
    /// tuples in sorted entity-position then registry name order without touching
    /// `RuntimeEntityId` or `self.entities`.
    pub(crate) fn computed_dirty_entries(
        &self,
    ) -> impl ExactSizeIterator<Item = (Entity, usize, TypeId, &str)> {
        debug_assert!(
            self.tick_dirty.computed,
            "compute_dirty_values must run before reading computed_dirty_entries"
        );
        self.tick_dirty.dirty_scratch.iter().map(|entry| {
            let codec = &self.tick_dirty.cache.codecs[entry.codec_idx];
            (
                entry.entity,
                entry.entity_pos,
                codec.ty,
                codec.name.as_str(),
            )
        })
    }

    /// Borrow the already-computed step dirty `(entity id, component name)` pairs in
    /// entity id then registry name order without rescanning the world.
    pub(crate) fn computed_dirty_components(&self) -> impl Iterator<Item = (&str, &str)> {
        debug_assert!(
            self.tick_dirty.computed,
            "compute_dirty_values must run before reading computed_dirty_components"
        );
        self.tick_dirty.dirty_scratch.iter().map(|entry| {
            let id = self
                .ecs
                .get::<typed_queries::RuntimeEntityId>(entry.entity)
                .expect("Live entity has RuntimeEntityId")
                .id
                .as_ref();
            let name = self.tick_dirty.cache.codecs[entry.codec_idx].name.as_str();
            (id, name)
        })
    }

    /// Read-only scan for test helpers that inspect `&EngineWorld` directly.
    #[cfg(test)]
    fn dirty_values_readonly(&self) -> Vec<DirtyValue<'_>> {
        let all = self.tick_dirty.world_swapped;
        let boundary = self.tick_dirty.boundary;
        let this_run = self.ecs.read_change_tick();
        let codecs: Vec<(ComponentId, &str)> = self
            .registry
            .components
            .iter()
            .filter_map(|(name, binding)| {
                self.ecs
                    .components()
                    .get_id(binding.ty)
                    .map(|id| (id, name.as_str()))
            })
            .collect();
        let mut by_archetype = BTreeMap::new();
        let mut dirty = Vec::new();
        for (id, meta) in &self.entities {
            let entity = self.ecs.entity(meta.entity);
            let archetype = entity.archetype();
            let members = by_archetype.entry(archetype.id()).or_insert_with(|| {
                codecs
                    .iter()
                    .filter(|(component, _)| archetype.contains(*component))
                    .copied()
                    .collect::<Vec<_>>()
            });
            for &(component, name) in members.iter() {
                let changed = all
                    || entity
                        .get_change_ticks_by_id(component)
                        .is_some_and(|ticks| ticks.is_changed(boundary, this_run));
                if changed {
                    dirty.push(DirtyValue { id, name });
                }
            }
        }
        dirty
    }

    /// (entity id, component name) for every changed registered value since the previous
    /// step boundary; every value after a world swap.
    #[cfg(test)]
    pub(crate) fn changed_components(&self) -> impl Iterator<Item = (&str, &str)> {
        self.dirty_values_readonly()
            .into_iter()
            .map(|value| (value.id, value.name))
    }

    /// Entities with a changed registered value or a structural mark since the previous
    /// boundary that still exist, in id order; every entity after a world swap.
    #[cfg(test)]
    pub(crate) fn changed_entities(&self) -> impl Iterator<Item = &str> {
        let mut ids: BTreeSet<&str> = self.changed_components().map(|(id, _)| id).collect();
        if self.tick_dirty.world_swapped {
            ids.extend(self.entities.keys());
        }
        ids.extend(
            self.tick_dirty
                .structural
                .iter()
                .map(String::as_str)
                .filter(|id| self.contains(id)),
        );
        ids.into_iter()
    }

    /// Ids marked by a structural change since the previous boundary, including despawned ids.
    pub(crate) fn structural_changes(&self) -> impl Iterator<Item = &str> {
        self.tick_dirty.structural.iter().map(String::as_str)
    }

    /// Dense resource slot indices touched since the previous boundary (unsorted).
    #[inline]
    pub(crate) fn touched_resource_slots(&self) -> &[usize] {
        &self.tick_dirty.touched
    }

    /// Registered resources mutably borrowed or replaced since the previous boundary (all of
    /// them after a world swap), in registry name order.
    #[cfg(test)]
    pub(crate) fn touched_resources(&self) -> impl Iterator<Item = &str> {
        let all = self.tick_dirty.world_swapped;
        self.registry
            .resources
            .keys()
            .enumerate()
            .filter(move |(slot, _)| all || self.tick_dirty.touched.contains(slot))
            .map(|(_, name)| name.as_str())
    }

    pub(crate) fn world_swapped(&self) -> bool {
        self.tick_dirty.world_swapped
    }

    /// Component-local validation (decision 2.3): for each changed value exactly Full's
    /// per-value path, `encode` -> `validate_wire_numbers` -> `validate_component`, with no
    /// decode and no other check; then each touched resource's registered validator. Every
    /// check here is one `EngineWorld::validate` also runs on the same value, so a failure
    /// here implies a Full failure at the same step.
    pub(crate) fn validate_changed(&mut self, report: &mut ComponentCheck) -> Result<(), String> {
        self.compute_dirty_values();
        report.components = self.tick_dirty.dirty_scratch.len();
        report.component_values = self.tick_dirty.present_count;
        report.world_swapped = self.tick_dirty.world_swapped;
        for mut old in report.resources.drain(..) {
            if self.tick_dirty.resource_name_pool.len() < MAX_RESOURCE_NAME_POOL_LEN
                && old.capacity() <= MAX_RESOURCE_NAME_STRING_CAP
            {
                old.clear();
                self.tick_dirty.resource_name_pool.push(old);
            }
        }
        if !self.tick_dirty.dirty_scratch.is_empty() {
            const PARALLEL_COMPONENT_VALIDATION_THRESHOLD: usize = 512;
            const PARALLEL_COMPONENT_VALIDATION_MIN_CHUNK: usize = 64;
            let mut fast_all_ok = false;
            if self.tick_dirty.dirty_scratch.len() >= PARALLEL_COMPONENT_VALIDATION_THRESHOLD
                && parallel::worker_count() > 1
            {
                let ecs = &self.ecs;
                let codecs = &self.tick_dirty.cache.codecs;
                let entries = &self.tick_dirty.dirty_scratch;
                let all_fast_eligible = codecs.iter().enumerate().all(|(idx, codec)| {
                    !self.tick_dirty.dirty_codecs[idx]
                        || (codec.live_validator.is_some()
                            && codec
                                .runtime_eligible
                                .as_ref()
                                .is_some_and(|a| a.fast_kind != FastLiveKind::Generic))
                });
                if all_fast_eligible {
                    let chunks: Vec<bool> = parallel::map_chunks(
                        entries.len(),
                        PARALLEL_COMPONENT_VALIDATION_MIN_CHUNK,
                        |range| {
                            let mut last_valid_texture: Option<&str> = None;
                            let mut last_valid_program: Option<&str> = None;
                            let mut last_valid_mesh: Option<&str> = None;
                            for entry in &entries[range] {
                                let codec = &codecs[entry.codec_idx];
                                let Some(adapter) = &codec.runtime_eligible else {
                                    return false;
                                };
                                let ok = match adapter.fast_kind {
                                    FastLiveKind::BuiltinTransform => ecs
                                        .get::<Transform>(entry.entity)
                                        .is_some_and(is_valid_builtin_transform),
                                    FastLiveKind::BuiltinShape => ecs
                                        .get::<Shape>(entry.entity)
                                        .is_some_and(is_valid_builtin_shape),
                                    FastLiveKind::BuiltinSprite => {
                                        ecs.get::<Sprite>(entry.entity).is_some_and(|s| {
                                            is_valid_builtin_sprite(s, &mut last_valid_texture)
                                        })
                                    }
                                    FastLiveKind::BuiltinSurface => {
                                        ecs.get::<Surface>(entry.entity).is_some_and(|s| {
                                            is_valid_builtin_surface(s, &mut last_valid_program)
                                        })
                                    }
                                    FastLiveKind::BuiltinPresentation => ecs
                                        .get::<Presentation>(entry.entity)
                                        .is_some_and(|p| p.role.len() <= 96),
                                    FastLiveKind::BuiltinMaterial => {
                                        ecs.get::<Material>(entry.entity).is_some_and(|m| {
                                            is_valid_builtin_material(m, &mut last_valid_texture)
                                                .is_some()
                                        })
                                    }
                                    FastLiveKind::BuiltinMesh => {
                                        ecs.get::<Mesh>(entry.entity).is_some_and(|m| {
                                            is_valid_builtin_mesh(m, &mut last_valid_mesh)
                                        })
                                    }
                                    FastLiveKind::Generic => false,
                                };
                                if !ok {
                                    return false;
                                }
                            }
                            true
                        },
                    );
                    fast_all_ok = chunks.into_iter().all(|ok| ok);
                }
            }
            if !fast_all_ok {
                let mut last_valid_texture: Option<&str> = None;
                let mut last_valid_program: Option<&str> = None;
                let mut last_valid_mesh: Option<&str> = None;
                for entry in &self.tick_dirty.dirty_scratch {
                    let codec = &self.tick_dirty.cache.codecs[entry.codec_idx];
                    if let Some(adapter) = &codec.runtime_eligible
                        && codec.live_validator.is_some()
                    {
                        match adapter.fast_kind {
                            FastLiveKind::BuiltinTransform => {
                                if let Some(t) = self.ecs.get::<Transform>(entry.entity)
                                    && is_valid_builtin_transform(t)
                                {
                                    continue;
                                }
                            }
                            FastLiveKind::BuiltinShape => {
                                if let Some(s) = self.ecs.get::<Shape>(entry.entity)
                                    && is_valid_builtin_shape(s)
                                {
                                    continue;
                                }
                            }
                            FastLiveKind::BuiltinSprite => {
                                if let Some(s) = self.ecs.get::<Sprite>(entry.entity)
                                    && is_valid_builtin_sprite(s, &mut last_valid_texture)
                                {
                                    continue;
                                }
                            }
                            FastLiveKind::BuiltinSurface => {
                                if let Some(s) = self.ecs.get::<Surface>(entry.entity)
                                    && is_valid_builtin_surface(s, &mut last_valid_program)
                                {
                                    continue;
                                }
                            }
                            FastLiveKind::BuiltinPresentation => {
                                if let Some(p) = self.ecs.get::<Presentation>(entry.entity)
                                    && p.role.len() <= 96
                                {
                                    continue;
                                }
                            }
                            FastLiveKind::BuiltinMaterial => {
                                if let Some(m) = self.ecs.get::<Material>(entry.entity)
                                    && is_valid_builtin_material(m, &mut last_valid_texture)
                                        .is_some()
                                {
                                    continue;
                                }
                            }
                            FastLiveKind::BuiltinMesh => {
                                if let Some(m) = self.ecs.get::<Mesh>(entry.entity)
                                    && is_valid_builtin_mesh(m, &mut last_valid_mesh)
                                {
                                    continue;
                                }
                            }
                            FastLiveKind::Generic => {}
                        }
                    }
                    let errors = if let Some(adapter) = &codec.runtime_eligible
                        && let Some(validator) = codec.live_validator.as_ref()
                        && let Some(value) = (codec.read)(&self.ecs, entry.entity)
                        && (adapter.eligible)(value)
                        && let Some(errors) = validator.validate_at(value, "")
                    {
                        errors
                    } else if codec.can_validate_typed
                        && let Some(errors) = (codec.validate_typed_streaming)(
                            &self.ecs,
                            entry.entity,
                            &self.registry.model,
                            &codec.name,
                        )?
                    {
                        errors
                    } else if let Some(encoded) =
                        (codec.encode_checked)(&self.ecs, entry.entity, &codec.name)?
                    {
                        self.registry
                            .model
                            .validate_component(&codec.name, &encoded)
                    } else {
                        continue;
                    };
                    if !errors.is_empty() {
                        let id = self
                            .ecs
                            .get::<typed_queries::RuntimeEntityId>(entry.entity)
                            .expect("Live entity has RuntimeEntityId")
                            .id
                            .as_ref();
                        return Err(format!(
                            "Entity {} component {}: {}",
                            id,
                            codec.name,
                            serde_json::to_string(&errors).unwrap()
                        ));
                    }
                }
            }
        }
        if self.tick_dirty.world_swapped || !self.tick_dirty.touched.is_empty() {
            let all = self.tick_dirty.world_swapped;
            for (slot, (name, binding)) in self.registry.resources.iter().enumerate() {
                if all || self.tick_dirty.touched.contains(&slot) {
                    let mut buf = self.tick_dirty.resource_name_pool.pop().unwrap_or_default();
                    buf.clear();
                    buf.push_str(name);
                    report.resources.push(buf);
                    (binding.validate)(self.resources[slot].as_ref())
                        .map_err(|e| format!("Resource {name}: {e}"))?;
                }
            }
        }
        Ok(())
    }
}
