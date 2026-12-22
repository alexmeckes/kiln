use crate::{
    CausalScriptExecution, Component, ComponentBinding, EntityMeta, FastMap, FastStrBuildHasher,
    GameEvent, InputState, PreviousActions, Registry, ResourceBinding, ResourceScope,
    SpriteBatches2d, activation, canonical_hash, causal_trace, change_tracking, entity_lifecycle,
    hierarchy, is_valid_label, scene_projection, tick_dirty, typed_queries,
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
    sync::Arc,
};

/// Borrowed single-lookup view of a live entity for zero-lookup multi-component reads.
#[derive(Clone, Copy)]
pub struct EntityView<'a> {
    world: &'a EngineWorld,
    id: &'a str,
    meta: &'a EntityMeta,
    entity_ref: bevy_ecs::world::EntityRef<'a>,
}

impl<'a> EntityView<'a> {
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

pub struct EngineWorld {
    pub(crate) derived_identity: Arc<()>,
    pub(crate) hierarchy: std::sync::Mutex<hierarchy::Hierarchy>,
    pub(crate) scene_codecs_scratch: std::sync::Mutex<scene_projection::SceneCodecsScratch>,
    pub(crate) typed_query_cache: typed_queries::QueryCache,
    pub(crate) restore_projection: entity_lifecycle::RestoreProjection,
    pub(crate) ecs: EcsWorld,
    pub(crate) entities: BTreeMap<String, EntityMeta>,
    /// O(1) point-lookup index kept strictly in sync with `entities`; never iterated for
    /// deterministic output (ordered traversal always uses `entities`).
    pub(crate) entity_index: FastMap<String, Entity>,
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
            derived_identity: Arc::new(()),
            hierarchy: hierarchy::new_hierarchy(),
            scene_codecs_scratch: std::sync::Mutex::new(
                scene_projection::SceneCodecsScratch::default(),
            ),
            typed_query_cache: typed_queries::QueryCache::default(),
            restore_projection: Default::default(),
            ecs,
            entities: BTreeMap::new(),
            entity_index: FastMap::with_capacity_and_hasher(
                scene.entities.len(),
                FastStrBuildHasher,
            ),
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
    pub(crate) fn insert_entity(&mut self, id: &str, definition: EntityDef) -> Result<(), String> {
        let entity = self
            .ecs
            .spawn(typed_queries::RuntimeEntityId(Arc::from(id)))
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
        self.entities.insert(
            id.into(),
            EntityMeta {
                label: definition.label,
                parent: definition.parent,
                entity,
                canonical_uuid: engine_model::is_canonical_uuid(id),
                label_valid,
            },
        );
        self.entity_index.insert(id.into(), entity);
        Ok(())
    }
    /// Copy selected entities from `self.ecs` into `dst_ecs` / `dst_entities` / `dst_entity_index`
    /// using an `ArchetypeId`-indexed table of `ComponentBinding::copy` hooks
    /// (zero JSON encode/decode).
    fn copy_entities_into(
        &self,
        dst_ecs: &mut EcsWorld,
        dst_entities: &mut BTreeMap<String, EntityMeta>,
        dst_entity_index: &mut FastMap<String, Entity>,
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
        for (id, meta) in &self.entities {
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
            let dst_entity = dst_ecs
                .spawn(typed_queries::RuntimeEntityId(Arc::from(id.as_str())))
                .id();
            for &copy_fn in &arch_copiers[start..end] {
                copy_fn(&self.ecs, meta.entity, dst_ecs, dst_entity);
            }
            dst_entities.insert(
                id.clone(),
                EntityMeta {
                    label: meta.label.clone(),
                    parent: meta.parent.clone(),
                    entity: dst_entity,
                    canonical_uuid: meta.canonical_uuid,
                    label_valid: meta.label_valid,
                },
            );
            dst_entity_index.insert(id.clone(), dst_entity);
        }
    }
    /// Clone this live world directly in Rust memory without JSON round-trip.
    pub(crate) fn clone_live(&self) -> Self {
        let mut ecs = EcsWorld::new();
        let tick_dirty = tick_dirty::TickDirty::new(&mut ecs);
        let mut entities = BTreeMap::new();
        let mut entity_index =
            FastMap::with_capacity_and_hasher(self.entities.len(), FastStrBuildHasher);
        self.copy_entities_into(&mut ecs, &mut entities, &mut entity_index, |_| false);
        let resources = self
            .registry
            .resources
            .values()
            .zip(&self.resources)
            .map(|(binding, value)| (binding.clone)(value.as_ref()))
            .collect();
        let mut cloned = Self {
            derived_identity: Arc::new(()),
            hierarchy: hierarchy::new_hierarchy(),
            scene_codecs_scratch: std::sync::Mutex::new(
                scene_projection::SceneCodecsScratch::default(),
            ),
            typed_query_cache: typed_queries::QueryCache::default(),
            restore_projection: Default::default(),
            ecs,
            entities,
            entity_index,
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
        let mut entities = BTreeMap::new();
        let mut entity_index = FastMap::with_capacity_and_hasher(
            self.entities
                .len()
                .saturating_sub(removed.len())
                .saturating_add(spawn.len()),
            FastStrBuildHasher,
        );
        #[cfg(all(test, not(target_arch = "wasm32")))]
        drop(staging_setup);
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let staging_decode = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::EntityDecoding,
        );
        self.copy_entities_into(&mut ecs, &mut entities, &mut entity_index, |id| {
            removed.contains(id) || replace.contains_key(id)
        });
        let mut staged = Self {
            derived_identity: Arc::new(()),
            hierarchy: hierarchy::new_hierarchy(),
            scene_codecs_scratch: std::sync::Mutex::new(
                scene_projection::SceneCodecsScratch::default(),
            ),
            typed_query_cache: typed_queries::QueryCache::default(),
            restore_projection: Default::default(),
            ecs,
            entities,
            entity_index,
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
        self.entities.keys().cloned().collect()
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
                out.push(id.clone());
            }
            written += 1;
        }
        out.truncate(written);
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
        let (key, meta) = self.entities.get_key_value(id)?;
        Some(EntityView {
            world: self,
            id: key.as_str(),
            meta,
            entity_ref: self.ecs.entity(meta.entity),
        })
    }
    /// Allocation-free, stable UUID order iteration yielding a single-lookup
    /// `EntityView` alongside component `T`, eliminating repeated `entities` map
    /// lookups when reading multiple sibling components per entity.
    pub fn iter_views_with<T: Component>(&self) -> impl Iterator<Item = (EntityView<'_>, &T)> {
        let entities = self
            .ecs
            .components()
            .get_id(TypeId::of::<T>())
            .map(|_| self.entities.iter())
            .unwrap_or_default();
        entities.filter_map(|(id, meta)| {
            let entity_ref = self.ecs.entity(meta.entity);
            let value = entity_ref.get::<T>()?;
            Some((
                EntityView {
                    world: self,
                    id: id.as_str(),
                    meta,
                    entity_ref,
                },
                value,
            ))
        })
    }
    /// Allocation-free, stable UUID order. Collect IDs first if the caller needs
    /// to mutate this world; the iterator intentionally retains a shared borrow.
    pub fn iter<T: Component>(&self) -> impl Iterator<Item = (&str, &T)> {
        // Bevy registers a component when it first enters this world. For a
        // dormant type there is no matching UUID, even in a populated world.
        let entities = self
            .ecs
            .components()
            .get_id(TypeId::of::<T>())
            .map(|_| self.entities.iter())
            .unwrap_or_default();
        entities.filter_map(|(id, meta)| {
            self.ecs
                .get::<T>(meta.entity)
                .map(|value| (id.as_str(), value))
        })
    }
    /// Read two components together without allocating or cloning UUIDs.
    pub fn iter_pair<A: Component, B: Component>(&self) -> impl Iterator<Item = (&str, &A, &B)> {
        let present = self.ecs.components().get_id(TypeId::of::<A>()).is_some()
            && self.ecs.components().get_id(TypeId::of::<B>()).is_some();
        present
            .then(|| self.entities.iter())
            .into_iter()
            .flatten()
            .filter_map(|(id, meta)| {
                Some((
                    id.as_str(),
                    self.ecs.get::<A>(meta.entity)?,
                    self.ecs.get::<B>(meta.entity)?,
                ))
            })
    }
    pub fn query<T: Component>(&self) -> Vec<String> {
        self.iter::<T>().map(|(id, _)| id.to_owned()).collect()
    }
    /// Reusable-buffer variant of [`Self::query`], preserving `out`'s outer and
    /// inner `String` capacities across steady-state calls in ascending UUID order.
    pub fn query_into<T: Component>(&self, out: &mut Vec<String>) {
        let mut written = 0usize;
        for (id, _) in self.iter::<T>() {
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
        self.entity_index.contains_key(id)
    }
    #[cfg(test)]
    pub(crate) fn assert_entity_index_in_sync(&self) {
        assert_eq!(self.entity_index.len(), self.entities.len());
        for (id, meta) in &self.entities {
            assert_eq!(
                self.entity_index.get(id.as_str()).copied(),
                Some(meta.entity),
                "entity_index desynced for {id}"
            );
        }
    }
    pub fn presentation_epoch(&self) -> u64 {
        self.presentation_epoch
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
            .retain(|id, _| self.entity_index.contains_key(id));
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
        let entity = *self.entity_index.get(id)?;
        self.ecs.get::<T>(entity)
    }
    pub fn get_mut<T: Component<Mutability = Mutable>>(&mut self, id: &str) -> Option<&mut T> {
        self.ecs.components().get_id(TypeId::of::<T>())?;
        let entity = *self.entity_index.get(id)?;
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
        self.ecs.get_mut::<T>(entity).map(|v| v.into_inner())
    }
    /// Returns true if entity `id` currently holds the registered component `name`.
    pub fn has_component_named(&self, id: &str, name: &str) -> bool {
        let Some(binding) = self.registry.components.get(name) else {
            return false;
        };
        let Some(&entity) = self.entity_index.get(id) else {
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
        let entity = *self
            .entity_index
            .get(id)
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
                    let entity = *self
                        .entity_index
                        .get(id)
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
    pub fn insert<T: Component<Mutability = Mutable> + Serialize>(
        &mut self,
        id: &str,
        value: T,
    ) -> Result<(), String> {
        let name = self
            .registry
            .component_names_by_type
            .get(&TypeId::of::<T>())
            .ok_or("Unregistered component Rust type")?;
        let errors = if self.registry.model.can_validate_typed_component::<T>(name) {
            match canonical_hash::check_insert_wire(&value)? {
                canonical_hash::InsertWireStatus::Clean => {
                    if let Some(errors) = self.registry.model.validate_typed_component(name, &value)
                    {
                        errors
                    } else {
                        let encoded = serde_json::to_value(&value).map_err(|e| e.to_string())?;
                        self.registry.model.validate_component(name, &encoded)
                    }
                }
                canonical_hash::InsertWireStatus::NeedsJsonFallback => {
                    let encoded = serde_json::to_value(&value).map_err(|e| e.to_string())?;
                    self.registry.model.validate_component(name, &encoded)
                }
            }
        } else {
            let encoded = serde_json::to_value(&value).map_err(|e| e.to_string())?;
            self.registry.model.validate_component(name, &encoded)
        };
        if !errors.is_empty() {
            return Err(serde_json::to_string(&errors).unwrap());
        }
        let entity = *self.entity_index.get(id).ok_or("Unknown entity")?;
        let tracked_change = self
            .change_tracking_enabled()
            .then(|| (name.clone(), self.ecs.get::<T>(entity).is_some()));
        self.ecs.entity_mut(entity).insert(value);
        self.invalidate_hierarchy_component_for::<T>(id, entity);
        if let Some((name, existed)) = tracked_change {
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
        let entity = *self.entity_index.get(id).ok_or("Unknown entity")?;
        if self.ecs.get::<T>(entity).is_none() {
            return Ok(false);
        }
        let tracked_name = self
            .change_tracking_enabled()
            .then(|| self.registry.component_names_by_type[&TypeId::of::<T>()].clone());
        self.ecs.entity_mut(entity).remove::<T>();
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
