//! Scene projection, direct-live validation, and whole-world validation passes.
use crate::*;

pub(crate) const SURFACE_SUPPORTED_GEOMETRY: [&str; 8] = [
    "engine.mesh@1",
    "engine.procedural_mesh@1",
    "engine.shape@1",
    "engine.sprite@1",
    "engine.tilemap@1",
    "engine.instance_set@1",
    "engine.instance_burst@1",
    "engine.trail_emitter@1",
];

const MAX_VAL_ARCH_CAP: usize = 1_024;
const MAX_VAL_ARCH_CODECS_CAP: usize = 4_096;
const MAX_VAL_MISSING_REQS_CAP: usize = 1_024;
const MAX_VAL_CODEC_REQ_RANGES_CAP: usize = 256;
const MAX_VAL_CODEC_REQ_IDS_CAP: usize = 512;
const MAX_VAL_HIERARCHY_CAP: usize = 4_096;
const MAX_SAFE_VALIDATION_TICK_DELTA: u32 = 1_000_000;

struct CachedDirectLive {
    read_ref:
        for<'world> fn(bevy_ecs::world::EntityRef<'world>) -> Option<&'world (dyn Any + Sync)>,
    eligible: RuntimeComponentEligibility,
    fast_kind: FastLiveKind,
    validator: engine_model::LiveComponentValidation,
    has_live_assets: bool,
}

struct CachedDirectCodec {
    comp_id: bevy_ecs::component::ComponentId,
    live: Option<CachedDirectLive>,
    has_any_assets: bool,
}

struct CachedLiveGuard {
    covered_codec_indices: Vec<usize>,
    check_dirty_entity: SceneValidatorDirtyCheck,
}

struct CachedWatchedValidator {
    name: String,
    watched_codec_indices: Vec<usize>,
    watch_ancestor_transforms: bool,
    watch_resources: bool,
    live_guard: Option<CachedLiveGuard>,
}

struct CachedShellCodec {
    comp_id: bevy_ecs::component::ComponentId,
    name: String,
    read_ref:
        for<'world> fn(bevy_ecs::world::EntityRef<'world>) -> Option<&'world (dyn Any + Sync)>,
    encode_checked: fn(&EcsWorld, Entity, &str) -> Result<Option<Value>, String>,
    eligible: RuntimeComponentEligibility,
    asset_refs: bool,
}

struct CachedSceneShell {
    scene: Scene,
    codecs: Vec<CachedShellCodec>,
    /// Per-archetype `(live_start, live_end, encoded_start, encoded_end)` ranges.
    arch_ranges: Vec<Option<(usize, usize, usize, usize)>>,
    arch_live_codecs: Vec<usize>,
    arch_encoded_codecs: Vec<usize>,
    total_live_slots: usize,
    present_names: Vec<String>,
    last_synced_tick: bevy_ecs::change_detection::Tick,
}

struct DirectLiveState {
    codecs: Vec<CachedDirectCodec>,
    /// Per-archetype `(start, end, has_live_assets, has_non_live_assets)`.
    arch_ranges: Vec<Option<(usize, usize, bool, bool)>>,
    arch_codecs: Vec<usize>,
    has_any_parent: bool,
    transform_codec_idx: Option<usize>,
    watched_validators: Vec<CachedWatchedValidator>,
    shell: Option<Box<CachedSceneShell>>,
    dirty_codecs: Vec<bool>,
    dirty_handles: Vec<EntityHandle>,
    dirty_validator_indices: Vec<usize>,
}

enum ValidationCacheMode {
    None,
    DirectLive(Box<DirectLiveState>),
    SceneShell(Box<CachedSceneShell>),
}

/// Per-world incremental validation cache (never serialized or part of checkpoints).
///
/// Tracks the exact topology, world swap epoch, resource versions, and mutation sequence
/// from the latest successful complete-world validation so steady-state ticks validate:
/// - **Mode 1 (`DirectLive`)**: O(dirty entities + dirty resources) with zero allocations.
/// - **Mode 2 (`SceneShell`)**: Reuses the exact `Scene` shell when active scene validators
///   exist and every present component is live-validated, avoiding per-tick `BTreeMap` and
///   `String` allocations while still executing every active scene validator identically.
pub(crate) struct WorldValidationCache {
    valid: bool,
    ecs_id: Option<bevy_ecs::world::WorldId>,
    topology_token: Option<Arc<fast_snapshot::TopologyToken>>,
    world_swap_epoch: u64,
    archetype_count: usize,
    component_count: usize,
    entity_count: usize,
    resource_count: usize,
    last_closed_tick: bevy_ecs::change_detection::Tick,
    last_step_seq: u64,
    last_mutation_seq: u64,
    resource_versions: Vec<u64>,
    invariant_resource_slots: Vec<usize>,
    mode: ValidationCacheMode,
}

impl Default for WorldValidationCache {
    fn default() -> Self {
        Self {
            valid: false,
            ecs_id: None,
            topology_token: None,
            world_swap_epoch: 0,
            archetype_count: 0,
            component_count: 0,
            entity_count: 0,
            resource_count: 0,
            last_closed_tick: bevy_ecs::change_detection::Tick::new(0),
            last_step_seq: 0,
            last_mutation_seq: 0,
            resource_versions: Vec::new(),
            invariant_resource_slots: Vec::new(),
            mode: ValidationCacheMode::None,
        }
    }
}

impl WorldValidationCache {
    pub(crate) fn invalidate(&mut self) {
        self.valid = false;
        self.mode = ValidationCacheMode::None;
    }

    fn matches_world(
        &self,
        world: &EngineWorld,
        this_run: bevy_ecs::change_detection::Tick,
    ) -> bool {
        self.valid
            && self.ecs_id == Some(world.ecs.id())
            && self
                .topology_token
                .as_ref()
                .is_some_and(|tok| Arc::ptr_eq(tok, &world.topology_token))
            && self.world_swap_epoch == world.tick_dirty.world_swap_epoch()
            && self.archetype_count == world.ecs.archetypes().len()
            && self.component_count == world.ecs.components().len()
            && self.entity_count == world.entities.len()
            && self.resource_count == world.resources.len()
            && world.tick_dirty.structural_is_empty()
            && this_run.get().wrapping_sub(self.last_closed_tick.get())
                < MAX_SAFE_VALIDATION_TICK_DELTA
    }

    fn invariants_clean(&self, world: &EngineWorld) -> bool {
        self.invariant_resource_slots
            .iter()
            .all(|&slot| self.resource_versions[slot] == world.tick_dirty.resource_version(slot))
    }

    fn record_world_metadata(
        &mut self,
        world: &EngineWorld,
        this_run: bevy_ecs::change_detection::Tick,
    ) {
        self.valid = true;
        self.ecs_id = Some(world.ecs.id());
        self.topology_token = Some(Arc::clone(&world.topology_token));
        self.world_swap_epoch = world.tick_dirty.world_swap_epoch();
        self.archetype_count = world.ecs.archetypes().len();
        self.component_count = world.ecs.components().len();
        self.entity_count = world.entities.len();
        self.resource_count = world.resources.len();
        self.last_closed_tick =
            bevy_ecs::change_detection::Tick::new(this_run.get().wrapping_sub(1));
        self.last_step_seq = world.tick_dirty.hash_step_seq();
        self.last_mutation_seq = world.tick_dirty.mutation_seq();
        self.resource_versions.clear();
        self.resource_versions.reserve(world.resources.len());
        for slot in 0..world.resources.len() {
            self.resource_versions
                .push(world.tick_dirty.resource_version(slot));
        }
        self.invariant_resource_slots.clear();
        for name in [
            ENTITY_LIFECYCLE,
            jobs::RUNTIME_JOBS,
            spatial_overlaps::SPATIAL_OVERLAPS,
            swept_triggers::SWEPT_TRIGGERS,
            relationships::RELATIONSHIPS,
            change_tracking::CHANGE_TRACKING,
        ] {
            if let Some(slot) = world.resource_slot_by_name(name) {
                self.invariant_resource_slots.push(slot);
            }
        }
    }
}

fn cap_val_vec<T>(vec: &mut Vec<T>, max_cap: usize) {
    vec.clear();
    if vec.capacity() > max_cap {
        vec.shrink_to_fit();
    }
}

fn cap_val_set<T: Eq + std::hash::Hash, S: std::hash::BuildHasher>(
    set: &mut std::collections::HashSet<T, S>,
    max_cap: usize,
) {
    set.clear();
    if set.capacity() > max_cap {
        set.shrink_to_fit();
    }
}

#[derive(Default)]
struct WorldValidationScratch {
    arch_ranges: Vec<Option<(usize, usize, bool)>>,
    arch_codecs: Vec<(usize, std::ops::Range<usize>)>,
    missing_req_indices: Vec<(usize, usize)>,
    codec_req_ranges: Vec<std::ops::Range<usize>>,
    codec_req_ids: Vec<(usize, Option<bevy_ecs::component::ComponentId>)>,
    hierarchy_finished: FastSet<Entity>,
    hierarchy_chain_vec: Vec<Entity>,
    hierarchy_chain_set: FastSet<Entity>,
}

impl WorldValidationScratch {
    fn reset_and_cap(&mut self) {
        cap_val_vec(&mut self.arch_ranges, MAX_VAL_ARCH_CAP);
        cap_val_vec(&mut self.arch_codecs, MAX_VAL_ARCH_CODECS_CAP);
        cap_val_vec(&mut self.missing_req_indices, MAX_VAL_MISSING_REQS_CAP);
        cap_val_vec(&mut self.codec_req_ranges, MAX_VAL_CODEC_REQ_RANGES_CAP);
        cap_val_vec(&mut self.codec_req_ids, MAX_VAL_CODEC_REQ_IDS_CAP);
        cap_val_set(&mut self.hierarchy_finished, MAX_VAL_HIERARCHY_CAP);
        cap_val_vec(&mut self.hierarchy_chain_vec, MAX_VAL_HIERARCHY_CAP);
        cap_val_set(&mut self.hierarchy_chain_set, MAX_VAL_HIERARCHY_CAP);
    }
}

thread_local! {
    static WORLD_VALIDATION_SCRATCH: std::cell::RefCell<WorldValidationScratch> =
        std::cell::RefCell::new(WorldValidationScratch::default());
}

fn with_world_validation_scratch<R>(f: impl FnOnce(&mut WorldValidationScratch) -> R) -> R {
    let mut scratch = WORLD_VALIDATION_SCRATCH
        .try_with(|cell| {
            cell.try_borrow_mut()
                .map(|mut slot| std::mem::take(&mut *slot))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let result = f(&mut scratch);
    scratch.reset_and_cap();
    let _ = WORLD_VALIDATION_SCRATCH.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = scratch;
        }
    });
    result
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WorldValidationScratchCaps {
    pub arch_ranges_cap: usize,
    pub arch_codecs_cap: usize,
    pub missing_req_indices_cap: usize,
    pub codec_req_ranges_cap: usize,
    pub codec_req_ids_cap: usize,
    pub hierarchy_finished_cap: usize,
    pub hierarchy_chain_vec_cap: usize,
    pub hierarchy_chain_set_cap: usize,
}

#[cfg(test)]
pub(crate) fn world_validation_scratch_caps() -> WorldValidationScratchCaps {
    WORLD_VALIDATION_SCRATCH.with(|cell| {
        let scratch = cell.borrow();
        WorldValidationScratchCaps {
            arch_ranges_cap: scratch.arch_ranges.capacity(),
            arch_codecs_cap: scratch.arch_codecs.capacity(),
            missing_req_indices_cap: scratch.missing_req_indices.capacity(),
            codec_req_ranges_cap: scratch.codec_req_ranges.capacity(),
            codec_req_ids_cap: scratch.codec_req_ids.capacity(),
            hierarchy_finished_cap: scratch.hierarchy_finished.capacity(),
            hierarchy_chain_vec_cap: scratch.hierarchy_chain_vec.capacity(),
            hierarchy_chain_set_cap: scratch.hierarchy_chain_set.capacity(),
        }
    })
}

pub(crate) enum ValidationOutput<'a> {
    Discard,
    Complete,
    Restore(&'a mut Option<entity_lifecycle::ProjectedScene>),
}

impl EngineWorld {
    pub fn scene(&self) -> Result<Scene, String> {
        self.scene_projection::<true>(None)
            .map(|(scene, _)| scene.expect("Materialized scene projection"))
    }

    /// Admit the component serialization that a scene projection would perform,
    /// without constructing a document that no caller will consume. Ordinary
    /// codecs still run exactly once in entity/component order, with their wire
    /// checks at the same positions. Only exact-registration, side-effect-free
    /// live adapters may omit an eligible payload. No scene callbacks consume
    /// this pass, so their payload-read declarations do not constrain omission.
    /// This checks neither semantic validators, assets, resources nor the world.
    #[doc(hidden)]
    pub fn check_component_projection(&self) -> Result<(), String> {
        self.scene_projection::<false>(None).map(|_| ())
    }

    fn scene_projection<const MATERIALIZE: bool>(
        &self,
        live_components: Option<&BTreeSet<String>>,
    ) -> Result<(Option<Scene>, engine_model::RuntimeValidationValues<'_>), String> {
        self.scene_projection_inner::<MATERIALIZE>(live_components, |_| false)
    }

    pub(crate) fn project_untouched_entities(
        &self,
        removed: &BTreeSet<String>,
        replaced: &BTreeMap<String, EntityDef>,
        live_components: Option<&BTreeSet<String>>,
    ) -> Result<(Scene, engine_model::RuntimeValidationValues<'_>), String> {
        let (scene, live) = self.scene_projection_inner::<true>(live_components, |id| {
            removed.contains(id) || replaced.contains_key(id)
        })?;
        Ok((scene.expect("Materialized untouched projection"), live))
    }

    fn scene_projection_inner<const MATERIALIZE: bool>(
        &self,
        live_components: Option<&BTreeSet<String>>,
        skip: impl Fn(&str) -> bool,
    ) -> Result<(Option<Scene>, engine_model::RuntimeValidationValues<'_>), String> {
        const PARALLEL_PROJECTION_THRESHOLD: usize = 512;
        const PARALLEL_PROJECTION_MIN_CHUNK: usize = 64;

        #[cfg(all(test, not(target_arch = "wasm32")))]
        let _staging_phase = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::SceneEncoding,
        );
        let mut entities = BTreeMap::new();
        let mut live = if MATERIALIZE && live_components.is_some() {
            engine_model::RuntimeValidationValues::with_capacity(
                self.entities.len().saturating_mul(2),
            )
        } else {
            engine_model::RuntimeValidationValues::default()
        };
        let projection = if MATERIALIZE {
            live_components.map_or(Projection::Document, Projection::Validation)
        } else {
            Projection::Discard
        };
        let mut scratch_guard = self.scene_codecs_scratch.try_lock().ok();
        let mut fallback_scratch = scene_projection::SceneCodecsScratch::default();
        let codecs_scratch = match scratch_guard.as_deref_mut() {
            Some(scratch) => scratch,
            None => &mut fallback_scratch,
        };
        let mut codecs = SceneCodecs::with_scratch(self, projection, codecs_scratch);
        if self.entities.len() >= PARALLEL_PROJECTION_THRESHOLD && parallel::worker_count() > 1 {
            let entries: Vec<(&str, &EntityMeta)> =
                self.entities.iter().filter(|(id, _)| !skip(id)).collect();
            if entries.len() >= PARALLEL_PROJECTION_THRESHOLD {
                codecs.precompute_all_archetypes();
                let ecs = &self.ecs;
                let codecs_ref = &codecs;
                if MATERIALIZE {
                    type ProjectedRow<'w> =
                        (&'w str, EntityDef, Vec<(&'w String, &'w (dyn Any + Sync))>);
                    let chunks: Vec<Result<Vec<ProjectedRow<'_>>, String>> = parallel::map_chunks(
                        entries.len(),
                        PARALLEL_PROJECTION_MIN_CHUNK,
                        |range| {
                            let mut rows = Vec::with_capacity(range.len());
                            for &(id, meta) in &entries[range] {
                                let mut components = BTreeMap::new();
                                let mut live_slots = Vec::new();
                                for slot in codecs_ref.for_entity_precomputed(meta.entity) {
                                    let name = slot.name;
                                    let binding = slot.binding;
                                    if let Some((_, value)) = slot.live {
                                        components.insert(name.clone(), Value::Null);
                                        live_slots.push((name, value));
                                        continue;
                                    }
                                    if let Some(value) =
                                        (binding.encode_checked)(ecs, meta.entity, name)?
                                    {
                                        components.insert(name.clone(), value);
                                    }
                                }
                                rows.push((
                                    id,
                                    EntityDef {
                                        label: meta.label.clone(),
                                        parent: meta.parent.clone(),
                                        components,
                                    },
                                    live_slots,
                                ));
                            }
                            Ok(rows)
                        },
                    );
                    for chunk in chunks {
                        for (id, entity_def, live_slots) in chunk? {
                            entities.insert(id.to_owned(), entity_def);
                            for (name, value) in live_slots {
                                live.insert_sync(id, name, value);
                            }
                        }
                    }
                } else {
                    parallel::try_for_each_chunk(
                        entries.len(),
                        PARALLEL_PROJECTION_MIN_CHUNK,
                        |range| -> Result<(), String> {
                            for &(_, meta) in &entries[range] {
                                for slot in codecs_ref.for_entity_precomputed(meta.entity) {
                                    if slot.live.is_some() {
                                        continue;
                                    }
                                    (slot.binding.check_wire)(ecs, meta.entity, slot.name)?;
                                }
                            }
                            Ok(())
                        },
                    )?;
                }
                return Ok((
                    MATERIALIZE.then(|| Scene {
                        schema_version: scene_projection::SCHEMA_VERSION,
                        id: self.scene_id.clone(),
                        label: self.scene_label.clone(),
                        entities,
                    }),
                    live,
                ));
            }
        }
        for (id, meta) in &self.entities {
            if skip(id) {
                continue;
            }
            let mut components = BTreeMap::new();
            for slot in codecs.for_entity(meta.entity) {
                let name = slot.name;
                let binding = slot.binding;
                if let Some((_, value)) = slot.live {
                    if MATERIALIZE {
                        // Membership remains complete. The private projection
                        // records exactly which nulls stand for borrowed values.
                        components.insert(name.clone(), Value::Null);
                        live.insert_sync(id, name, value);
                    }
                    continue;
                }
                if MATERIALIZE {
                    if let Some(value) = (binding.encode_checked)(&self.ecs, meta.entity, name)? {
                        components.insert(name.clone(), value);
                    }
                } else {
                    (binding.check_wire)(&self.ecs, meta.entity, name)?;
                }
            }
            if MATERIALIZE {
                entities.insert(
                    id.to_owned(),
                    EntityDef {
                        label: meta.label.clone(),
                        parent: meta.parent.clone(),
                        components,
                    },
                );
            }
        }
        Ok((
            MATERIALIZE.then(|| Scene {
                schema_version: scene_projection::SCHEMA_VERSION,
                id: self.scene_id.clone(),
                label: self.scene_label.clone(),
                entities,
            }),
            live,
        ))
    }
    fn validate_world_hierarchy_filtered(
        &self,
        diagnostics: &mut Vec<engine_model::Diagnostic>,
        skip: &impl Fn(&str) -> bool,
        reparent: Option<(&str, Option<&str>)>,
        has_skip: bool,
        scratch: &mut WorldValidationScratch,
    ) {
        scratch.hierarchy_finished.clear();
        if reparent.is_none() && !has_skip {
            // Fast path: walk derived `Entity -> Option<Entity>` parent cache directly
            // with zero BTreeMap lookups or String comparisons. Resolve entity IDs lazily
            // from `RuntimeEntityId` only if a cycle diagnostic is emitted.
            let cache = self.hierarchy.lock().unwrap();
            for meta in self.entities.values() {
                let start_ent = meta.entity;
                if scratch.hierarchy_finished.contains(&start_ent) {
                    continue;
                }
                let Some(Some(_)) = cache.parents.get(&start_ent) else {
                    scratch.hierarchy_finished.insert(start_ent);
                    continue;
                };
                scratch.hierarchy_chain_vec.clear();
                scratch.hierarchy_chain_set.clear();
                let mut use_set = false;
                let mut current = Some(start_ent);
                while let Some(ent) = current {
                    if scratch.hierarchy_finished.contains(&ent) {
                        break;
                    }
                    let duplicate = if use_set {
                        !scratch.hierarchy_chain_set.insert(ent)
                    } else if scratch.hierarchy_chain_vec.contains(&ent) {
                        true
                    } else {
                        scratch.hierarchy_chain_vec.push(ent);
                        if scratch.hierarchy_chain_vec.len() == 16 {
                            use_set = true;
                            scratch
                                .hierarchy_chain_set
                                .extend(scratch.hierarchy_chain_vec.iter().copied());
                        }
                        false
                    };
                    if duplicate {
                        let id = self
                            .ecs
                            .get::<typed_queries::RuntimeEntityId>(ent)
                            .expect("Live entity has RuntimeEntityId")
                            .id
                            .as_ref();
                        diagnostics.push(engine_model::Diagnostic::new(
                            "hierarchy_cycle",
                            format!(
                                "/entities/{}/parent",
                                engine_model::pointer_segment_escaped(id)
                            ),
                            "Entity parenting forms a cycle.",
                        ));
                        break;
                    }
                    current = cache.parents.get(&ent).copied().flatten();
                }
                if use_set {
                    scratch
                        .hierarchy_finished
                        .extend(scratch.hierarchy_chain_set.drain());
                } else {
                    scratch
                        .hierarchy_finished
                        .extend(scratch.hierarchy_chain_vec.iter().copied());
                }
            }
            return;
        }
        let effective_parent_entry = |id: &str, meta: &EntityMeta| -> Option<(&str, &EntityMeta)> {
            let parent_id = if let Some((target, new_parent)) = reparent
                && id == target
            {
                new_parent
            } else {
                meta.parent.as_deref()
            }?;
            if skip(parent_id) {
                return None;
            }
            self.entities.get_key_value(parent_id)
        };
        for (start_id, start_meta) in &self.entities {
            if skip(start_id)
                || scratch.hierarchy_finished.contains(&start_meta.entity)
                || effective_parent_entry(start_id, start_meta).is_none()
            {
                continue;
            }
            scratch.hierarchy_chain_vec.clear();
            scratch.hierarchy_chain_set.clear();
            let mut use_set = false;
            let mut current = Some((start_id, start_meta));
            while let Some((id, meta)) = current {
                let ent = meta.entity;
                if scratch.hierarchy_finished.contains(&ent) {
                    break;
                }
                let duplicate = if use_set {
                    !scratch.hierarchy_chain_set.insert(ent)
                } else if scratch.hierarchy_chain_vec.contains(&ent) {
                    true
                } else {
                    scratch.hierarchy_chain_vec.push(ent);
                    if scratch.hierarchy_chain_vec.len() == 16 {
                        use_set = true;
                        scratch
                            .hierarchy_chain_set
                            .extend(scratch.hierarchy_chain_vec.iter().copied());
                    }
                    false
                };
                if duplicate {
                    diagnostics.push(engine_model::Diagnostic::new(
                        "hierarchy_cycle",
                        format!(
                            "/entities/{}/parent",
                            engine_model::pointer_segment_escaped(id)
                        ),
                        "Entity parenting forms a cycle.",
                    ));
                    break;
                }
                current = effective_parent_entry(id, meta);
            }
            if use_set {
                scratch
                    .hierarchy_finished
                    .extend(scratch.hierarchy_chain_set.drain());
            } else {
                scratch
                    .hierarchy_finished
                    .extend(scratch.hierarchy_chain_vec.iter().copied());
            }
        }
    }
    /// Zero-Scene direct validation fast path when no scene validator is active
    /// and every present component type has an enabled, matching live validator.
    /// Runs eligibility and semantic validation in a single entity pass, bailing
    /// cleanly to `Ok(None)` on any ineligible value or structural limit violation
    /// so the caller falls back to `scene_projection` with bit-identical
    /// projection-first error ordering.
    fn validate_direct_live(
        &self,
        codecs: &[(
            bevy_ecs::component::ComponentId,
            &String,
            &ComponentBinding,
            &RuntimeComponentBinding,
        )],
    ) -> Result<Option<()>, String> {
        self.validate_direct_live_filtered_inner(codecs, |_| false, false, None, false)
    }
    pub(crate) fn validate_direct_live_filtered(
        &self,
        codecs: &[(
            bevy_ecs::component::ComponentId,
            &String,
            &ComponentBinding,
            &RuntimeComponentBinding,
        )],
        skip: impl Fn(&str) -> bool + Sync,
        reparent: Option<(&str, Option<&str>)>,
        bail_on_error: bool,
    ) -> Result<Option<()>, String> {
        self.validate_direct_live_filtered_inner(codecs, skip, true, reparent, bail_on_error)
    }
    fn validate_direct_live_filtered_inner(
        &self,
        codecs: &[(
            bevy_ecs::component::ComponentId,
            &String,
            &ComponentBinding,
            &RuntimeComponentBinding,
        )],
        skip: impl Fn(&str) -> bool + Sync,
        has_skip: bool,
        reparent: Option<(&str, Option<&str>)>,
        bail_on_error: bool,
    ) -> Result<Option<()>, String> {
        const PARALLEL_LIVE_VALIDATION_THRESHOLD: usize = 512;
        const PARALLEL_LIVE_VALIDATION_MIN_CHUNK: usize = 64;
        const STACK_VALIDATORS: usize = 64;

        if self.entities.len() > engine_model::MAX_ENTITIES {
            return Ok(None);
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let _staging_phase = entity_lifecycle::staging_bench::enter(
            entity_lifecycle::staging_bench::Phase::ModelValidation,
        );
        // Resolve live validators once per component type without allocating on <= 64 codecs.
        let mut stack_validators: [Option<&engine_model::LiveComponentValidation>;
            STACK_VALIDATORS] = [None; STACK_VALIDATORS];
        let mut heap_validators: Option<Vec<&engine_model::LiveComponentValidation>> = None;
        if codecs.len() <= STACK_VALIDATORS {
            for (slot, (_, name, _, _)) in stack_validators[..codecs.len()].iter_mut().zip(codecs) {
                let Some(validator) = self.registry.model.live_component_validator(name) else {
                    return Ok(None);
                };
                *slot = Some(validator);
            }
        } else {
            let mut vec = Vec::with_capacity(codecs.len());
            for (_, name, _, _) in codecs {
                let Some(validator) = self.registry.model.live_component_validator(name) else {
                    return Ok(None);
                };
                vec.push(validator);
            }
            heap_validators = Some(vec);
        }
        let get_validator = |codec_idx: usize| -> &engine_model::LiveComponentValidation {
            match heap_validators.as_deref() {
                Some(vec) => vec[codec_idx],
                None => stack_validators[codec_idx].expect("validated stack codec"),
            }
        };

        with_world_validation_scratch(|scratch| {
            let archetype_count = self.ecs.archetypes().len();
            scratch.arch_ranges.clear();
            scratch.arch_ranges.resize(archetype_count, None);
            scratch.arch_codecs.clear();
            scratch.missing_req_indices.clear();
            scratch.codec_req_ranges.clear();
            scratch.codec_req_ids.clear();
            for (_, name, _, _) in codecs {
                let first = scratch.codec_req_ids.len();
                for (req_idx, req) in self
                    .registry
                    .model
                    .component_requires(name)
                    .iter()
                    .enumerate()
                {
                    let req_id = self
                        .registry
                        .components
                        .get(req)
                        .and_then(|b| self.ecs.components().get_id(b.ty));
                    scratch.codec_req_ids.push((req_idx, req_id));
                }
                scratch
                    .codec_req_ranges
                    .push(first..scratch.codec_req_ids.len());
            }

            let mut diagnostics = Vec::new();
            engine_model::validate_id(&self.scene_id, "/id", &mut diagnostics);
            engine_model::validate_label(&self.scene_label, "/label", &mut diagnostics);
            if bail_on_error && !diagnostics.is_empty() {
                return Ok(None);
            }
            let ensure_entity_path = |path: &mut String, id: &str, canonical_uuid: bool| {
                if path.is_empty() {
                    path.push_str("/entities/");
                    if canonical_uuid {
                        path.push_str(id);
                    } else {
                        path.push_str(&engine_model::pointer_segment_escaped(id));
                    }
                }
            };

            let mut any_parent = false;
            if self.entities.len() >= PARALLEL_LIVE_VALIDATION_THRESHOLD
                && parallel::worker_count() > 1
            {
                let entries: Vec<(&str, &EntityMeta)> =
                    self.entities.iter().filter(|(id, _)| !skip(id)).collect();
                if entries.len() >= PARALLEL_LIVE_VALIDATION_THRESHOLD {
                    for archetype in self.ecs.archetypes().iter() {
                        if archetype.is_empty() {
                            continue;
                        }
                        let arch_idx = archetype.id().index();
                        let s = scratch.arch_codecs.len();
                        let mut has_live_assets = false;
                        for (codec_idx, &(comp_id, _, _, _)) in codecs.iter().enumerate() {
                            if archetype.contains(comp_id) {
                                if get_validator(codec_idx).has_live_asset_refs() {
                                    has_live_assets = true;
                                }
                                let first = scratch.missing_req_indices.len();
                                let req_range = scratch.codec_req_ranges[codec_idx].clone();
                                for &(req_idx, req_id) in &scratch.codec_req_ids[req_range] {
                                    if !req_id.is_some_and(|id| archetype.contains(id)) {
                                        scratch.missing_req_indices.push((codec_idx, req_idx));
                                    }
                                }
                                scratch
                                    .arch_codecs
                                    .push((codec_idx, first..scratch.missing_req_indices.len()));
                            }
                        }
                        scratch.arch_ranges[arch_idx] =
                            Some((s, scratch.arch_codecs.len(), has_live_assets));
                    }

                    let ecs = &self.ecs;
                    let entities_ref = &self.entities;
                    let model = &self.registry.model;
                    let scene_id = &self.scene_id;
                    let arch_ranges_ref = &scratch.arch_ranges;
                    let arch_codecs_ref = &scratch.arch_codecs;
                    let missing_reqs_ref = &scratch.missing_req_indices;
                    let get_validator_ref = &get_validator;
                    let skip_ref = &skip;

                    let chunks = parallel::map_chunks(
                        entries.len(),
                        PARALLEL_LIVE_VALIDATION_MIN_CHUNK,
                        |range| -> Option<(Vec<engine_model::Diagnostic>, bool)> {
                            let mut chunk_diags = Vec::new();
                            let mut chunk_any_parent = false;
                            let mut path = String::new();
                            let mut last_valid_texture: Option<&str> = None;
                            let mut last_valid_program: Option<&str> = None;
                            let mut last_valid_mesh: Option<&str> = None;
                            for &(id, meta) in &entries[range] {
                                path.clear();
                                if !meta.canonical_uuid {
                                    ensure_entity_path(&mut path, id, false);
                                    engine_model::validate_id(id, &path, &mut chunk_diags);
                                }
                                if id == scene_id {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    chunk_diags.push(engine_model::Diagnostic::new(
                                        "duplicate_id",
                                        &path,
                                        "The scene and an entity cannot share an ID.",
                                    ));
                                }
                                if !meta.label_valid {
                                    let before_label = chunk_diags.len();
                                    engine_model::validate_label(&meta.label, "", &mut chunk_diags);
                                    if chunk_diags.len() > before_label {
                                        ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                        for diag in &mut chunk_diags[before_label..] {
                                            diag.path = format!("{path}/label");
                                        }
                                    }
                                }
                                let effective_parent = if let Some((target, new_parent)) = reparent
                                    && id == target
                                {
                                    new_parent
                                } else {
                                    meta.parent.as_deref()
                                };
                                if let Some(parent) = effective_parent {
                                    chunk_any_parent = true;
                                    let before_parent = chunk_diags.len();
                                    engine_model::validate_id(parent, "", &mut chunk_diags);
                                    let missing_parent =
                                        !entities_ref.contains_key(parent) || skip_ref(parent);
                                    if chunk_diags.len() > before_parent || missing_parent {
                                        ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                        let parent_path = format!("{path}/parent");
                                        for diag in &mut chunk_diags[before_parent..] {
                                            diag.path = parent_path.clone();
                                        }
                                        if missing_parent {
                                            chunk_diags.push(engine_model::Diagnostic::new(
                                                "missing_parent",
                                                parent_path,
                                                format!("Parent entity {parent} does not exist."),
                                            ));
                                        }
                                    }
                                }
                                if bail_on_error && !chunk_diags.is_empty() {
                                    return None;
                                }
                                let entity = ecs.entity(meta.entity);
                                let arch_idx = entity.archetype().id().index();
                                let (start, end, has_live_assets) = arch_ranges_ref[arch_idx]
                                    .expect("precomputed archetype covers live entity");
                                let members = &arch_codecs_ref[start..end];
                                if members.len() > engine_model::MAX_COMPONENTS_PER_ENTITY {
                                    return None;
                                }
                                let mut visits = 0usize;
                                let mut references = 0usize;
                                let mut asset_error: Option<engine_model::Diagnostic> = None;
                                for &(codec_idx, ref missing) in members {
                                    let (_, comp_name, binding, adapter) = codecs[codec_idx];
                                    match adapter.fast_kind {
                                        FastLiveKind::BuiltinTransform => {
                                            if let Some(t) = entity.get::<Transform>()
                                                && is_valid_builtin_transform(t)
                                            {
                                                if !missing.is_empty() {
                                                    ensure_entity_path(
                                                        &mut path,
                                                        id,
                                                        meta.canonical_uuid,
                                                    );
                                                    for &(c_idx, r_idx) in
                                                        &missing_reqs_ref[missing.clone()]
                                                    {
                                                        let req_name = &model
                                                            .component_requires(codecs[c_idx].1)
                                                            [r_idx];
                                                        chunk_diags.push(
                                                            engine_model::Diagnostic::new(
                                                                "missing_component",
                                                                format!("{path}/components"),
                                                                format!(
                                                                    "This entity requires component {req_name}."
                                                                ),
                                                            ),
                                                        );
                                                    }
                                                }
                                                continue;
                                            }
                                        }
                                        FastLiveKind::BuiltinShape => {
                                            if let Some(s) = entity.get::<Shape>()
                                                && is_valid_builtin_shape(s)
                                            {
                                                if !missing.is_empty() {
                                                    ensure_entity_path(
                                                        &mut path,
                                                        id,
                                                        meta.canonical_uuid,
                                                    );
                                                    for &(c_idx, r_idx) in
                                                        &missing_reqs_ref[missing.clone()]
                                                    {
                                                        let req_name = &model
                                                            .component_requires(codecs[c_idx].1)
                                                            [r_idx];
                                                        chunk_diags.push(
                                                            engine_model::Diagnostic::new(
                                                                "missing_component",
                                                                format!("{path}/components"),
                                                                format!(
                                                                    "This entity requires component {req_name}."
                                                                ),
                                                            ),
                                                        );
                                                    }
                                                }
                                                continue;
                                            }
                                        }
                                        FastLiveKind::BuiltinSprite => {
                                            let asset_budget_ok = !has_live_assets
                                                || asset_error.is_some()
                                                || (visits + 2
                                                    <= engine_model::MAX_ASSET_REFERENCE_VISITS
                                                    && references
                                                        < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
                                            if asset_budget_ok
                                                && let Some(s) = entity.get::<Sprite>()
                                                && is_valid_builtin_sprite(
                                                    s,
                                                    &mut last_valid_texture,
                                                )
                                            {
                                                if !missing.is_empty() {
                                                    ensure_entity_path(
                                                        &mut path,
                                                        id,
                                                        meta.canonical_uuid,
                                                    );
                                                    for &(c_idx, r_idx) in
                                                        &missing_reqs_ref[missing.clone()]
                                                    {
                                                        let req_name = &model
                                                            .component_requires(codecs[c_idx].1)
                                                            [r_idx];
                                                        chunk_diags.push(
                                                            engine_model::Diagnostic::new(
                                                                "missing_component",
                                                                format!("{path}/components"),
                                                                format!(
                                                                    "This entity requires component {req_name}."
                                                                ),
                                                            ),
                                                        );
                                                    }
                                                }
                                                if has_live_assets && asset_error.is_none() {
                                                    visits += 2;
                                                    references += 1;
                                                }
                                                continue;
                                            }
                                        }
                                        FastLiveKind::BuiltinSurface => {
                                            let asset_budget_ok = !has_live_assets
                                                || asset_error.is_some()
                                                || (visits + 2
                                                    <= engine_model::MAX_ASSET_REFERENCE_VISITS
                                                    && references
                                                        < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
                                            if asset_budget_ok
                                                && let Some(s) = entity.get::<Surface>()
                                                && is_valid_builtin_surface(
                                                    s,
                                                    &mut last_valid_program,
                                                )
                                            {
                                                if !missing.is_empty() {
                                                    ensure_entity_path(
                                                        &mut path,
                                                        id,
                                                        meta.canonical_uuid,
                                                    );
                                                    for &(c_idx, r_idx) in
                                                        &missing_reqs_ref[missing.clone()]
                                                    {
                                                        let req_name = &model
                                                            .component_requires(codecs[c_idx].1)
                                                            [r_idx];
                                                        chunk_diags.push(
                                                            engine_model::Diagnostic::new(
                                                                "missing_component",
                                                                format!("{path}/components"),
                                                                format!(
                                                                    "This entity requires component {req_name}."
                                                                ),
                                                            ),
                                                        );
                                                    }
                                                }
                                                if has_live_assets && asset_error.is_none() {
                                                    visits += 2;
                                                    references += 1;
                                                }
                                                continue;
                                            }
                                        }
                                        FastLiveKind::BuiltinPresentation => {
                                            if let Some(p) = entity.get::<Presentation>()
                                                && p.role.len() <= 96
                                            {
                                                if !missing.is_empty() {
                                                    ensure_entity_path(
                                                        &mut path,
                                                        id,
                                                        meta.canonical_uuid,
                                                    );
                                                    for &(c_idx, r_idx) in
                                                        &missing_reqs_ref[missing.clone()]
                                                    {
                                                        let req_name = &model
                                                            .component_requires(codecs[c_idx].1)
                                                            [r_idx];
                                                        chunk_diags.push(
                                                            engine_model::Diagnostic::new(
                                                                "missing_component",
                                                                format!("{path}/components"),
                                                                format!(
                                                                    "This entity requires component {req_name}."
                                                                ),
                                                            ),
                                                        );
                                                    }
                                                }
                                                continue;
                                            }
                                        }
                                        FastLiveKind::BuiltinMaterial => {
                                            if let Some(m) = entity.get::<Material>()
                                                && let Some((m_visits, m_refs)) =
                                                    is_valid_builtin_material(
                                                        m,
                                                        &mut last_valid_texture,
                                                    )
                                                && (!has_live_assets
                                                    || asset_error.is_some()
                                                    || (visits + m_visits
                                                        <= engine_model::MAX_ASSET_REFERENCE_VISITS
                                                        && references + m_refs
                                                            <= engine_model::MAX_RESOLVED_ASSET_REFERENCES))
                                            {
                                                if !missing.is_empty() {
                                                    ensure_entity_path(
                                                        &mut path,
                                                        id,
                                                        meta.canonical_uuid,
                                                    );
                                                    for &(c_idx, r_idx) in
                                                        &missing_reqs_ref[missing.clone()]
                                                    {
                                                        let req_name = &model
                                                            .component_requires(codecs[c_idx].1)
                                                            [r_idx];
                                                        chunk_diags.push(
                                                            engine_model::Diagnostic::new(
                                                                "missing_component",
                                                                format!("{path}/components"),
                                                                format!(
                                                                    "This entity requires component {req_name}."
                                                                ),
                                                            ),
                                                        );
                                                    }
                                                }
                                                if has_live_assets && asset_error.is_none() {
                                                    visits += m_visits;
                                                    references += m_refs;
                                                }
                                                continue;
                                            }
                                        }
                                        FastLiveKind::BuiltinMesh => {
                                            let asset_budget_ok = !has_live_assets
                                                || asset_error.is_some()
                                                || (visits + 2
                                                    <= engine_model::MAX_ASSET_REFERENCE_VISITS
                                                    && references
                                                        < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
                                            if asset_budget_ok
                                                && let Some(m) = entity.get::<Mesh>()
                                                && is_valid_builtin_mesh(m, &mut last_valid_mesh)
                                            {
                                                if !missing.is_empty() {
                                                    ensure_entity_path(
                                                        &mut path,
                                                        id,
                                                        meta.canonical_uuid,
                                                    );
                                                    for &(c_idx, r_idx) in
                                                        &missing_reqs_ref[missing.clone()]
                                                    {
                                                        let req_name = &model
                                                            .component_requires(codecs[c_idx].1)
                                                            [r_idx];
                                                        chunk_diags.push(
                                                            engine_model::Diagnostic::new(
                                                                "missing_component",
                                                                format!("{path}/components"),
                                                                format!(
                                                                    "This entity requires component {req_name}."
                                                                ),
                                                            ),
                                                        );
                                                    }
                                                }
                                                if has_live_assets && asset_error.is_none() {
                                                    visits += 2;
                                                    references += 1;
                                                }
                                                continue;
                                            }
                                        }
                                        FastLiveKind::Generic => {}
                                    }
                                    let validator = get_validator_ref(codec_idx);
                                    let value = (binding.read_ref)(entity)?;
                                    if !(adapter.eligible)(value) {
                                        return None;
                                    }
                                    let live_diags = validator.validate_at(value, "")?;
                                    if !live_diags.is_empty() {
                                        ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                        let segment =
                                            engine_model::pointer_segment_escaped(comp_name);
                                        for mut diag in live_diags {
                                            diag.path =
                                                format!("{path}/components/{segment}{}", diag.path);
                                            chunk_diags.push(diag);
                                        }
                                    }
                                    if !missing.is_empty() {
                                        ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                        for &(c_idx, r_idx) in &missing_reqs_ref[missing.clone()] {
                                            let req_name =
                                                &model.component_requires(codecs[c_idx].1)[r_idx];
                                            chunk_diags.push(engine_model::Diagnostic::new(
                                                "missing_component",
                                                format!("{path}/components"),
                                                format!(
                                                    "This entity requires component {req_name}."
                                                ),
                                            ));
                                        }
                                    }
                                    if has_live_assets
                                        && asset_error.is_none()
                                        && validator.has_live_asset_refs()
                                    {
                                        let asset_result = validator.validate_asset_refs(
                                            value,
                                            &mut visits,
                                            &mut references,
                                        )?;
                                        if let Err(mut error) = asset_result {
                                            ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                            let segment =
                                                engine_model::pointer_segment_escaped(comp_name);
                                            error.path = format!(
                                                "{path}/components/{segment}{}",
                                                error.path
                                            );
                                            asset_error = Some(error);
                                        }
                                    }
                                }
                                if let Some(error) = asset_error {
                                    chunk_diags.push(error);
                                }
                                if bail_on_error && !chunk_diags.is_empty() {
                                    return None;
                                }
                            }
                            Some((chunk_diags, chunk_any_parent))
                        },
                    );

                    for chunk in chunks {
                        let Some((chunk_diags, chunk_any_parent)) = chunk else {
                            return Ok(None);
                        };
                        any_parent |= chunk_any_parent;
                        diagnostics.extend(chunk_diags);
                    }
                    if any_parent {
                        self.validate_world_hierarchy_filtered(
                            &mut diagnostics,
                            &skip,
                            reparent,
                            has_skip,
                            scratch,
                        );
                    }
                    if !diagnostics.is_empty() {
                        if bail_on_error {
                            return Ok(None);
                        }
                        return Err(serde_json::to_string(&diagnostics).unwrap());
                    }
                    return Ok(Some(()));
                }
            }

            // Format `/entities/<id>` lazily only when an entity emits a diagnostic, avoiding
            // per-entity and per-component string formatting on valid frames.
            let mut path = String::new();
            let mut last_valid_texture: Option<&str> = None;
            let mut last_valid_program: Option<&str> = None;
            let mut last_valid_mesh: Option<&str> = None;
            for (id, meta) in &self.entities {
                if skip(id) {
                    continue;
                }
                path.clear();
                if !meta.canonical_uuid {
                    ensure_entity_path(&mut path, id, false);
                    engine_model::validate_id(id, &path, &mut diagnostics);
                }
                if id == self.scene_id {
                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                    diagnostics.push(engine_model::Diagnostic::new(
                        "duplicate_id",
                        &path,
                        "The scene and an entity cannot share an ID.",
                    ));
                }
                if !meta.label_valid {
                    let before_label = diagnostics.len();
                    engine_model::validate_label(&meta.label, "", &mut diagnostics);
                    if diagnostics.len() > before_label {
                        ensure_entity_path(&mut path, id, meta.canonical_uuid);
                        for diag in &mut diagnostics[before_label..] {
                            diag.path = format!("{path}/label");
                        }
                    }
                }
                let effective_parent = if let Some((target, new_parent)) = reparent
                    && id == target
                {
                    new_parent
                } else {
                    meta.parent.as_deref()
                };
                if let Some(parent) = effective_parent {
                    any_parent = true;
                    let before_parent = diagnostics.len();
                    engine_model::validate_id(parent, "", &mut diagnostics);
                    let missing_parent = !self.entities.contains_key(parent) || skip(parent);
                    if diagnostics.len() > before_parent || missing_parent {
                        ensure_entity_path(&mut path, id, meta.canonical_uuid);
                        let parent_path = format!("{path}/parent");
                        for diag in &mut diagnostics[before_parent..] {
                            diag.path = parent_path.clone();
                        }
                        if missing_parent {
                            diagnostics.push(engine_model::Diagnostic::new(
                                "missing_parent",
                                parent_path,
                                format!("Parent entity {parent} does not exist."),
                            ));
                        }
                    }
                }
                if bail_on_error && !diagnostics.is_empty() {
                    return Ok(None);
                }
                let entity = self.ecs.entity(meta.entity);
                let archetype = entity.archetype();
                let arch_idx = archetype.id().index();
                let (start, end, has_live_assets) = *scratch.arch_ranges[arch_idx]
                    .get_or_insert_with(|| {
                        let s = scratch.arch_codecs.len();
                        let mut has_live_assets = false;
                        for (codec_idx, &(comp_id, _, _, _)) in codecs.iter().enumerate() {
                            if archetype.contains(comp_id) {
                                if get_validator(codec_idx).has_live_asset_refs() {
                                    has_live_assets = true;
                                }
                                // Record missing siblings per member so their diagnostics
                                // follow that member's own validation errors.
                                let first = scratch.missing_req_indices.len();
                                let req_range = scratch.codec_req_ranges[codec_idx].clone();
                                for &(req_idx, req_id) in &scratch.codec_req_ids[req_range] {
                                    if !req_id.is_some_and(|id| archetype.contains(id)) {
                                        scratch.missing_req_indices.push((codec_idx, req_idx));
                                    }
                                }
                                scratch
                                    .arch_codecs
                                    .push((codec_idx, first..scratch.missing_req_indices.len()));
                            }
                        }
                        (s, scratch.arch_codecs.len(), has_live_assets)
                    });
                let members = &scratch.arch_codecs[start..end];
                if members.len() > engine_model::MAX_COMPONENTS_PER_ENTITY {
                    return Ok(None);
                }
                let mut visits = 0usize;
                let mut references = 0usize;
                let mut asset_error: Option<engine_model::Diagnostic> = None;
                for &(codec_idx, ref missing) in members {
                    let (_, comp_name, binding, adapter) = codecs[codec_idx];
                    match adapter.fast_kind {
                        FastLiveKind::BuiltinTransform => {
                            if let Some(t) = entity.get::<Transform>()
                                && is_valid_builtin_transform(t)
                            {
                                if !missing.is_empty() {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    for &(c_idx, r_idx) in
                                        &scratch.missing_req_indices[missing.clone()]
                                    {
                                        let req_name = &self
                                            .registry
                                            .model
                                            .component_requires(codecs[c_idx].1)[r_idx];
                                        diagnostics.push(engine_model::Diagnostic::new(
                                            "missing_component",
                                            format!("{path}/components"),
                                            format!("This entity requires component {req_name}."),
                                        ));
                                    }
                                }
                                continue;
                            }
                        }
                        FastLiveKind::BuiltinShape => {
                            if let Some(s) = entity.get::<Shape>()
                                && is_valid_builtin_shape(s)
                            {
                                if !missing.is_empty() {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    for &(c_idx, r_idx) in
                                        &scratch.missing_req_indices[missing.clone()]
                                    {
                                        let req_name = &self
                                            .registry
                                            .model
                                            .component_requires(codecs[c_idx].1)[r_idx];
                                        diagnostics.push(engine_model::Diagnostic::new(
                                            "missing_component",
                                            format!("{path}/components"),
                                            format!("This entity requires component {req_name}."),
                                        ));
                                    }
                                }
                                continue;
                            }
                        }
                        FastLiveKind::BuiltinSprite => {
                            let asset_budget_ok = !has_live_assets
                                || asset_error.is_some()
                                || (visits + 2 <= engine_model::MAX_ASSET_REFERENCE_VISITS
                                    && references < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
                            if asset_budget_ok
                                && let Some(s) = entity.get::<Sprite>()
                                && is_valid_builtin_sprite(s, &mut last_valid_texture)
                            {
                                if !missing.is_empty() {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    for &(c_idx, r_idx) in
                                        &scratch.missing_req_indices[missing.clone()]
                                    {
                                        let req_name = &self
                                            .registry
                                            .model
                                            .component_requires(codecs[c_idx].1)[r_idx];
                                        diagnostics.push(engine_model::Diagnostic::new(
                                            "missing_component",
                                            format!("{path}/components"),
                                            format!("This entity requires component {req_name}."),
                                        ));
                                    }
                                }
                                if has_live_assets && asset_error.is_none() {
                                    visits += 2;
                                    references += 1;
                                }
                                continue;
                            }
                        }
                        FastLiveKind::BuiltinSurface => {
                            let asset_budget_ok = !has_live_assets
                                || asset_error.is_some()
                                || (visits + 2 <= engine_model::MAX_ASSET_REFERENCE_VISITS
                                    && references < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
                            if asset_budget_ok
                                && let Some(s) = entity.get::<Surface>()
                                && is_valid_builtin_surface(s, &mut last_valid_program)
                            {
                                if !missing.is_empty() {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    for &(c_idx, r_idx) in
                                        &scratch.missing_req_indices[missing.clone()]
                                    {
                                        let req_name = &self
                                            .registry
                                            .model
                                            .component_requires(codecs[c_idx].1)[r_idx];
                                        diagnostics.push(engine_model::Diagnostic::new(
                                            "missing_component",
                                            format!("{path}/components"),
                                            format!("This entity requires component {req_name}."),
                                        ));
                                    }
                                }
                                if has_live_assets && asset_error.is_none() {
                                    visits += 2;
                                    references += 1;
                                }
                                continue;
                            }
                        }
                        FastLiveKind::BuiltinPresentation => {
                            if let Some(p) = entity.get::<Presentation>()
                                && p.role.len() <= 96
                            {
                                if !missing.is_empty() {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    for &(c_idx, r_idx) in
                                        &scratch.missing_req_indices[missing.clone()]
                                    {
                                        let req_name = &self
                                            .registry
                                            .model
                                            .component_requires(codecs[c_idx].1)[r_idx];
                                        diagnostics.push(engine_model::Diagnostic::new(
                                            "missing_component",
                                            format!("{path}/components"),
                                            format!("This entity requires component {req_name}."),
                                        ));
                                    }
                                }
                                continue;
                            }
                        }
                        FastLiveKind::BuiltinMaterial => {
                            if let Some(m) = entity.get::<Material>()
                                && let Some((m_visits, m_refs)) =
                                    is_valid_builtin_material(m, &mut last_valid_texture)
                                && (!has_live_assets
                                    || asset_error.is_some()
                                    || (visits + m_visits
                                        <= engine_model::MAX_ASSET_REFERENCE_VISITS
                                        && references + m_refs
                                            <= engine_model::MAX_RESOLVED_ASSET_REFERENCES))
                            {
                                if !missing.is_empty() {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    for &(c_idx, r_idx) in
                                        &scratch.missing_req_indices[missing.clone()]
                                    {
                                        let req_name = &self
                                            .registry
                                            .model
                                            .component_requires(codecs[c_idx].1)[r_idx];
                                        diagnostics.push(engine_model::Diagnostic::new(
                                            "missing_component",
                                            format!("{path}/components"),
                                            format!("This entity requires component {req_name}."),
                                        ));
                                    }
                                }
                                if has_live_assets && asset_error.is_none() {
                                    visits += m_visits;
                                    references += m_refs;
                                }
                                continue;
                            }
                        }
                        FastLiveKind::BuiltinMesh => {
                            let asset_budget_ok = !has_live_assets
                                || asset_error.is_some()
                                || (visits + 2 <= engine_model::MAX_ASSET_REFERENCE_VISITS
                                    && references < engine_model::MAX_RESOLVED_ASSET_REFERENCES);
                            if asset_budget_ok
                                && let Some(m) = entity.get::<Mesh>()
                                && is_valid_builtin_mesh(m, &mut last_valid_mesh)
                            {
                                if !missing.is_empty() {
                                    ensure_entity_path(&mut path, id, meta.canonical_uuid);
                                    for &(c_idx, r_idx) in
                                        &scratch.missing_req_indices[missing.clone()]
                                    {
                                        let req_name = &self
                                            .registry
                                            .model
                                            .component_requires(codecs[c_idx].1)[r_idx];
                                        diagnostics.push(engine_model::Diagnostic::new(
                                            "missing_component",
                                            format!("{path}/components"),
                                            format!("This entity requires component {req_name}."),
                                        ));
                                    }
                                }
                                if has_live_assets && asset_error.is_none() {
                                    visits += 2;
                                    references += 1;
                                }
                                continue;
                            }
                        }
                        FastLiveKind::Generic => {}
                    }
                    let validator = get_validator(codec_idx);
                    let Some(value) = (binding.read_ref)(entity) else {
                        return Ok(None);
                    };
                    if !(adapter.eligible)(value) {
                        return Ok(None);
                    }
                    let Some(live_diags) = validator.validate_at(value, "") else {
                        return Ok(None);
                    };
                    if !live_diags.is_empty() {
                        ensure_entity_path(&mut path, id, meta.canonical_uuid);
                        let segment = engine_model::pointer_segment_escaped(comp_name);
                        for mut diag in live_diags {
                            diag.path = format!("{path}/components/{segment}{}", diag.path);
                            diagnostics.push(diag);
                        }
                    }
                    if !missing.is_empty() {
                        ensure_entity_path(&mut path, id, meta.canonical_uuid);
                        for &(c_idx, r_idx) in &scratch.missing_req_indices[missing.clone()] {
                            let req_name =
                                &self.registry.model.component_requires(codecs[c_idx].1)[r_idx];
                            diagnostics.push(engine_model::Diagnostic::new(
                                "missing_component",
                                format!("{path}/components"),
                                format!("This entity requires component {req_name}."),
                            ));
                        }
                    }
                    // Shared per-entity asset-reference budget matching `Scene::validate_registry_values`.
                    // Deferred until after all component diagnostics on this entity so diagnostic order
                    // and ineligible-value fallback remain identical.
                    if has_live_assets && asset_error.is_none() && validator.has_live_asset_refs() {
                        let Some(asset_result) =
                            validator.validate_asset_refs(value, &mut visits, &mut references)
                        else {
                            return Ok(None);
                        };
                        if let Err(mut error) = asset_result {
                            ensure_entity_path(&mut path, id, meta.canonical_uuid);
                            let segment = engine_model::pointer_segment_escaped(comp_name);
                            error.path = format!("{path}/components/{segment}{}", error.path);
                            asset_error = Some(error);
                        }
                    }
                }
                if let Some(error) = asset_error {
                    diagnostics.push(error);
                }
                if bail_on_error && !diagnostics.is_empty() {
                    return Ok(None);
                }
            }
            if any_parent {
                self.validate_world_hierarchy_filtered(
                    &mut diagnostics,
                    &skip,
                    reparent,
                    has_skip,
                    scratch,
                );
            }
            if !diagnostics.is_empty() {
                if bail_on_error {
                    return Ok(None);
                }
                return Err(serde_json::to_string(&diagnostics).unwrap());
            }
            Ok(Some(()))
        })
    }
    pub(crate) fn present_codecs_and_names(
        &self,
    ) -> (
        Vec<(bevy_ecs::component::ComponentId, &String, &ComponentBinding)>,
        BTreeSet<&str>,
    ) {
        let non_empty: Vec<_> = self
            .ecs
            .archetypes()
            .iter()
            .filter(|archetype| !archetype.is_empty())
            .collect();
        if non_empty.is_empty() {
            return (Vec::new(), BTreeSet::new());
        }
        let components = self.ecs.components();
        let mut present_codecs = Vec::new();
        let mut present = BTreeSet::new();
        for (name, binding) in &self.registry.components {
            let Some(id) = components.get_id(binding.ty) else {
                continue;
            };
            if non_empty.iter().any(|archetype| archetype.contains(id)) {
                present.insert(name.as_str());
                present_codecs.push((id, name, binding));
            }
        }
        (present_codecs, present)
    }
    /// Verify in O(archetypes) that every non-empty ECS archetype carrying `engine.surface@1`
    /// also carries one of the supported geometry or trail-emitter components required by the
    /// built-in `engine.render_extensions.owners@1` scene validator.
    fn all_surface_archetypes_have_supported_geometry(
        &self,
        present_codecs: &[(bevy_ecs::component::ComponentId, &String, &ComponentBinding)],
    ) -> bool {
        let Some(&(surface_id, _, _)) = present_codecs
            .iter()
            .find(|(_, name, _)| name.as_str() == "engine.surface@1")
        else {
            return true;
        };
        let mut geometry_ids = [None; SURFACE_SUPPORTED_GEOMETRY.len()];
        let mut geometry_len = 0usize;
        for &(id, name, _) in present_codecs {
            if SURFACE_SUPPORTED_GEOMETRY.contains(&name.as_str()) {
                geometry_ids[geometry_len] = Some(id);
                geometry_len += 1;
            }
        }
        if geometry_len == 0 {
            return false;
        }
        let geometry_ids = &geometry_ids[..geometry_len];
        for archetype in self.ecs.archetypes().iter() {
            if archetype.is_empty() || !archetype.contains(surface_id) {
                continue;
            }
            if !geometry_ids
                .iter()
                .flatten()
                .any(|&geom_id| archetype.contains(geom_id))
            {
                return false;
            }
        }
        true
    }
    /// Verify in O(archetypes) that every non-empty ECS archetype carrying `engine.sprite@1`
    /// carries neither `engine.shape@1` nor `engine.mesh@1`, matching `engine.presentation2d@1`
    /// when `camera2d`, `tilemap`, and `light2d_receiver` are absent.
    fn all_sprite_archetypes_conflict_free(
        &self,
        present_codecs: &[(bevy_ecs::component::ComponentId, &String, &ComponentBinding)],
    ) -> bool {
        if self.entities.len() > engine_model::MAX_ENTITIES {
            return false;
        }
        let Some(&(sprite_id, _, _)) = present_codecs
            .iter()
            .find(|(_, name, _)| name.as_str() == "engine.sprite@1")
        else {
            return true;
        };
        let shape_id = present_codecs
            .iter()
            .find(|(_, name, _)| name.as_str() == engine_model::SHAPE)
            .map(|&(id, _, _)| id);
        let mesh_id = present_codecs
            .iter()
            .find(|(_, name, _)| name.as_str() == "engine.mesh@1")
            .map(|&(id, _, _)| id);
        if shape_id.is_none() && mesh_id.is_none() {
            return true;
        }
        for archetype in self.ecs.archetypes().iter() {
            if archetype.is_empty() || !archetype.contains(sprite_id) {
                continue;
            }
            if shape_id.is_some_and(|id| archetype.contains(id))
                || mesh_id.is_some_and(|id| archetype.contains(id))
            {
                return false;
            }
        }
        true
    }
    pub(crate) fn direct_live_codecs<'a>(
        &'a self,
        present_codecs: &[(
            bevy_ecs::component::ComponentId,
            &'a String,
            &'a ComponentBinding,
        )],
        present: &BTreeSet<&str>,
        live_names: &BTreeSet<String>,
    ) -> Option<
        Vec<(
            bevy_ecs::component::ComponentId,
            &'a String,
            &'a ComponentBinding,
            &'a RuntimeComponentBinding,
        )>,
    > {
        if self.registry.model.has_active_scene_validators(present) {
            let mut active_handled = false;
            if self
                .registry
                .model
                .active_scene_validators_only_builtin_surface_owners(present)
                && self.all_surface_archetypes_have_supported_geometry(present_codecs)
            {
                active_handled = true;
            } else if present.contains("engine.sprite@1")
                && !present.contains("engine.camera2d@1")
                && !present.contains("engine.tilemap@1")
                && !present.contains(engine_model::LIGHT2D_RECEIVER)
                && !self
                    .registry
                    .model
                    .has_active_scene_validators(&BTreeSet::from(["engine.sprite@1"]))
                && self.all_sprite_archetypes_conflict_free(present_codecs)
            {
                let mut without_sprite = present.clone();
                without_sprite.remove("engine.sprite@1");
                if !self
                    .registry
                    .model
                    .has_active_scene_validators(&without_sprite)
                    || (self
                        .registry
                        .model
                        .active_scene_validators_only_builtin_surface_owners(&without_sprite)
                        && self.all_surface_archetypes_have_supported_geometry(present_codecs))
                {
                    active_handled = true;
                }
            }
            if !active_handled {
                return None;
            }
        }
        if live_names.len() < present_codecs.len() {
            return None;
        }
        let mut direct_codecs = Vec::with_capacity(present_codecs.len());
        for &(id, name, binding) in present_codecs {
            if live_names.contains(name)
                && let Some(adapter) = &binding.runtime_eligible
                && (!self.registry.model.component_has_asset_references(name)
                    || self.registry.model.component_has_live_asset_refs(name))
                && self.registry.model.runtime_validation_type(name) == Some(binding.ty)
                && self
                    .registry
                    .model
                    .runtime_component_registration_matches(name, &adapter.registration)
            {
                direct_codecs.push((id, name, binding, adapter));
            } else {
                return None;
            }
        }
        Some(direct_codecs)
    }
    pub(crate) fn validate_world_invariants(&self) -> Result<(), String> {
        self.validate_lifecycle()?;
        jobs::validate_world(self)?;
        spatial_overlaps::validate_world(self)?;
        swept_triggers::validate_world(self)?;
        self.validate_relationships()?;
        self.validate_change_tracking()
    }
    pub(crate) fn all_present_components_trusted_decode(&self) -> bool {
        let (present_codecs, _) = self.present_codecs_and_names();
        present_codecs
            .iter()
            .all(|(_, _, binding)| binding.trusted_decode)
    }
    /// Visit resources in canonical key order. Digest readers can release each
    /// encoded value before allocating the next one.
    pub(crate) fn checked_resources(
        &self,
    ) -> impl ExactSizeIterator<Item = Result<(&str, Value), String>> {
        self.registry
            .resources
            .iter()
            .zip(&self.resources)
            .map(|((name, binding), resource)| {
                let value = binding.encode_checked(name, resource.as_ref())?;
                Ok((name.as_str(), value))
            })
    }
    pub(crate) fn resource_values(&self) -> Result<BTreeMap<String, Value>, String> {
        self.checked_resources()
            .map(|row| row.map(|(name, value)| (name.to_owned(), value)))
            .collect()
    }
    pub(crate) fn invalidate_validation_cache(&self) {
        if let Ok(mut cache) = self.validation_cache.try_lock() {
            cache.invalidate();
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        self.validate_world_inner(None, ValidationOutput::Discard)
            .map(|_| ())
    }

    pub(crate) fn validate_and_scene(&self) -> Result<Scene, String> {
        self.validate_world_inner(None, ValidationOutput::Complete)
            .map(|scene| scene.expect("Materialized validated scene"))
    }

    /// Visit every ECS entity that may have mutated since the cached validation point.
    /// Returns `false` if the visitor short-circuits on a failure or ineligible value.
    fn for_each_dirty_validation_entity(
        &self,
        last_closed_tick: bevy_ecs::change_detection::Tick,
        last_step_seq: u64,
        last_mutation_seq: u64,
        this_run: bevy_ecs::change_detection::Tick,
        mut check_entity_changed: impl FnMut(bevy_ecs::world::EntityRef<'_>) -> bool,
        mut visit: impl FnMut(EntityHandle, Entity, &str) -> bool,
    ) -> bool {
        let step_seq = self.tick_dirty.hash_step_seq();
        let curr_needs_scan = self.tick_dirty.curr_hash_needs_ecs_scan();
        let prev_needs_scan = self.tick_dirty.prev_hash_needs_ecs_scan();
        if !curr_needs_scan && step_seq == last_step_seq {
            if self.tick_dirty.mutation_seq() == last_mutation_seq {
                return true;
            }
            for &raw in self.tick_dirty.curr_hash_dirty_handles() {
                let handle = EntityHandle(raw);
                if let Some((id, meta)) = self.entities.get_by_handle(handle)
                    && !visit(handle, meta.entity, id)
                {
                    return false;
                }
            }
            return true;
        }
        if !curr_needs_scan && !prev_needs_scan && step_seq == last_step_seq.wrapping_add(1) {
            if last_mutation_seq != self.tick_dirty.prev_mutation_seq() {
                for &raw in self.tick_dirty.prev_hash_dirty_handles() {
                    let handle = EntityHandle(raw);
                    if let Some((id, meta)) = self.entities.get_by_handle(handle)
                        && !visit(handle, meta.entity, id)
                    {
                        return false;
                    }
                }
            }
            for &raw in self.tick_dirty.curr_hash_dirty_handles() {
                let handle = EntityHandle(raw);
                if let Some((id, meta)) = self.entities.get_by_handle(handle)
                    && !visit(handle, meta.entity, id)
                {
                    return false;
                }
            }
            return true;
        }
        // Fallback when `TypedQuery<Write>` ran or step sequence jumped: scan Bevy change ticks.
        let _ = (last_closed_tick, this_run);
        for (&handle, &ent) in self
            .entities
            .ordered_handles()
            .iter()
            .zip(self.entities.ordered_ecs())
        {
            let entity_ref = self.ecs.entity(ent);
            if check_entity_changed(entity_ref) {
                let (id, _) = self
                    .entities
                    .get_by_handle(handle)
                    .expect("live ordered handle");
                if !visit(handle, ent, id) {
                    return false;
                }
            }
        }
        true
    }

    /// O(dirty) Mode 1 steady-state direct-live validation (with optional dirty-scoped
    /// watched scene validators and per-dirty-entity live guards). Returns `true` iff every
    /// dirty entity and any triggered watched scene validator passed with zero diagnostics;
    /// returns `false` to trigger an exact full O(N) fallback preserving bit-identical
    /// diagnostic ordering.
    #[allow(clippy::too_many_arguments)]
    fn validate_direct_live_dirty(
        &self,
        state: &mut DirectLiveState,
        resource_versions: &[u64],
        last_closed_tick: bevy_ecs::change_detection::Tick,
        last_step_seq: u64,
        last_mutation_seq: u64,
        this_run: bevy_ecs::change_detection::Tick,
    ) -> bool {
        state.dirty_codecs.fill(false);
        state.dirty_handles.clear();
        state.dirty_validator_indices.clear();

        let codecs = &state.codecs;
        let arch_ranges = &state.arch_ranges;
        let arch_codecs = &state.arch_codecs;
        let has_any_parent = state.has_any_parent;
        let transform_codec_idx = state.transform_codec_idx;
        let has_watched = !state.watched_validators.is_empty();
        let dirty_codecs = &mut state.dirty_codecs;
        let dirty_handles = &mut state.dirty_handles;

        let mut any_dirty_ancestor_transform = false;
        let mut last_valid_texture: Option<&str> = None;
        let mut last_valid_program: Option<&str> = None;
        let mut last_valid_mesh: Option<&str> = None;

        let step_seq = self.tick_dirty.hash_step_seq();
        let effective_since_tick = if step_seq == last_step_seq.wrapping_add(1)
            && last_mutation_seq == self.tick_dirty.prev_mutation_seq()
        {
            // No mutations occurred after the prior step's validation before
            // `finish_tick_dirty()` advanced the ECS change tick, so every write
            // stamped at `last_closed_tick + 1` was already validated on that step.
            bevy_ecs::change_detection::Tick::new(last_closed_tick.get().wrapping_add(1))
        } else {
            last_closed_tick
        };

        let components_ok = self.for_each_dirty_validation_entity(
            effective_since_tick,
            last_step_seq,
            last_mutation_seq,
            this_run,
            |entity_ref| {
                let Some((start, end, _, _)) = arch_ranges[entity_ref.archetype().id().index()]
                else {
                    return true;
                };
                arch_codecs[start..end].iter().any(|&codec_idx| {
                    entity_ref
                        .get_change_ticks_by_id(codecs[codec_idx].comp_id)
                        .is_some_and(|ticks| ticks.is_changed(effective_since_tick, this_run))
                })
            },
            |handle, ent, _id| {
                let entity = self.ecs.entity(ent);
                let Some((start, end, has_live_assets, has_non_live_assets)) =
                    arch_ranges[entity.archetype().id().index()]
                else {
                    return false;
                };
                let mut entity_changed = false;
                let mut entity_dirty_assets = false;
                for &codec_idx in &arch_codecs[start..end] {
                    let codec = &codecs[codec_idx];
                    if !entity
                        .get_change_ticks_by_id(codec.comp_id)
                        .is_some_and(|ticks| ticks.is_changed(effective_since_tick, this_run))
                    {
                        continue;
                    }
                    entity_changed = true;
                    dirty_codecs[codec_idx] = true;
                    if Some(codec_idx) == transform_codec_idx
                        && has_any_parent
                        && self.entity_has_children(ent)
                    {
                        any_dirty_ancestor_transform = true;
                    }
                    let Some(live) = codec.live.as_ref() else {
                        return false;
                    };
                    if codec.has_any_assets {
                        entity_dirty_assets = true;
                    }
                    match live.fast_kind {
                        FastLiveKind::BuiltinTransform => {
                            if let Some(t) = entity.get::<Transform>()
                                && is_valid_builtin_transform(t)
                            {
                                continue;
                            }
                            return false;
                        }
                        FastLiveKind::BuiltinShape => {
                            if let Some(s) = entity.get::<Shape>()
                                && is_valid_builtin_shape(s)
                            {
                                continue;
                            }
                            return false;
                        }
                        FastLiveKind::BuiltinSprite => {
                            if let Some(s) = entity.get::<Sprite>()
                                && is_valid_builtin_sprite(s, &mut last_valid_texture)
                            {
                                continue;
                            }
                            return false;
                        }
                        FastLiveKind::BuiltinSurface => {
                            if let Some(s) = entity.get::<Surface>()
                                && is_valid_builtin_surface(s, &mut last_valid_program)
                            {
                                continue;
                            }
                            return false;
                        }
                        FastLiveKind::BuiltinPresentation => {
                            if let Some(p) = entity.get::<Presentation>()
                                && p.role.len() <= 96
                            {
                                continue;
                            }
                            return false;
                        }
                        FastLiveKind::BuiltinMaterial => {
                            if let Some(m) = entity.get::<Material>()
                                && is_valid_builtin_material(m, &mut last_valid_texture).is_some()
                            {
                                continue;
                            }
                            return false;
                        }
                        FastLiveKind::BuiltinMesh => {
                            if let Some(m) = entity.get::<Mesh>()
                                && is_valid_builtin_mesh(m, &mut last_valid_mesh)
                            {
                                continue;
                            }
                            return false;
                        }
                        FastLiveKind::Generic => {}
                    }
                    let Some(value) = (live.read_ref)(entity) else {
                        return false;
                    };
                    if !(live.eligible)(value) {
                        return false;
                    }
                    let Some(live_diags) = live.validator.validate_at(value, "") else {
                        return false;
                    };
                    if !live_diags.is_empty() {
                        return false;
                    }
                }
                if entity_dirty_assets {
                    if has_non_live_assets {
                        return false;
                    }
                    if has_live_assets {
                        let mut visits = 0usize;
                        let mut references = 0usize;
                        for &codec_idx in &arch_codecs[start..end] {
                            let codec = &codecs[codec_idx];
                            let Some(live) = codec.live.as_ref() else {
                                if codec.has_any_assets {
                                    return false;
                                }
                                continue;
                            };
                            if !live.has_live_assets {
                                continue;
                            }
                            let Some(value) = (live.read_ref)(entity) else {
                                return false;
                            };
                            let Some(Ok(())) = live.validator.validate_asset_refs(
                                value,
                                &mut visits,
                                &mut references,
                            ) else {
                                return false;
                            };
                        }
                    }
                }
                if entity_changed && has_watched {
                    dirty_handles.push(handle);
                }
                true
            },
        );
        if !components_ok {
            return false;
        }
        if state.watched_validators.is_empty() {
            return true;
        }

        let any_resource_dirty = state.watched_validators.iter().any(|wv| wv.watch_resources)
            && (0..self.resources.len())
                .any(|slot| resource_versions[slot] != self.tick_dirty.resource_version(slot));

        for (wv_idx, wv) in state.watched_validators.iter().enumerate() {
            let mut triggered_uncovered = (wv.watch_resources && any_resource_dirty)
                || (wv.watch_ancestor_transforms && any_dirty_ancestor_transform);
            let mut triggered_covered = false;
            if !triggered_uncovered {
                for &c_idx in &wv.watched_codec_indices {
                    if state.dirty_codecs[c_idx] {
                        if wv
                            .live_guard
                            .as_ref()
                            .is_some_and(|g| g.covered_codec_indices.contains(&c_idx))
                        {
                            triggered_covered = true;
                        } else {
                            triggered_uncovered = true;
                            break;
                        }
                    }
                }
            }
            if triggered_uncovered {
                state.dirty_validator_indices.push(wv_idx);
            } else if triggered_covered {
                let guard = wv
                    .live_guard
                    .as_ref()
                    .expect("triggered_covered implies live_guard");
                let mut guard_ok = true;
                for &handle in &state.dirty_handles {
                    if !(guard.check_dirty_entity)(self, handle) {
                        guard_ok = false;
                        break;
                    }
                }
                if !guard_ok {
                    state.dirty_validator_indices.push(wv_idx);
                }
            }
        }

        if state.dirty_validator_indices.is_empty() {
            return true;
        }

        // Only a subset of watched scene validators need to execute: reuse the cached
        // scene shell if available so clean validators are skipped completely.
        let Some(shell) = state.shell.as_deref_mut() else {
            return false;
        };
        if !shell.arch_encoded_codecs.is_empty() {
            if this_run.get().wrapping_sub(shell.last_synced_tick.get())
                >= MAX_SAFE_VALIDATION_TICK_DELTA
            {
                return false;
            }
            let sync_since = shell.last_synced_tick;
            for (id, meta) in &self.entities {
                let entity = self.ecs.entity(meta.entity);
                let Some((_, _, es, ee)) = shell.arch_ranges[entity.archetype().id().index()]
                else {
                    return false;
                };
                if es >= ee {
                    continue;
                }
                let Some(entity_def) = shell.scene.entities.get_mut(id) else {
                    return false;
                };
                for &idx in &shell.arch_encoded_codecs[es..ee] {
                    let codec = &shell.codecs[idx];
                    if !entity
                        .get_change_ticks_by_id(codec.comp_id)
                        .is_some_and(|ticks| ticks.is_changed(sync_since, this_run))
                    {
                        continue;
                    }
                    match (codec.encode_checked)(&self.ecs, meta.entity, &codec.name) {
                        Ok(Some(val)) => {
                            if let Some(slot) = entity_def.components.get_mut(&codec.name) {
                                *slot = val;
                            } else {
                                return false;
                            }
                        }
                        _ => return false,
                    }
                }
            }
            shell.last_synced_tick =
                bevy_ecs::change_detection::Tick::new(this_run.get().wrapping_sub(1));
        }

        let mut live = engine_model::RuntimeValidationValues::with_capacity(shell.total_live_slots);
        for (id, meta) in &self.entities {
            let entity = self.ecs.entity(meta.entity);
            let Some((ls, le, _, _)) = shell.arch_ranges[entity.archetype().id().index()] else {
                return false;
            };
            for &idx in &shell.arch_live_codecs[ls..le] {
                let codec = &shell.codecs[idx];
                let Some(value) = (codec.read_ref)(entity) else {
                    return false;
                };
                live.insert_sync(id, &codec.name, value);
            }
        }
        let present_refs: Vec<&str> = shell.present_names.iter().map(String::as_str).collect();
        let selected_names: Vec<&str> = state
            .dirty_validator_indices
            .iter()
            .map(|&idx| state.watched_validators[idx].name.as_str())
            .collect();
        let errors = shell.scene.validate_selected_scene_validators(
            &self.registry.model,
            (!live.is_empty()).then_some(&live),
            present_refs,
            &selected_names,
        );
        // Any error falls back to full validation to guarantee 100% bit-identical
        // diagnostic ordering and formatting.
        errors.is_empty()
    }

    fn build_direct_live_cache(
        &self,
        direct_codecs: &[(
            bevy_ecs::component::ComponentId,
            &String,
            &ComponentBinding,
            &RuntimeComponentBinding,
        )],
    ) -> Option<ValidationCacheMode> {
        let mut codecs = Vec::with_capacity(direct_codecs.len());
        let mut transform_codec_idx = None;
        for (idx, &(comp_id, name, binding, adapter)) in direct_codecs.iter().enumerate() {
            let validator = self.registry.model.live_component_validator(name)?.clone();
            let has_live_assets = validator.has_live_asset_refs();
            let has_any_assets = self.registry.model.component_has_asset_references(name);
            if name.as_str() == engine_model::TRANSFORM {
                transform_codec_idx = Some(idx);
            }
            codecs.push(CachedDirectCodec {
                comp_id,
                live: Some(CachedDirectLive {
                    read_ref: binding.read_ref,
                    eligible: Arc::clone(&adapter.eligible),
                    fast_kind: adapter.fast_kind,
                    validator,
                    has_live_assets,
                }),
                has_any_assets,
            });
        }
        let archetype_count = self.ecs.archetypes().len();
        let mut arch_ranges = vec![None; archetype_count];
        let mut arch_codecs = Vec::new();
        for archetype in self.ecs.archetypes().iter() {
            if archetype.is_empty() {
                continue;
            }
            let start = arch_codecs.len();
            let mut has_live_assets = false;
            let mut has_non_live_assets = false;
            for (codec_idx, codec) in codecs.iter().enumerate() {
                if archetype.contains(codec.comp_id) {
                    if let Some(live) = &codec.live {
                        has_live_assets |= live.has_live_assets;
                        if codec.has_any_assets && !live.has_live_assets {
                            has_non_live_assets = true;
                        }
                    } else if codec.has_any_assets {
                        has_non_live_assets = true;
                    }
                    arch_codecs.push(codec_idx);
                }
            }
            arch_ranges[archetype.id().index()] = Some((
                start,
                arch_codecs.len(),
                has_live_assets,
                has_non_live_assets,
            ));
        }
        let dirty_codecs = vec![false; codecs.len()];
        Some(ValidationCacheMode::DirectLive(Box::new(DirectLiveState {
            codecs,
            arch_ranges,
            arch_codecs,
            has_any_parent: self.has_any_parent(),
            transform_codec_idx,
            watched_validators: Vec::new(),
            shell: None,
            dirty_codecs,
            dirty_handles: Vec::new(),
            dirty_validator_indices: Vec::new(),
        })))
    }

    fn try_build_watched_direct_live(
        &self,
        present_codecs: &[(bevy_ecs::component::ComponentId, &String, &ComponentBinding)],
        present: &BTreeSet<&str>,
        shell: &mut Option<Box<CachedSceneShell>>,
    ) -> Option<ValidationCacheMode> {
        let active_watched = self
            .registry
            .model
            .active_watched_scene_validators(present)?;
        if active_watched.is_empty() || present_codecs.is_empty() {
            return None;
        }
        let mut codecs = Vec::with_capacity(present_codecs.len());
        let mut codec_index_by_name: FastMap<&str, usize> = FastMap::default();
        let mut transform_codec_idx = None;
        for (idx, &(comp_id, name, binding)) in present_codecs.iter().enumerate() {
            codec_index_by_name.insert(name.as_str(), idx);
            if name.as_str() == engine_model::TRANSFORM {
                transform_codec_idx = Some(idx);
            }
            let has_any_assets = self.registry.model.component_has_asset_references(name);
            let adapter = binding.runtime_eligible.as_ref()?;
            if (has_any_assets && !self.registry.model.component_has_live_asset_refs(name))
                || self.registry.model.runtime_validation_type(name) != Some(binding.ty)
                || !self
                    .registry
                    .model
                    .runtime_component_registration_matches(name, &adapter.registration)
            {
                return None;
            }
            let validator = self.registry.model.live_component_validator(name)?.clone();
            let live = Some(CachedDirectLive {
                read_ref: binding.read_ref,
                eligible: Arc::clone(&adapter.eligible),
                fast_kind: adapter.fast_kind,
                has_live_assets: validator.has_live_asset_refs(),
                validator,
            });
            codecs.push(CachedDirectCodec {
                comp_id,
                live,
                has_any_assets,
            });
        }
        let archetype_count = self.ecs.archetypes().len();
        let mut arch_ranges = vec![None; archetype_count];
        let mut arch_codecs = Vec::new();
        for archetype in self.ecs.archetypes().iter() {
            if archetype.is_empty() {
                continue;
            }
            let start = arch_codecs.len();
            let mut has_live_assets = false;
            let mut has_non_live_assets = false;
            for (codec_idx, codec) in codecs.iter().enumerate() {
                if archetype.contains(codec.comp_id) {
                    if let Some(live) = &codec.live {
                        has_live_assets |= live.has_live_assets;
                        if codec.has_any_assets && !live.has_live_assets {
                            has_non_live_assets = true;
                        }
                    } else if codec.has_any_assets {
                        has_non_live_assets = true;
                    }
                    arch_codecs.push(codec_idx);
                }
            }
            arch_ranges[archetype.id().index()] = Some((
                start,
                arch_codecs.len(),
                has_live_assets,
                has_non_live_assets,
            ));
        }
        let mut watched_validators = Vec::with_capacity(active_watched.len());
        for (name, identity, watch) in active_watched {
            let effective = watch.effective_watched_components(present);
            let mut watched_codec_indices = Vec::new();
            for comp_name in effective {
                if let Some(&idx) = codec_index_by_name.get(comp_name) {
                    watched_codec_indices.push(idx);
                }
            }
            let live_guard = self
                .registry
                .scene_validator_guards
                .get(&name)
                .filter(|guard| Arc::ptr_eq(&guard.identity, &identity))
                .map(|guard| {
                    let covered_codec_indices = guard
                        .covered_components
                        .iter()
                        .filter_map(|comp_name| {
                            codec_index_by_name.get(comp_name.as_str()).copied()
                        })
                        .collect();
                    CachedLiveGuard {
                        covered_codec_indices,
                        check_dirty_entity: Arc::clone(&guard.check_dirty_entity),
                    }
                });
            watched_validators.push(CachedWatchedValidator {
                name,
                watched_codec_indices,
                watch_ancestor_transforms: watch.watch_ancestor_transforms,
                watch_resources: watch.watch_resources,
                live_guard,
            });
        }
        let dirty_codecs = vec![false; codecs.len()];
        Some(ValidationCacheMode::DirectLive(Box::new(DirectLiveState {
            codecs,
            arch_ranges,
            arch_codecs,
            has_any_parent: self.has_any_parent(),
            transform_codec_idx,
            watched_validators,
            shell: shell.take(),
            dirty_codecs,
            dirty_handles: Vec::new(),
            dirty_validator_indices: Vec::new(),
        })))
    }

    fn try_build_scene_shell_box(
        &self,
        present_codecs: &[(bevy_ecs::component::ComponentId, &String, &ComponentBinding)],
        live_names: &BTreeSet<String>,
        scene: Scene,
        actual_live_slots: usize,
        closed_tick: bevy_ecs::change_detection::Tick,
    ) -> Option<Box<CachedSceneShell>> {
        if present_codecs.is_empty() || live_names.len() < present_codecs.len() {
            return None;
        }
        let mut codecs = Vec::with_capacity(present_codecs.len());
        let mut present_names = Vec::with_capacity(present_codecs.len());
        for &(comp_id, name, binding) in present_codecs {
            if !live_names.contains(name) {
                return None;
            }
            let adapter = binding.runtime_eligible.as_ref()?;
            if self.registry.model.runtime_validation_type(name) != Some(binding.ty)
                || !self
                    .registry
                    .model
                    .runtime_component_registration_matches(name, &adapter.registration)
            {
                return None;
            }
            present_names.push(name.clone());
            codecs.push(CachedShellCodec {
                comp_id,
                name: name.clone(),
                read_ref: binding.read_ref,
                encode_checked: binding.encode_checked,
                eligible: Arc::clone(&adapter.eligible),
                asset_refs: self.registry.model.component_has_asset_references(name),
            });
        }
        present_names.sort();
        let archetype_count = self.ecs.archetypes().len();
        let mut arch_ranges = vec![None; archetype_count];
        let mut arch_live_codecs = Vec::new();
        let mut arch_encoded_codecs = Vec::new();
        for archetype in self.ecs.archetypes().iter() {
            if archetype.is_empty() {
                continue;
            }
            let mut asset_components = 0usize;
            for codec in &codecs {
                if archetype.contains(codec.comp_id) && codec.asset_refs {
                    asset_components += 1;
                }
            }
            let mixed_assets = asset_components >= 2;
            let live_start = arch_live_codecs.len();
            let enc_start = arch_encoded_codecs.len();
            for (idx, codec) in codecs.iter().enumerate() {
                if archetype.contains(codec.comp_id) {
                    if !codec.asset_refs || !mixed_assets {
                        arch_live_codecs.push(idx);
                    } else {
                        arch_encoded_codecs.push(idx);
                    }
                }
            }
            arch_ranges[archetype.id().index()] = Some((
                live_start,
                arch_live_codecs.len(),
                enc_start,
                arch_encoded_codecs.len(),
            ));
        }
        let mut expected_live_slots = 0usize;
        for meta in self.entities.values() {
            let arch_idx = self.ecs.entity(meta.entity).archetype().id().index();
            let (ls, le, _, _) = arch_ranges[arch_idx]?;
            expected_live_slots += le - ls;
        }
        // Only cache the shell if every live slot was withheld on this full pass (all values eligible).
        if expected_live_slots != actual_live_slots {
            return None;
        }
        Some(Box::new(CachedSceneShell {
            scene,
            codecs,
            arch_ranges,
            arch_live_codecs,
            arch_encoded_codecs,
            total_live_slots: expected_live_slots,
            present_names,
            last_synced_tick: closed_tick,
        }))
    }

    /// Update any dirty encoded components in `shell.scene` and check eligibility of dirty
    /// live components. Returns `Ok(true)` if the shell is up-to-date and ready to validate,
    /// `Ok(false)` if any dirty live value became ineligible (requiring full fallback), or
    /// `Err(e)` if a dirty encoded component failed wire-checked encoding.
    fn sync_scene_shell_dirty(
        &self,
        shell: &mut CachedSceneShell,
        last_closed_tick: bevy_ecs::change_detection::Tick,
        last_step_seq: u64,
        last_mutation_seq: u64,
        this_run: bevy_ecs::change_detection::Tick,
    ) -> Result<bool, String> {
        let mut encode_error: Option<String> = None;
        let ok = self.for_each_dirty_validation_entity(
            last_closed_tick,
            last_step_seq,
            last_mutation_seq,
            this_run,
            |entity_ref| {
                let Some((ls, le, es, ee)) = shell.arch_ranges[entity_ref.archetype().id().index()]
                else {
                    return true;
                };
                shell.arch_live_codecs[ls..le]
                    .iter()
                    .chain(&shell.arch_encoded_codecs[es..ee])
                    .any(|&idx| {
                        entity_ref
                            .get_change_ticks_by_id(shell.codecs[idx].comp_id)
                            .is_some_and(|ticks| ticks.is_changed(last_closed_tick, this_run))
                    })
            },
            |_handle, ent, id| {
                let entity = self.ecs.entity(ent);
                let Some((ls, le, es, ee)) = shell.arch_ranges[entity.archetype().id().index()]
                else {
                    return false;
                };
                for &idx in &shell.arch_live_codecs[ls..le] {
                    let codec = &shell.codecs[idx];
                    let Some(value) = (codec.read_ref)(entity) else {
                        return false;
                    };
                    if !(codec.eligible)(value) {
                        return false;
                    }
                }
                if es < ee {
                    let Some(entity_def) = shell.scene.entities.get_mut(id) else {
                        return false;
                    };
                    for &idx in &shell.arch_encoded_codecs[es..ee] {
                        let codec = &shell.codecs[idx];
                        if !entity
                            .get_change_ticks_by_id(codec.comp_id)
                            .is_some_and(|ticks| ticks.is_changed(last_closed_tick, this_run))
                        {
                            continue;
                        }
                        match (codec.encode_checked)(&self.ecs, ent, &codec.name) {
                            Ok(Some(val)) => {
                                if let Some(slot) = entity_def.components.get_mut(&codec.name) {
                                    *slot = val;
                                } else {
                                    return false;
                                }
                            }
                            Ok(None) => return false,
                            Err(err) => {
                                encode_error = Some(err);
                                return false;
                            }
                        }
                    }
                }
                true
            },
        );
        if let Some(err) = encode_error {
            return Err(err);
        }
        if ok {
            shell.last_synced_tick =
                bevy_ecs::change_detection::Tick::new(this_run.get().wrapping_sub(1));
        }
        Ok(ok)
    }

    pub(crate) fn validate_world_inner(
        &self,
        mut profiler: Option<&mut profiling::TickProfiler<'_>>,
        output: ValidationOutput<'_>,
    ) -> Result<Option<Scene>, String> {
        use profiling::observe_world_stage;
        let discard_output = matches!(output, ValidationOutput::Discard);
        let need_scene = matches!(output, ValidationOutput::Complete);
        let this_run = self.ecs.read_change_tick();
        let closed_tick = bevy_ecs::change_detection::Tick::new(this_run.get().wrapping_sub(1));

        // Fast steady-state path for `ValidationOutput::Discard`:
        // - Mode 1 (`DirectLive`): O(dirty entities + dirty resources) with zero allocations.
        // - Mode 2 (`SceneShell`): Reuses the exact `Scene` shell with zero per-entity Scene
        //   allocations while still running every active scene validator identically.
        if discard_output
            && let Ok(mut cache) = self.validation_cache.try_lock()
            && cache.matches_world(self, this_run)
        {
            enum CacheHitOutcome {
                Done,
                FallbackFromModel,
                FallbackFromProjection,
            }

            let invariants_clean = cache.invariants_clean(self);
            if let Err(err) = observe_world_stage(&mut profiler, "invariants", || {
                if invariants_clean {
                    Ok(())
                } else {
                    self.validate_world_invariants()
                }
            }) {
                cache.invalidate();
                return Err(err);
            }

            let last_closed_tick = cache.last_closed_tick;
            let last_step_seq = cache.last_step_seq;
            let last_mutation_seq = cache.last_mutation_seq;
            let WorldValidationCache {
                resource_versions,
                mode,
                ..
            } = &mut *cache;

            let outcome = match mode {
                ValidationCacheMode::DirectLive(state) => {
                    observe_world_stage(&mut profiler, "projection", || Ok(()))?;
                    let mut dirty_ok = false;
                    observe_world_stage(&mut profiler, "model", || {
                        dirty_ok = self.validate_direct_live_dirty(
                            state,
                            resource_versions,
                            last_closed_tick,
                            last_step_seq,
                            last_mutation_seq,
                            this_run,
                        );
                        if dirty_ok {
                            return Ok(());
                        }
                        let (present_codecs, present) = self.present_codecs_and_names();
                        let live_names =
                            self.registry.model.runtime_validation_components(&present);
                        let direct_codecs_opt =
                            self.direct_live_codecs(&present_codecs, &present, &live_names);
                        let live_components = (!live_names.is_empty()).then_some(&live_names);
                        if let Some(direct_codecs) = direct_codecs_opt.as_deref()
                            && self.validate_direct_live(direct_codecs)?.is_some()
                        {
                            return Ok(());
                        }
                        let (scene, live) = self.scene_projection::<true>(live_components)?;
                        let scene = scene.expect("Materialized validation projection");
                        #[cfg(all(test, not(target_arch = "wasm32")))]
                        let _staging_phase = entity_lifecycle::staging_bench::enter(
                            entity_lifecycle::staging_bench::Phase::ModelValidation,
                        );
                        let errors = if live.is_empty() {
                            scene.validate_with_registry(&self.registry.model)
                        } else {
                            scene.validate_runtime_projection(&self.registry.model, &live)
                        };
                        if errors.is_empty() {
                            Ok(())
                        } else {
                            Err(serde_json::to_string(&errors).unwrap())
                        }
                    })
                    .inspect_err(|_| cache.invalidate())?;
                    if dirty_ok {
                        CacheHitOutcome::Done
                    } else {
                        CacheHitOutcome::FallbackFromModel
                    }
                }
                ValidationCacheMode::SceneShell(shell) => {
                    let shell_sync = observe_world_stage(&mut profiler, "projection", || {
                        self.sync_scene_shell_dirty(
                            shell,
                            last_closed_tick,
                            last_step_seq,
                            last_mutation_seq,
                            this_run,
                        )
                    });
                    match shell_sync {
                        Err(err) => {
                            cache.invalidate();
                            return Err(err);
                        }
                        Ok(false) => CacheHitOutcome::FallbackFromProjection,
                        Ok(true) => {
                            let model_res = observe_world_stage(&mut profiler, "model", || {
                                #[cfg(all(test, not(target_arch = "wasm32")))]
                                let _staging_phase = entity_lifecycle::staging_bench::enter(
                                    entity_lifecycle::staging_bench::Phase::ModelValidation,
                                );
                                let mut live = engine_model::RuntimeValidationValues::with_capacity(
                                    shell.total_live_slots,
                                );
                                for (id, meta) in &self.entities {
                                    let entity = self.ecs.entity(meta.entity);
                                    let (ls, le, _, _) = shell.arch_ranges
                                        [entity.archetype().id().index()]
                                    .expect("cached shell covers live entity archetype");
                                    for &idx in &shell.arch_live_codecs[ls..le] {
                                        let codec = &shell.codecs[idx];
                                        let value = (codec.read_ref)(entity)
                                            .expect("cached shell codec present on live entity");
                                        live.insert_sync(id, &codec.name, value);
                                    }
                                }
                                let errors = if live.is_empty() {
                                    shell.scene.validate_with_registry(&self.registry.model)
                                } else {
                                    shell
                                        .scene
                                        .validate_runtime_projection(&self.registry.model, &live)
                                };
                                if errors.is_empty() {
                                    Ok(())
                                } else {
                                    Err(serde_json::to_string(&errors).unwrap())
                                }
                            });
                            if let Err(err) = model_res {
                                cache.invalidate();
                                return Err(err);
                            }
                            CacheHitOutcome::Done
                        }
                    }
                }
                ValidationCacheMode::None => CacheHitOutcome::FallbackFromProjection,
            };

            match outcome {
                CacheHitOutcome::Done => {
                    let res_result = observe_world_stage(&mut profiler, "resources", || {
                        for (slot, ((name, binding), resource)) in self
                            .registry
                            .resources
                            .iter()
                            .zip(&self.resources)
                            .enumerate()
                        {
                            let version = self.tick_dirty.resource_version(slot);
                            if cache.resource_versions[slot] != version {
                                (binding.validate)(resource.as_ref())
                                    .map_err(|e| format!("Resource {name}: {e}"))?;
                                cache.resource_versions[slot] = version;
                            }
                        }
                        Ok(())
                    });
                    if let Err(err) = res_result {
                        cache.invalidate();
                        return Err(err);
                    }
                    cache.last_closed_tick = closed_tick;
                    cache.last_step_seq = self.tick_dirty.hash_step_seq();
                    cache.last_mutation_seq = self.tick_dirty.mutation_seq();
                    return Ok(None);
                }
                CacheHitOutcome::FallbackFromModel => {
                    // Fallback model validation already ran inside the `"model"` stage above
                    // and succeeded; invalidate the cache and validate all resources.
                    cache.invalidate();
                    drop(cache);
                    observe_world_stage(&mut profiler, "resources", || {
                        for ((name, binding), resource) in
                            self.registry.resources.iter().zip(&self.resources)
                        {
                            (binding.validate)(resource.as_ref())
                                .map_err(|e| format!("Resource {name}: {e}"))?;
                        }
                        Ok(())
                    })?;
                    return Ok(None);
                }
                CacheHitOutcome::FallbackFromProjection => {
                    // Dirty value became ineligible for the cached shell: invalidate and run
                    // full projection + model + resources (invariants already ran above).
                    cache.invalidate();
                    drop(cache);
                    let (_present_codecs, present) = self.present_codecs_and_names();
                    let live_names = self.registry.model.runtime_validation_components(&present);
                    let live_components = (!live_names.is_empty()).then_some(&live_names);
                    let (scene, live) = self.scene_projection::<true>(live_components)?;
                    let scene = scene.expect("Materialized validation projection");
                    observe_world_stage(&mut profiler, "model", || {
                        #[cfg(all(test, not(target_arch = "wasm32")))]
                        let _staging_phase = entity_lifecycle::staging_bench::enter(
                            entity_lifecycle::staging_bench::Phase::ModelValidation,
                        );
                        let errors = if live.is_empty() {
                            scene.validate_with_registry(&self.registry.model)
                        } else {
                            scene.validate_runtime_projection(&self.registry.model, &live)
                        };
                        if errors.is_empty() {
                            Ok(())
                        } else {
                            Err(serde_json::to_string(&errors).unwrap())
                        }
                    })?;
                    observe_world_stage(&mut profiler, "resources", || {
                        for ((name, binding), resource) in
                            self.registry.resources.iter().zip(&self.resources)
                        {
                            (binding.validate)(resource.as_ref())
                                .map_err(|e| format!("Resource {name}: {e}"))?;
                        }
                        Ok(())
                    })?;
                    return Ok(None);
                }
            }
        }

        // Full O(N) validation path (first tick, structural change, world swap, restore,
        // `fast_restore`, `validate_full`, or `ValidationOutput::{Complete, Restore}`).
        observe_world_stage(&mut profiler, "invariants", || {
            self.validate_world_invariants()
        })?;
        let (present_codecs, present) = self.present_codecs_and_names();
        let live_names = self.registry.model.runtime_validation_components(&present);
        let direct_codecs_opt = self.direct_live_codecs(&present_codecs, &present, &live_names);
        let live_components = (!live_names.is_empty()).then_some(&live_names);
        let projected = observe_world_stage(&mut profiler, "projection", || {
            if direct_codecs_opt.is_some() {
                Ok(None)
            } else {
                let (scene, live) = self.scene_projection::<true>(live_components)?;
                Ok(Some((
                    scene.expect("Materialized validation projection"),
                    live,
                )))
            }
        })?;
        let mut cache_shell_candidate: Option<(Scene, usize)> = None;
        let mut used_direct_live = false;
        let validated_scene = observe_world_stage(&mut profiler, "model", || {
            if let Some(direct_codecs) = direct_codecs_opt.as_deref()
                && self.validate_direct_live(direct_codecs)?.is_some()
            {
                used_direct_live = true;
                return Ok(None);
            }
            let (scene, live) = match projected {
                Some(pair) => pair,
                None => {
                    let (scene, live) = self.scene_projection::<true>(live_components)?;
                    (scene.expect("Materialized validation projection"), live)
                }
            };
            #[cfg(all(test, not(target_arch = "wasm32")))]
            let _staging_phase = entity_lifecycle::staging_bench::enter(
                entity_lifecycle::staging_bench::Phase::ModelValidation,
            );
            let errors = if live.is_empty() {
                scene.validate_with_registry(&self.registry.model)
            } else {
                scene.validate_runtime_projection(&self.registry.model, &live)
            };
            let had_live = !live.is_empty();
            if errors.is_empty() {
                if let ValidationOutput::Restore(slot) = output {
                    *slot = Some(entity_lifecycle::ProjectedScene::new(scene, &live));
                    return Ok(None);
                }
                if need_scene {
                    return Ok(Some((scene, had_live)));
                }
                if discard_output
                    && !present_codecs.is_empty()
                    && live_names.len() >= present_codecs.len()
                {
                    let live_slot_count = live.slots().count();
                    cache_shell_candidate = Some((scene, live_slot_count));
                }
                Ok(None)
            } else {
                Err(serde_json::to_string(&errors).unwrap())
            }
        })?;
        observe_world_stage(&mut profiler, "resources", || {
            for ((name, binding), resource) in self.registry.resources.iter().zip(&self.resources) {
                (binding.validate)(resource.as_ref())
                    .map_err(|e| format!("Resource {name}: {e}"))?;
            }
            Ok(())
        })?;
        if discard_output && let Ok(mut cache) = self.validation_cache.try_lock() {
            if used_direct_live
                && let Some(direct_codecs) = direct_codecs_opt.as_deref()
                && let Some(mode) = self.build_direct_live_cache(direct_codecs)
            {
                cache.record_world_metadata(self, this_run);
                cache.mode = mode;
            } else {
                let mut shell_box = cache_shell_candidate.and_then(|(scene, live_slot_count)| {
                    self.try_build_scene_shell_box(
                        &present_codecs,
                        &live_names,
                        scene,
                        live_slot_count,
                        closed_tick,
                    )
                });
                if let Some(mode) =
                    self.try_build_watched_direct_live(&present_codecs, &present, &mut shell_box)
                {
                    cache.record_world_metadata(self, this_run);
                    cache.mode = mode;
                } else if let Some(shell) = shell_box {
                    cache.record_world_metadata(self, this_run);
                    cache.mode = ValidationCacheMode::SceneShell(shell);
                } else {
                    cache.invalidate();
                }
            }
        }
        if !need_scene {
            return Ok(None);
        }
        match validated_scene {
            Some((mut scene, had_live)) => {
                if had_live {
                    let live_codecs: Vec<_> = present_codecs
                        .iter()
                        .copied()
                        .filter(|(_, name, _)| live_names.contains(*name))
                        .collect();
                    for (id, entity_def) in &mut scene.entities {
                        let entity = self.entities[id].entity;
                        for &(_, name, binding) in &live_codecs {
                            if let Some(slot) = entity_def.components.get_mut(name)
                                && slot.is_null()
                                && let Some(value) =
                                    (binding.encode_checked)(&self.ecs, entity, name)?
                            {
                                *slot = value;
                            }
                        }
                    }
                }
                Ok(Some(scene))
            }
            None => Ok(Some(self.scene()?)),
        }
    }
}

#[cfg(test)]
mod surface_live_validation_tests {
    use super::*;

    fn surface_scene(with_geometry: bool, program: &str, boost: Value) -> Scene {
        let mut components = BTreeMap::from([
            ("engine.transform3d@1".into(), json!(Transform::default())),
            (
                "engine.surface@1".into(),
                json!({
                    "program": program,
                    "parameters": { "boost": boost, "tint": [0.25, 0.5, 0.75] }
                }),
            ),
        ]);
        if with_geometry {
            components.insert(
                "engine.shape@1".into(),
                json!({"kind": "box", "color": [0.5, 0.5, 0.5]}),
            );
        }
        Scene {
            schema_version: 1,
            id: "92000000-0000-4000-8000-000000000000".into(),
            label: "Surface live validation test".into(),
            entities: BTreeMap::from([(
                "91000000-0000-4000-8000-000000000001".into(),
                EntityDef {
                    label: "Target".into(),
                    parent: None,
                    components,
                },
            )]),
        }
    }

    #[test]
    fn surface_with_geometry_uses_direct_live_and_matches_scene_hash() {
        let program = "a".repeat(64);
        let scene = surface_scene(true, &program, json!(2.0));
        let mut engine = EngineBuilder::new().build(scene.clone(), 1).unwrap();
        let (present_codecs, present) = engine.world.present_codecs_and_names();
        let live_names = engine
            .world
            .registry
            .model
            .runtime_validation_components(&present);
        assert!(
            engine
                .world
                .direct_live_codecs(&present_codecs, &present, &live_names)
                .is_some(),
            "Valid surface + shape world must use direct-live validation"
        );
        let checkpoint_before = engine.checkpoint().unwrap().checksum;
        engine.step(InputState::default()).unwrap();
        let checkpoint_after = engine.checkpoint().unwrap().checksum;
        assert_ne!(checkpoint_before, checkpoint_after);
        // Streaming state hash must match materialized snapshot state_hash identically.
        let state_hash = engine.state_hash().unwrap();
        let snapshot_hash = engine.snapshot().unwrap().state_hash;
        assert_eq!(state_hash, snapshot_hash);
    }

    #[test]
    fn surface_errors_and_spawn_without_geometry_fall_back_identically() {
        let program = "a".repeat(64);
        // 1. Building without geometry rejects with surface_geometry.
        let missing_geom = surface_scene(false, &program, json!(1.0));
        let err = EngineBuilder::new()
            .build(missing_geom, 1)
            .err()
            .expect("surface without geometry must fail");
        assert!(err.contains("surface_geometry"), "unexpected error: {err}");

        // 2. Spawning a surface entity without geometry into a valid surface world rejects.
        let valid = surface_scene(true, &program, json!(1.0));
        let mut engine = EngineBuilder::new().build(valid, 1).unwrap();
        let bad_spawn = EntityDef {
            label: "OrphanSurface".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    "engine.surface@1".into(),
                    json!({"program": program, "parameters": {}}),
                ),
            ]),
        };
        let err = engine
            .world
            .spawn("91000000-0000-4000-8000-000000000002", bad_spawn)
            .unwrap_err();
        assert!(err.contains("surface_geometry"), "unexpected error: {err}");

        // 3. Mutating surface program to an invalid ID fails validation with exact diagnostics.
        engine
            .world
            .get_mut::<Surface>("91000000-0000-4000-8000-000000000001")
            .unwrap()
            .0
            .program = "not-a-sha".into();
        let live_err = engine.world.validate().unwrap_err();
        let scene_err = serde_json::to_string(
            &engine
                .world
                .scene()
                .unwrap()
                .validate_with_registry(engine.model_registry()),
        )
        .unwrap();
        assert_eq!(live_err, scene_err);
    }
}

#[cfg(test)]
mod wave48_core_perf_tests {
    use super::*;
    use crate::system_access::ENTITIES;
    use std::collections::BTreeMap;

    #[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wave48Pulse {
        phase: f32,
    }

    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wave48Tint {
        boost: f32,
    }

    fn uuid(n: u32) -> String {
        format!("92000000-0000-4000-8000-{n:012}")
    }

    fn wave48_scene() -> Scene {
        let mut entities = BTreeMap::new();
        // 0: flat root, 1..4: 4-deep hierarchy, 5: disabled parent, 6: child of disabled parent,
        // 7..11: flat pulsing shapes.
        for i in 0..12u32 {
            let parent = match i {
                2 => Some(uuid(1)),
                3 => Some(uuid(2)),
                4 => Some(uuid(3)),
                6 => Some(uuid(5)),
                _ => None,
            };
            let mut components = BTreeMap::from([
                (
                    "engine.transform3d@1".to_owned(),
                    json!(Transform {
                        translation: [i as f32 * 0.5, 0.0, 0.0],
                        ..Default::default()
                    }),
                ),
                (
                    "engine.shape@1".to_owned(),
                    json!(Shape {
                        kind: "box".into(),
                        color: [0.25, 0.5, 0.75],
                    }),
                ),
            ]);
            if i == 5 {
                components.insert(
                    activation::ACTIVATION.to_owned(),
                    json!(activation::Activation { enabled: false }),
                );
            }
            if i.is_multiple_of(2) {
                components.insert(
                    "test.wave48_pulse@1".to_owned(),
                    json!(Wave48Pulse {
                        phase: i as f32 * 0.1
                    }),
                );
            }
            entities.insert(
                uuid(i),
                EntityDef {
                    label: format!("W48_{i}"),
                    parent,
                    components,
                },
            );
        }
        Scene {
            schema_version: 1,
            id: "92000000-0000-4000-8000-ffffffffffff".into(),
            label: "Wave48Perf".into(),
            entities,
        }
    }

    fn wave48_builder() -> EngineBuilder {
        let mut b = EngineBuilder::new();
        b.add_plugin(activation::ActivationPlugin).unwrap();
        b.register_component::<Wave48Pulse>(
            "test.wave48_pulse@1",
            json!({
                "type": "object",
                "required": ["phase"],
                "properties": { "phase": { "type": "number" } },
                "additionalProperties": false
            }),
            |_| Ok(()),
        )
        .unwrap();
        b.register_resource::<Wave48Tint>("test.wave48_tint@1", Wave48Tint::default(), |_| Ok(()))
            .unwrap();
        b.add_system(SystemDescriptor::new("w48_step"), |world, tick| {
            let mut ids = Vec::new();
            world.query_active_into::<Wave48Pulse>(&mut ids);
            for id in &ids {
                if let Some(t) = world.get_mut::<Transform>(id) {
                    t.translation[1] = (tick.tick as f32) * 0.0625;
                }
                if let Some(p) = world.get_mut::<Wave48Pulse>(id) {
                    p.phase += 0.125;
                }
            }
            if tick.tick.is_multiple_of(4)
                && let Some(tint) = world.resource_mut::<Wave48Tint>()
            {
                tint.boost = (tick.tick as f32) * 0.01;
            }
            Ok(())
        })
        .unwrap();
        b.add_scoped_presentation_modifier(
            "w48_rows_tint",
            PresentationModifierScope::Rows {
                reads: vec!["test.wave48_pulse@1".into(), "test.wave48_tint@1".into()],
            },
            |world, rows| {
                let boost = world
                    .resource::<Wave48Tint>()
                    .map(|r| r.boost)
                    .unwrap_or(0.0);
                for row in rows {
                    if let Some(pulse) = world.get::<Wave48Pulse>(&row.id) {
                        row.color[0] = (0.25 + boost + pulse.phase * 0.01).min(1.0);
                    }
                }
                Ok(())
            },
        )
        .unwrap();
        b
    }

    #[test]
    fn query_into_ids_into_and_query_active_into_parity_and_buffer_reuse() {
        let engine = wave48_builder().build(wave48_scene(), 48).unwrap();

        let expected_ids = engine.world.ids();
        let expected_shapes = engine.world.query::<Shape>();
        let expected_pulses = engine.world.query::<Wave48Pulse>();
        let expected_active_shapes = engine.world.query_active::<Shape>();
        let expected_active_pulses = engine.world.query_active::<Wave48Pulse>();

        // Disabled parent (5) and its child (6) must both be excluded from active queries.
        assert!(!expected_active_shapes.contains(&uuid(5)));
        assert!(!expected_active_shapes.contains(&uuid(6)));
        assert!(!expected_active_pulses.contains(&uuid(6)));
        assert_eq!(expected_ids.len(), 12);
        assert_eq!(expected_active_shapes.len(), 10);

        let mut buf = Vec::new();
        engine.world.ids_into(&mut buf);
        assert_eq!(buf, expected_ids);
        let ptr = buf.as_ptr();
        let cap = buf.capacity();
        let slot0_ptr = buf[0].as_ptr();
        let slot0_cap = buf[0].capacity();

        // Repeated calls across ids_into, query_into, and query_active_into reuse both
        // outer Vec storage and inner String capacities without reallocating.
        for _ in 0..8 {
            engine.world.query_into::<Shape>(&mut buf);
            assert_eq!(buf, expected_shapes);
            assert_eq!(buf.as_ptr(), ptr);
            assert_eq!(buf.capacity(), cap);
            assert_eq!(buf[0].as_ptr(), slot0_ptr);
            assert_eq!(buf[0].capacity(), slot0_cap);

            engine.world.query_active_into::<Shape>(&mut buf);
            assert_eq!(buf, expected_active_shapes);
            assert_eq!(buf.as_ptr(), ptr);
            assert_eq!(buf.capacity(), cap);

            engine.world.query_into::<Wave48Pulse>(&mut buf);
            assert_eq!(buf, expected_pulses);
            assert_eq!(buf.as_ptr(), ptr);
            assert_eq!(buf.capacity(), cap);

            engine.world.query_active_into::<Wave48Pulse>(&mut buf);
            assert_eq!(buf, expected_active_pulses);
            assert_eq!(buf.as_ptr(), ptr);
            assert_eq!(buf.capacity(), cap);

            engine.world.ids_into(&mut buf);
            assert_eq!(buf, expected_ids);
            assert_eq!(buf.as_ptr(), ptr);
            assert_eq!(buf.capacity(), cap);
        }

        // Verify ReadWorld and SystemWorld access-checked *_into helpers.
        let mut checked_builder = EngineBuilder::new();
        checked_builder
            .add_plugin(activation::ActivationPlugin)
            .unwrap();
        checked_builder
            .register_component::<Wave48Pulse>(
                "test.wave48_pulse@1",
                json!({
                    "type": "object",
                    "required": ["phase"],
                    "properties": { "phase": { "type": "number" } },
                    "additionalProperties": false
                }),
                |_| Ok(()),
            )
            .unwrap();
        checked_builder
            .add_checked_system(
                SystemDescriptor::new("checked_into")
                    .reads(ENTITIES)
                    .reads("test.wave48_pulse@1"),
                |world, _| {
                    let mut ids = Vec::new();
                    world.ids_into(&mut ids)?;
                    assert_eq!(ids, world.ids()?);
                    let mut pulses = Vec::new();
                    world.query_into::<Wave48Pulse>(&mut pulses)?;
                    assert_eq!(pulses, world.query::<Wave48Pulse>()?);
                    Ok(())
                },
            )
            .unwrap();
        checked_builder
            .add_parallel_system(
                SystemDescriptor::new("parallel_into")
                    .reads(ENTITIES)
                    .reads("engine.shape@1"),
                |world, _, _| {
                    let mut ids = Vec::new();
                    world.ids_into(&mut ids)?;
                    assert_eq!(ids, world.ids()?);
                    let mut shapes = Vec::new();
                    world.query_into::<Shape>(&mut shapes)?;
                    assert_eq!(shapes, world.query::<Shape>()?);
                    Ok(())
                },
            )
            .unwrap();
        let mut checked_engine = checked_builder.build(wave48_scene(), 48).unwrap();
        checked_engine.step(InputState::default()).unwrap();

        // Undeclared component/entity access must still fail cleanly on *_into.
        let mut denied_builder = EngineBuilder::new();
        denied_builder
            .add_plugin(activation::ActivationPlugin)
            .unwrap();
        denied_builder
            .register_component::<Wave48Pulse>(
                "test.wave48_pulse@1",
                json!({
                    "type": "object",
                    "required": ["phase"],
                    "properties": { "phase": { "type": "number" } },
                    "additionalProperties": false
                }),
                |_| Ok(()),
            )
            .unwrap();
        denied_builder
            .add_checked_system(SystemDescriptor::new("denied_into"), |world, _| {
                let mut ids = Vec::new();
                world.ids_into(&mut ids)
            })
            .unwrap();
        let mut denied = denied_builder.build(wave48_scene(), 48).unwrap();
        assert!(denied.step(InputState::default()).is_err());
    }

    #[test]
    fn wave48_validation_and_presentation_parity_and_bounded_scratch() {
        let mut dirty = wave48_builder().build(wave48_scene(), 48).unwrap();
        let mut per_tick = wave48_builder().build(wave48_scene(), 48).unwrap();
        let mut periodic = wave48_builder().build(wave48_scene(), 48).unwrap();

        dirty.set_presentation_mode(PresentationMode::DirtyRows);
        per_tick.set_presentation_mode(PresentationMode::PerTick);
        periodic.set_presentation_mode(PresentationMode::DirtyRows);
        periodic
            .set_validation_policy(ValidationPolicy::Periodic { every: 5 })
            .unwrap();

        let mut saved_checkpoint = None;
        let mut warmed_val_caps = None;
        let mut warmed_pres_metrics = None;

        for step in 1..=24 {
            dirty.step(InputState::default()).unwrap();
            per_tick.step(InputState::default()).unwrap();
            periodic.step(InputState::default()).unwrap();

            let h_dirty = dirty.state_hash().unwrap();
            let h_per_tick = per_tick.state_hash().unwrap();
            let h_periodic = periodic.state_hash().unwrap();
            assert_eq!(h_dirty, h_per_tick, "state_hash mismatch at step {step}");
            assert_eq!(
                h_dirty, h_periodic,
                "periodic state_hash mismatch at step {step}"
            );

            let p_dirty = dirty.presentation();
            let p_per_tick = per_tick.presentation();
            let p_periodic = periodic.presentation();
            assert_eq!(
                serde_json::to_vec(&p_dirty).unwrap(),
                serde_json::to_vec(&p_per_tick).unwrap(),
                "presentation mismatch at step {step}"
            );
            assert_eq!(
                serde_json::to_vec(&p_dirty).unwrap(),
                serde_json::to_vec(&p_periodic).unwrap(),
                "periodic presentation mismatch at step {step}"
            );

            // After warmup (tick 2), thread-local validation scratch and presentation scratch
            // must remain strictly stable with zero capacity growth across steady-state ticks.
            if step == 2 {
                warmed_val_caps = Some(world_validation_scratch_caps());
                warmed_pres_metrics = Some(dirty.presentation.scratch_metrics());
            } else if step > 2 {
                assert_eq!(
                    Some(world_validation_scratch_caps()),
                    warmed_val_caps,
                    "validation scratch grew at step {step}"
                );
                assert_eq!(
                    Some(dirty.presentation.scratch_metrics()),
                    warmed_pres_metrics,
                    "presentation scratch reallocated at step {step}"
                );
            }

            if step == 12 {
                saved_checkpoint = Some(dirty.checkpoint().unwrap());
            }
        }

        // Checkpoint/restore parity from tick 12 to tick 24.
        let mut restored = wave48_builder().build(wave48_scene(), 48).unwrap();
        restored.restore(saved_checkpoint.unwrap()).unwrap();
        for _ in 13..=24 {
            restored.step(InputState::default()).unwrap();
        }
        assert_eq!(
            restored.state_hash().unwrap(),
            dirty.state_hash().unwrap(),
            "restored state_hash parity"
        );
        assert_eq!(
            serde_json::to_vec(&restored.presentation()).unwrap(),
            serde_json::to_vec(&dirty.presentation()).unwrap(),
            "restored presentation parity"
        );

        // Verify WorldValidationScratch::reset_and_cap shrinks oversized spikes cleanly.
        let mut scratch = WorldValidationScratch {
            arch_ranges: Vec::with_capacity(MAX_VAL_ARCH_CAP + 512),
            arch_codecs: Vec::with_capacity(MAX_VAL_ARCH_CODECS_CAP + 512),
            missing_req_indices: Vec::with_capacity(MAX_VAL_MISSING_REQS_CAP + 512),
            codec_req_ranges: Vec::with_capacity(MAX_VAL_CODEC_REQ_RANGES_CAP + 128),
            codec_req_ids: Vec::with_capacity(MAX_VAL_CODEC_REQ_IDS_CAP + 128),
            hierarchy_finished: FastSet::with_capacity_and_hasher(
                MAX_VAL_HIERARCHY_CAP + 512,
                FastStrBuildHasher,
            ),
            hierarchy_chain_vec: Vec::with_capacity(MAX_VAL_HIERARCHY_CAP + 512),
            hierarchy_chain_set: FastSet::with_capacity_and_hasher(
                MAX_VAL_HIERARCHY_CAP + 512,
                FastStrBuildHasher,
            ),
        };
        scratch.reset_and_cap();
        assert!(scratch.arch_ranges.capacity() <= MAX_VAL_ARCH_CAP);
        assert!(scratch.arch_codecs.capacity() <= MAX_VAL_ARCH_CODECS_CAP);
        assert!(scratch.missing_req_indices.capacity() <= MAX_VAL_MISSING_REQS_CAP);
        assert!(scratch.codec_req_ranges.capacity() <= MAX_VAL_CODEC_REQ_RANGES_CAP);
        assert!(scratch.codec_req_ids.capacity() <= MAX_VAL_CODEC_REQ_IDS_CAP);
        assert!(scratch.hierarchy_finished.capacity() <= MAX_VAL_HIERARCHY_CAP);
        assert!(scratch.hierarchy_chain_vec.capacity() <= MAX_VAL_HIERARCHY_CAP);
        assert!(scratch.hierarchy_chain_set.capacity() <= MAX_VAL_HIERARCHY_CAP);
    }

    #[test]
    fn wave48_direct_live_validation_scratch_warms_and_stays_stable() {
        // Pure built-in components + hierarchy so direct-live validation and hierarchy cycle
        // checks run on every step and warm WorldValidationScratch.
        let mut entities = BTreeMap::new();
        for i in 0..10u32 {
            let parent = if i > 0 && i < 6 {
                Some(uuid(i - 1))
            } else {
                None
            };
            entities.insert(
                uuid(i),
                EntityDef {
                    label: format!("Live_{i}"),
                    parent,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".to_owned(),
                            json!(Transform {
                                translation: [i as f32, 0.0, 0.0],
                                ..Default::default()
                            }),
                        ),
                        (
                            "engine.shape@1".to_owned(),
                            json!(Shape {
                                kind: "box".into(),
                                color: [0.5, 0.5, 0.5],
                            }),
                        ),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "92000000-0000-4000-8000-eeeeeeeeeeee".into(),
            label: "Wave48DirectLive".into(),
            entities,
        };
        let mut builder = EngineBuilder::new();
        builder
            .add_system(SystemDescriptor::new("move_root"), |world, tick| {
                if let Some(t) = world.get_mut::<Transform>(&uuid(0)) {
                    t.translation[1] = (tick.tick as f32) * 0.125;
                }
                Ok(())
            })
            .unwrap();
        let mut engine = builder.build(scene, 7).unwrap();
        engine.step(InputState::default()).unwrap();
        engine.step(InputState::default()).unwrap();
        let warmed = world_validation_scratch_caps();
        assert!(warmed.arch_ranges_cap > 0);
        assert!(warmed.arch_codecs_cap > 0);
        assert!(warmed.hierarchy_finished_cap > 0);
        assert!(warmed.hierarchy_chain_vec_cap > 0);
        for step in 3..=20 {
            engine.step(InputState::default()).unwrap();
            assert_eq!(
                world_validation_scratch_caps(),
                warmed,
                "direct-live validation scratch grew at step {step}"
            );
        }
    }
}

#[cfg(test)]
mod wave49_o1_lookup_and_inplace_presentation_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn uuid(n: u32) -> String {
        format!("93000000-0000-4000-8000-{n:012}")
    }

    fn box_entity(x: f32, parent: Option<String>) -> EntityDef {
        EntityDef {
            label: format!("W49_{x:.1}"),
            parent,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".to_owned(),
                    json!(Transform {
                        translation: [x, 0.0, 0.0],
                        ..Default::default()
                    }),
                ),
                (
                    "engine.shape@1".to_owned(),
                    json!(Shape {
                        kind: "box".into(),
                        color: [0.3, 0.6, 0.9],
                    }),
                ),
            ]),
        }
    }

    #[test]
    fn wave49_entity_index_stays_in_sync_across_spawn_despawn_respawn_batch_and_restore() {
        let mut entities = BTreeMap::new();
        entities.insert(uuid(0), box_entity(0.0, None));
        entities.insert(uuid(1), box_entity(1.0, Some(uuid(0))));
        entities.insert(uuid(2), box_entity(2.0, Some(uuid(1))));
        entities.insert(uuid(3), box_entity(3.0, None));
        let scene = Scene {
            schema_version: 1,
            id: "93000000-0000-4000-8000-ffffffffffff".into(),
            label: "Wave49IndexSync".into(),
            entities,
        };
        let mut engine = EngineBuilder::new().build(scene.clone(), 49).unwrap();
        engine.world.assert_entity_index_in_sync();

        // Spawn single + verify O(1) lookup and sync.
        engine.world.spawn(&uuid(4), box_entity(4.0, None)).unwrap();
        engine.world.assert_entity_index_in_sync();
        assert!(engine.world.contains(&uuid(4)));
        assert_eq!(
            engine.world.get::<Transform>(&uuid(4)).unwrap().translation[0],
            4.0
        );

        // Failed duplicate spawn must leave entity_index intact.
        assert!(engine.world.spawn(&uuid(4), box_entity(9.0, None)).is_err());
        engine.world.assert_entity_index_in_sync();

        // Despawn leaf entity, then re-spawn the exact same ID with new transform.
        let removed_leaf = engine.world.despawn(&uuid(4)).unwrap();
        assert_eq!(removed_leaf, vec![uuid(4)]);
        engine.world.assert_entity_index_in_sync();
        assert!(!engine.world.contains(&uuid(4)));
        assert!(engine.world.get::<Transform>(&uuid(4)).is_none());

        engine
            .world
            .spawn(&uuid(4), box_entity(14.0, Some(uuid(3))))
            .unwrap();
        engine.world.assert_entity_index_in_sync();
        assert_eq!(
            engine.world.get::<Transform>(&uuid(4)).unwrap().translation[0],
            14.0
        );
        assert_eq!(engine.world.world_matrix(&uuid(4)).unwrap().w_axis.x, 17.0);

        // Despawn multi-entity subtree (0 -> 1 -> 2).
        let removed_tree = engine.world.despawn(&uuid(0)).unwrap();
        assert_eq!(removed_tree, vec![uuid(0), uuid(1), uuid(2)]);
        engine.world.assert_entity_index_in_sync();
        assert!(!engine.world.contains(&uuid(0)));
        assert!(!engine.world.contains(&uuid(1)));
        assert!(!engine.world.contains(&uuid(2)));

        // Atomic EntityBatch: simultaneous spawn + replace + despawn.
        engine
            .world
            .apply_entity_batch(EntityBatch {
                spawn: BTreeMap::from([(uuid(10), box_entity(10.0, None))]),
                replace: BTreeMap::from([(uuid(3), box_entity(30.0, None))]),
                despawn: BTreeSet::from([uuid(4)]),
            })
            .unwrap();
        engine.world.assert_entity_index_in_sync();
        assert!(!engine.world.contains(&uuid(4)));
        assert_eq!(
            engine.world.get::<Transform>(&uuid(3)).unwrap().translation[0],
            30.0
        );
        assert_eq!(
            engine
                .world
                .get::<Transform>(&uuid(10))
                .unwrap()
                .translation[0],
            10.0
        );

        // Step, checkpoint, restore into a fresh engine, and assert exact sync + hash parity.
        engine.step(InputState::default()).unwrap();
        engine.world.assert_entity_index_in_sync();
        let cp = engine.checkpoint().unwrap();
        let expected_hash = engine.state_hash().unwrap();
        let expected_pres = serde_json::to_vec(&engine.presentation()).unwrap();

        let mut restored = EngineBuilder::new().build(scene, 49).unwrap();
        restored.restore(cp).unwrap();
        restored.world.assert_entity_index_in_sync();
        assert_eq!(restored.state_hash().unwrap(), expected_hash);
        assert_eq!(
            serde_json::to_vec(&restored.presentation()).unwrap(),
            expected_pres
        );
    }

    #[test]
    fn wave49_base_mirrors_published_and_inplace_dirty_row_reuse_parity() {
        // 600 entities (> PARALLEL_PRESENTATION_THRESHOLD = 512 and
        // PARALLEL_COMPONENT_VALIDATION_THRESHOLD = 512) mixing sprites and shapes.
        let count = 600u32;
        let tex = "b".repeat(64);
        let mut entities = BTreeMap::new();
        for i in 0..count {
            let mut components = BTreeMap::from([(
                "engine.transform3d@1".to_owned(),
                json!(Transform {
                    translation: [i as f32 * 0.25, 0.0, 0.0],
                    ..Default::default()
                }),
            )]);
            if i.is_multiple_of(2) {
                components.insert(
                    "engine.sprite@1".to_owned(),
                    json!(Sprite {
                        texture: tex.clone(),
                        size: [1.0, 1.0],
                        ..Sprite::default()
                    }),
                );
            } else {
                components.insert(
                    "engine.shape@1".to_owned(),
                    json!(Shape {
                        kind: "box".into(),
                        color: [0.2, 0.4, 0.6],
                    }),
                );
            }
            entities.insert(
                uuid(i),
                EntityDef {
                    label: format!("Horde_{i}"),
                    parent: None,
                    components,
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "93000000-0000-4000-8000-eeeeeeeeeeee".into(),
            label: "Wave49HordeParity".into(),
            entities,
        };

        let make_builder = || {
            let mut b = EngineBuilder::new();
            b.add_system(SystemDescriptor::new("horde_tick"), |world, tick| {
                // Move every entity every tick via O(1) get_mut.
                for i in 0..600u32 {
                    let id = uuid(i);
                    if let Some(t) = world.get_mut::<Transform>(&id) {
                        t.translation[1] = (tick.tick as f32) * 0.0625 + (i as f32) * 0.001;
                    }
                }
                // On ticks 4, 8, 12 dirty a non-transform component (`Shape.color`) on 5 rows
                // to exercise `full_patches` + `reuse_pool` + `update_presentation_row_in_place`.
                if tick.tick.is_multiple_of(4) {
                    for i in [1u32, 3, 5, 7, 9] {
                        let id = uuid(i);
                        if let Some(s) = world.get_mut::<Shape>(&id) {
                            s.color[0] = ((tick.tick as f32) * 0.05).min(1.0);
                        }
                    }
                }
                Ok(())
            })
            .unwrap();
            b
        };

        let mut dirty_full = make_builder().build(scene.clone(), 49).unwrap();
        let mut dirty_periodic = make_builder().build(scene.clone(), 49).unwrap();
        let mut per_tick = make_builder().build(scene.clone(), 49).unwrap();
        dirty_full.set_presentation_mode(PresentationMode::DirtyRows);
        dirty_periodic.set_presentation_mode(PresentationMode::DirtyRows);
        dirty_periodic
            .set_validation_policy(ValidationPolicy::Periodic { every: 5 })
            .unwrap();
        per_tick.set_presentation_mode(PresentationMode::PerTick);

        assert!(dirty_full.presentation.base_mirrors_published());
        assert!(dirty_periodic.presentation.base_mirrors_published());

        let mut warmed_metrics = None;
        for step in 1u32..=12 {
            dirty_full.step(InputState::default()).unwrap();
            dirty_periodic.step(InputState::default()).unwrap();
            per_tick.step(InputState::default()).unwrap();

            assert!(dirty_full.presentation.base_mirrors_published());
            assert!(dirty_periodic.presentation.base_mirrors_published());

            let h_full = dirty_full.state_hash().unwrap();
            assert_eq!(h_full, dirty_periodic.state_hash().unwrap(), "step {step}");
            assert_eq!(h_full, per_tick.state_hash().unwrap(), "step {step}");

            let p_full = serde_json::to_vec(&dirty_full.presentation()).unwrap();
            assert_eq!(
                p_full,
                serde_json::to_vec(&dirty_periodic.presentation()).unwrap(),
                "periodic presentation mismatch at step {step}"
            );
            assert_eq!(
                p_full,
                serde_json::to_vec(&per_tick.presentation()).unwrap(),
                "per_tick presentation mismatch at step {step}"
            );

            if step == 2 {
                warmed_metrics = Some(dirty_full.presentation.scratch_metrics());
            } else if step > 2 && !step.is_multiple_of(4) {
                assert_eq!(
                    Some(dirty_full.presentation.scratch_metrics()),
                    warmed_metrics,
                    "presentation scratch reallocated at step {step}"
                );
            }
        }
        // Full-row rebuilds recycled slots into `reuse_pool` and stayed strictly bounded.
        assert!(dirty_full.presentation.reuse_pool_len() > 0);
        assert!(dirty_full.presentation.reuse_pool_len() <= 600);

        // Checkpoint parity across DirtyRows/Full, DirtyRows/Periodic, and PerTick.
        assert_eq!(
            dirty_full.checkpoint().unwrap().checksum,
            dirty_periodic.checkpoint().unwrap().checksum
        );
        assert_eq!(
            dirty_full.checkpoint().unwrap().checksum,
            per_tick.checkpoint().unwrap().checksum
        );

        // Verify lazy materialization of `rows.base` when a gated modifier later activates.
        let mut gated_builder = make_builder();
        gated_builder
            .add_scoped_presentation_modifier_when_present(
                "w49_gated_tint",
                PresentationModifierScope::RowLocal,
                "engine.presentation@1",
                |world, rows| {
                    for row in rows {
                        if world.get::<Presentation>(&row.id).is_some() {
                            row.color[2] = 0.95;
                        }
                    }
                    Ok(())
                },
            )
            .unwrap();
        let mut gated_dirty = gated_builder.clone().build(scene.clone(), 49).unwrap();
        let mut gated_ref = gated_builder.build(scene, 49).unwrap();
        gated_dirty.set_presentation_mode(PresentationMode::DirtyRows);
        gated_ref.set_presentation_mode(PresentationMode::PerTick);

        // Initially no entity has `engine.presentation@1` -> base mirrors published.
        assert!(gated_dirty.presentation.base_mirrors_published());
        gated_dirty.step(InputState::default()).unwrap();
        gated_ref.step(InputState::default()).unwrap();
        assert!(gated_dirty.presentation.base_mirrors_published());
        assert_eq!(
            serde_json::to_vec(&gated_dirty.presentation()).unwrap(),
            serde_json::to_vec(&gated_ref.presentation()).unwrap()
        );

        // Insert `Presentation` on entity 1: gate activates, lazily materializing `rows.base`.
        let pres = Presentation {
            active: true,
            role: "hero".into(),
        };
        gated_dirty.world.insert(&uuid(1), pres.clone()).unwrap();
        gated_ref.world.insert(&uuid(1), pres).unwrap();
        gated_dirty.step(InputState::default()).unwrap();
        gated_ref.step(InputState::default()).unwrap();
        assert!(!gated_dirty.presentation.base_mirrors_published());
        assert_eq!(
            serde_json::to_vec(&gated_dirty.presentation()).unwrap(),
            serde_json::to_vec(&gated_ref.presentation()).unwrap()
        );
    }
}

#[cfg(test)]
mod pr60_dirty_validation_and_material_tests {
    use super::*;
    use crate::typed_queries::{TypedQuery, Write};

    fn uuid(n: u32) -> String {
        format!("a6000000-0000-4000-8000-{n:012}")
    }

    fn legacy_validate(world: &EngineWorld) -> Result<(), String> {
        let errors = world.scene()?.validate_with_registry(&world.registry.model);
        if errors.is_empty() {
            Ok(())
        } else {
            Err(serde_json::to_string(&errors).unwrap())
        }
    }

    #[test]
    fn material_and_mesh_use_direct_live_validation_and_match_legacy_and_hash_exactly() {
        let mesh_id = "a".repeat(64);
        let tex_id = "b".repeat(64);
        let scene = Scene {
            schema_version: 1,
            id: "a6000000-0000-4000-8000-000000000000".into(),
            label: "Material Mesh Live".into(),
            entities: BTreeMap::from([(
                uuid(1),
                EntityDef {
                    label: "MeshMat".into(),
                    parent: None,
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(Transform::default())),
                        ("engine.mesh@1".into(), json!({"asset": mesh_id})),
                        (
                            "engine.material@1".into(),
                            json!({
                                "color": [0.25, 0.5, 0.75],
                                "roughness": 0.4,
                                "metallic": 0.2,
                                "emissive": [0.1, 0.2, 0.3],
                                "color_texture": tex_id,
                                "clearcoat": 0.5,
                                "sheen": 0.25,
                                "rim": 1.5,
                                "uv_scroll": [0.5, -0.25]
                            }),
                        ),
                    ]),
                },
            )]),
        };
        let mut engine = EngineBuilder::new().build(scene, 60).unwrap();
        let (present_codecs, present) = engine.world.present_codecs_and_names();
        let live_names = engine
            .world
            .registry
            .model
            .runtime_validation_components(&present);
        assert!(
            engine
                .world
                .direct_live_codecs(&present_codecs, &present, &live_names)
                .is_some(),
            "Transform + Mesh + Material must use zero-Scene direct-live validation"
        );
        assert_eq!(
            engine.state_hash().unwrap(),
            engine.snapshot().unwrap().state_hash
        );

        // Verify direct material streaming writer parity across toon, outline, and texture_transforms.
        {
            let m = engine.world.get_mut::<Material>(&uuid(1)).unwrap();
            m.shading = engine_model::MaterialShading::Toon;
            m.toon = Some(engine_model::ToonShading {
                thresholds: vec![0.0, 0.5],
                bands: Some(vec![[0.2, 0.2, 0.2], [0.8, 0.8, 0.8]]),
                palette: None,
                row: 0,
                row_offset: 0,
                light_scale: 1.0,
                ambient_scale: 1.0,
                texture_mode: engine_model::ToonTextureMode::None,
                parts: BTreeMap::new(),
                glint: None,
                dither: 0.0,
            });
            m.outline = Some(engine_model::MaterialOutline {
                color: [0.1, 0.2, 0.3],
                width: 2,
                strength: Some(0.5),
                crease: 0.25,
            });
            m.texture_transforms.color.offset = [0.25, -0.5];
        }
        engine.world.validate().unwrap();
        assert_eq!(
            engine.state_hash().unwrap(),
            engine.snapshot().unwrap().state_hash
        );

        // Verify exact diagnostic parity for invalid Material variants.
        let baseline = engine.world.get::<Material>(&uuid(1)).unwrap().clone();
        let invalid_cases: &[fn(&mut Material)] = &[
            |m| m.color = [-0.1, 0.5, 1.5],
            |m| m.emissive = [0.0, 101.0, 0.0],
            |m| m.roughness = 1.5,
            |m| m.metallic = -0.1,
            |m| m.opacity = 1.2,
            |m| m.alpha_cutoff = -0.01,
            |m| m.normal_scale = 17.0,
            |m| m.occlusion_strength = 2.0,
            |m| m.clearcoat = 1.5,
            |m| m.clearcoat_roughness = -0.5,
            |m| m.sheen = 1.1,
            |m| m.sheen_roughness = -0.1,
            |m| m.rim = 5.0,
            |m| m.uv_scroll = [101.0, 0.0],
            |m| m.color_texture = Some("not-a-sha".into()),
            |m| m.normal_texture = Some("BAD".into()),
            |m| {
                m.shading = engine_model::MaterialShading::Toon;
                m.toon = None;
            },
            |m| {
                m.toon = Some(engine_model::ToonShading {
                    thresholds: vec![0.1, 0.5],
                    bands: Some(vec![[0.2, 0.2, 0.2], [0.8, 0.8, 0.8]]),
                    palette: None,
                    row: 0,
                    row_offset: 0,
                    light_scale: 1.0,
                    ambient_scale: 1.0,
                    texture_mode: engine_model::ToonTextureMode::None,
                    parts: BTreeMap::new(),
                    glint: None,
                    dither: 0.0,
                });
            },
            |m| {
                m.outline = Some(engine_model::MaterialOutline {
                    color: [0.0; 3],
                    width: 0,
                    strength: None,
                    crease: 0.0,
                });
            },
            |m| {
                m.texture_transforms.color.offset = [20_000.0, 0.0];
            },
            |m| m.color[0] = f32::NAN,
            |m| m.roughness = f32::INFINITY,
            |m| m.emissive[0] = f32::MAX,
        ];
        for (idx, mutate) in invalid_cases.iter().enumerate() {
            *engine.world.get_mut::<Material>(&uuid(1)).unwrap() = baseline.clone();
            mutate(engine.world.get_mut::<Material>(&uuid(1)).unwrap());
            let live_res = engine.world.validate();
            let legacy_res = legacy_validate(&engine.world);
            assert!(live_res.is_err(), "case {idx} must fail validation");
            assert_eq!(live_res, legacy_res, "case {idx} diagnostic mismatch");
        }
        *engine.world.get_mut::<Material>(&uuid(1)).unwrap() = baseline;
        engine.world.validate().unwrap();

        // Verify exact diagnostic parity for invalid Mesh variants.
        engine.world.get_mut::<Mesh>(&uuid(1)).unwrap().asset = "bad-mesh".into();
        assert_eq!(engine.world.validate(), legacy_validate(&engine.world));
        engine.world.get_mut::<Mesh>(&uuid(1)).unwrap().asset = mesh_id;
        engine.world.get_mut::<Mesh>(&uuid(1)).unwrap().node_index = Some(2048);
        assert_eq!(engine.world.validate(), legacy_validate(&engine.world));
    }

    #[test]
    fn dirty_validation_catches_invalid_mutations_immediately_under_full_policy() {
        let mesh_id = "c".repeat(64);
        let mut entities = BTreeMap::new();
        for i in 0..32u32 {
            entities.insert(
                uuid(i),
                EntityDef {
                    label: format!("E_{i}"),
                    parent: None,
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(Transform::default())),
                        ("engine.mesh@1".into(), json!({"asset": mesh_id})),
                        (
                            "engine.material@1".into(),
                            json!({
                                "color": [0.5, 0.5, 0.5],
                                "roughness": 0.5,
                                "metallic": 0.0
                            }),
                        ),
                    ]),
                },
            );
        }
        let scene = Scene {
            schema_version: 1,
            id: "a6000000-0000-4000-8000-ffffffffffff".into(),
            label: "DirtyValidationImmediate".into(),
            entities,
        };

        // 1. Invalid Material mutated on tick 5 is caught immediately on tick 5.
        let mut b = EngineBuilder::new();
        b.add_system(SystemDescriptor::new("bad_mat_t5"), |world, ctx| {
            if let Some(t) = world.get_mut::<Transform>(&uuid(0)) {
                t.translation[0] = ctx.tick as f32 * 0.25;
            }
            if ctx.tick == 5 {
                world.get_mut::<Material>(&uuid(17)).unwrap().roughness = 2.5;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene.clone(), 1).unwrap();
        for _ in 0..5 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // 2. NaN Transform written via TypedQuery<Write<Transform>> on tick 4 is caught immediately.
        let mut b = EngineBuilder::new();
        b.add_system(SystemDescriptor::new("bad_tf_query_t4"), |world, ctx| {
            if ctx.tick == 4 {
                let mut q = TypedQuery::<Write<Transform>>::new();
                q.for_each(world, |id, t| {
                    if id == uuid(23) {
                        t.translation[2] = f32::NAN;
                    }
                    Ok(())
                })?;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene.clone(), 2).unwrap();
        for _ in 0..4 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // 3. Removing required Transform component is caught immediately on tick 3.
        let mut b = EngineBuilder::new();
        b.add_system(SystemDescriptor::new("remove_req_t3"), |world, ctx| {
            if ctx.tick == 3 {
                world.remove_component::<Transform>(&uuid(10))?;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene.clone(), 3).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // 4. Parent cycle is rejected immediately and leaves world valid.
        let mut engine = EngineBuilder::new().build(scene.clone(), 4).unwrap();
        engine.step(InputState::default()).unwrap();
        engine.world.set_parent(&uuid(1), Some(&uuid(0))).unwrap();
        assert!(engine.world.set_parent(&uuid(0), Some(&uuid(1))).is_err());
        engine.step(InputState::default()).unwrap();

        // 5. Custom scene validator runs on every tick and catches violations immediately.
        let mut b = EngineBuilder::new();
        b.model_registry_mut()
            .register_scene_validator("test.max_x_pos@1", |s| {
                let mut diags = Vec::new();
                for (id, e) in &s.entities {
                    if let Some(x) = e.components["engine.transform3d@1"]["translation"][0].as_f64()
                        && x > 10.0
                    {
                        diags.push(engine_model::Diagnostic::new(
                            "custom_x_bound",
                            format!("/entities/{id}/components/engine.transform3d@1/translation"),
                            "X exceeds 10",
                        ));
                    }
                }
                diags
            })
            .unwrap();
        b.add_system(SystemDescriptor::new("cross_x_t3"), |world, ctx| {
            if ctx.tick == 3 {
                world.get_mut::<Transform>(&uuid(5)).unwrap().translation[0] = 15.0;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene.clone(), 5).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(err.contains("custom_x_bound"), "unexpected error: {err}");
        assert_eq!(Err(err), legacy_validate(&engine.world));
    }

    #[test]
    fn cached_scene_shell_catches_invalid_mixed_asset_material_and_sprite_immediately() {
        // World containing both Mesh+Material AND Sprite triggers `engine.presentation2d@1`,
        // exercising Mode 2 (`CachedSceneShell`) with mixed-asset entities.
        let mesh_id = "d".repeat(64);
        let tex_id = "e".repeat(64);
        let scene = Scene {
            schema_version: 1,
            id: "a6000000-0000-4000-8000-eeeeeeeeeeee".into(),
            label: "CachedSceneShellParity".into(),
            entities: BTreeMap::from([
                (
                    uuid(1),
                    EntityDef {
                        label: "MeshOwner".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            ("engine.mesh@1".into(), json!({"asset": mesh_id})),
                            (
                                "engine.material@1".into(),
                                json!({"color": [0.5, 0.5, 0.5], "roughness": 0.5, "metallic": 0.1}),
                            ),
                        ]),
                    },
                ),
                (
                    uuid(2),
                    EntityDef {
                        label: "SpriteOwner".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            (
                                "engine.sprite@1".into(),
                                json!({"texture": tex_id, "size": [1.0, 1.0]}),
                            ),
                        ]),
                    },
                ),
            ]),
        };

        // 1. Mutating Material on tick 3 (encoded mixed-asset slot in CachedSceneShell) faults immediately.
        let mut b = EngineBuilder::new();
        b.add_system(SystemDescriptor::new("bad_mat"), |world, ctx| {
            world.get_mut::<Transform>(&uuid(1)).unwrap().translation[0] = ctx.tick as f32 * 0.1;
            if ctx.tick == 3 {
                world.get_mut::<Material>(&uuid(1)).unwrap().metallic = 3.0;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene.clone(), 10).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // 2. Mutating Sprite to NaN on tick 3 (ineligible live slot in CachedSceneShell) faults identically.
        let mut b = EngineBuilder::new();
        b.add_system(SystemDescriptor::new("bad_sprite"), |world, ctx| {
            world.get_mut::<Transform>(&uuid(2)).unwrap().translation[1] = ctx.tick as f32 * 0.1;
            if ctx.tick == 3 {
                world.get_mut::<Sprite>(&uuid(2)).unwrap().size[0] = f32::NAN;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene.clone(), 11).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // 3. Spawning or inserting a conflicting Sprite + Mesh entity is rejected with `conflicting_presentation`.
        let mut engine = EngineBuilder::new().build(scene.clone(), 12).unwrap();
        let bad_spawn = EntityDef {
            label: "Conflict".into(),
            parent: None,
            components: BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                ("engine.mesh@1".into(), json!({"asset": mesh_id})),
                (
                    "engine.sprite@1".into(),
                    json!({"texture": tex_id, "size": [1.0, 1.0]}),
                ),
            ]),
        };
        let err = engine.world.spawn(&uuid(99), bad_spawn).unwrap_err();
        assert!(
            err.contains("conflicting_presentation"),
            "unexpected spawn conflict error: {err}"
        );
        engine
            .world
            .insert(
                &uuid(1),
                Sprite {
                    texture: tex_id,
                    size: [1.0, 1.0],
                    ..Sprite::default()
                },
            )
            .unwrap();
        let err = engine.world.validate().unwrap_err();
        assert!(
            err.contains("conflicting_presentation"),
            "unexpected validate conflict error: {err}"
        );
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // 4. Explicit Mode 2 (`CachedSceneShell`) coverage via a context scene validator
        //    with declared empty reads (mirrors physics scene validators): verify mixed-asset
        //    dirty Material mutation AND live Transform limit violation are caught identically.
        let shell_validator = |ctx: &engine_model::ValidationContext<'_>| {
            let mut diags = Vec::new();
            for id in ctx.scene().entities.keys() {
                let x = ctx
                    .runtime_component::<Transform>(id, "engine.transform3d@1")
                    .map(|t| t.translation[0])
                    .or_else(|| {
                        ctx.decode::<Transform>(id, "engine.transform3d@1")
                            .ok()
                            .flatten()
                            .map(|t| t.translation[0])
                    });
                if let Some(x) = x
                    && x > 50.0
                {
                    diags.push(engine_model::Diagnostic::new(
                        "shell_x_limit",
                        format!("/entities/{id}/components/engine.transform3d@1/translation"),
                        "X exceeds 50",
                    ));
                }
            }
            diags
        };
        let mut b = EngineBuilder::new();
        b.model_registry_mut()
            .register_context_scene_validator("test.live_shell_guard@1", shell_validator)
            .unwrap();
        b.model_registry_mut()
            .declare_builtin_scene_validator_reads("test.live_shell_guard@1", &[], &[], None)
            .unwrap();
        b.add_system(SystemDescriptor::new("shell_mat_fault"), |world, ctx| {
            world.get_mut::<Transform>(&uuid(1)).unwrap().translation[0] = ctx.tick as f32 * 0.1;
            if ctx.tick == 3 {
                world.get_mut::<Material>(&uuid(1)).unwrap().roughness = -1.0;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene.clone(), 13).unwrap();
        for _ in 0..3 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert_eq!(Err(err), legacy_validate(&engine.world));

        let mut b = EngineBuilder::new();
        b.model_registry_mut()
            .register_context_scene_validator("test.live_shell_guard@1", shell_validator)
            .unwrap();
        b.model_registry_mut()
            .declare_builtin_scene_validator_reads("test.live_shell_guard@1", &[], &[], None)
            .unwrap();
        b.add_system(SystemDescriptor::new("shell_x_fault"), |world, ctx| {
            if ctx.tick == 2 {
                world.get_mut::<Transform>(&uuid(1)).unwrap().translation[0] = 99.0;
            }
            Ok(())
        })
        .unwrap();
        let mut engine = b.build(scene, 14).unwrap();
        for _ in 0..2 {
            engine.step(InputState::default()).unwrap();
        }
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(err.contains("shell_x_limit"), "unexpected error: {err}");
        assert_eq!(Err(err), legacy_validate(&engine.world));
    }
}

#[cfg(test)]
mod watched_scene_validator_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct WatchTagA {
        limit: f32,
    }

    #[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct WatchTagB {
        code: u32,
    }

    fn uuid(n: u32) -> String {
        format!("c1000000-0000-4000-8000-{n:012}")
    }

    fn legacy_validate(world: &EngineWorld) -> Result<(), String> {
        let scene = world.scene()?;
        let diags = scene.validate_with_registry(&world.registry.model);
        if diags.is_empty() {
            Ok(())
        } else {
            Err(serde_json::to_string(&diags).unwrap())
        }
    }

    fn two_tag_scene(parented: bool) -> Scene {
        Scene {
            schema_version: 1,
            id: "c1000000-0000-4000-8000-ffffffffffff".into(),
            label: "WatchedValidatorsTest".into(),
            entities: BTreeMap::from([
                (
                    uuid(1),
                    EntityDef {
                        label: "RootAnchor".into(),
                        parent: None,
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            ("test.watch_a@1".into(), json!(WatchTagA { limit: 10.0 })),
                        ]),
                    },
                ),
                (
                    uuid(2),
                    EntityDef {
                        label: "LeafEntity".into(),
                        parent: parented.then(|| uuid(1)),
                        components: BTreeMap::from([
                            ("engine.transform3d@1".into(), json!(Transform::default())),
                            ("test.watch_b@1".into(), json!(WatchTagB { code: 1 })),
                        ]),
                    },
                ),
            ]),
        }
    }

    #[test]
    fn watched_scene_validators_skip_clean_ticks_run_dirty_subset_and_catch_errors_identically() {
        let calls_a = Arc::new(AtomicUsize::new(0));
        let calls_b = Arc::new(AtomicUsize::new(0));
        let ca = Arc::clone(&calls_a);
        let cb = Arc::clone(&calls_b);

        let mut b = EngineBuilder::new();
        b.register_component::<WatchTagA>(
            "test.watch_a@1",
            json!({"fields": {"limit": {"type": "number"}}}),
            |_| Ok(()),
        )
        .unwrap();
        b.enable_runtime_component_validation::<WatchTagA>("test.watch_a@1", |v| {
            v.limit.is_finite() && f64::from(v.limit).abs() <= 9_007_199_254_740_991.0
        })
        .unwrap();
        b.register_component::<WatchTagB>(
            "test.watch_b@1",
            json!({"fields": {"code": {"type": "integer"}}}),
            |_| Ok(()),
        )
        .unwrap();
        b.enable_runtime_component_validation::<WatchTagB>("test.watch_b@1", |_| true)
            .unwrap();
        b.model_registry_mut()
            .register_watched_context_scene_validator(
                "test.validator_a@1",
                engine_model::SceneValidatorWatch::new(&["test.watch_a@1"]),
                move |ctx| {
                    ca.fetch_add(1, Ordering::Relaxed);
                    let mut diags = Vec::new();
                    for (id, e) in &ctx.scene().entities {
                        if !e.components.contains_key("test.watch_a@1") {
                            continue;
                        }
                        let limit = ctx
                            .runtime_component::<WatchTagA>(id, "test.watch_a@1")
                            .map(|v| v.limit)
                            .or_else(|| {
                                ctx.decode::<WatchTagA>(id, "test.watch_a@1")
                                    .ok()
                                    .flatten()
                                    .map(|v| v.limit)
                            });
                        if let Some(limit) = limit
                            && limit > 50.0
                        {
                            diags.push(engine_model::Diagnostic::new(
                                "watch_a_limit",
                                format!("/entities/{id}/components/test.watch_a@1"),
                                "limit exceeds 50",
                            ));
                        }
                    }
                    diags
                },
            )
            .unwrap();
        b.model_registry_mut()
            .declare_builtin_scene_validator_reads(
                "test.validator_a@1",
                &[],
                &[],
                Some(&["test.watch_a@1"]),
            )
            .unwrap();
        b.model_registry_mut()
            .declare_builtin_scene_validator_borrow::<WatchTagA>(
                "test.validator_a@1",
                "test.watch_a@1",
            )
            .unwrap();
        b.model_registry_mut()
            .register_watched_context_scene_validator(
                "test.validator_b@1",
                engine_model::SceneValidatorWatch::new(&["test.watch_b@1"]),
                move |ctx| {
                    cb.fetch_add(1, Ordering::Relaxed);
                    let mut diags = Vec::new();
                    for (id, e) in &ctx.scene().entities {
                        if !e.components.contains_key("test.watch_b@1") {
                            continue;
                        }
                        let code = ctx
                            .runtime_component::<WatchTagB>(id, "test.watch_b@1")
                            .map(|v| v.code)
                            .or_else(|| {
                                ctx.decode::<WatchTagB>(id, "test.watch_b@1")
                                    .ok()
                                    .flatten()
                                    .map(|v| v.code)
                            });
                        if let Some(code) = code
                            && code == 999
                        {
                            diags.push(engine_model::Diagnostic::new(
                                "watch_b_forbidden",
                                format!("/entities/{id}/components/test.watch_b@1"),
                                "forbidden code 999",
                            ));
                        }
                    }
                    diags
                },
            )
            .unwrap();
        b.model_registry_mut()
            .declare_builtin_scene_validator_reads(
                "test.validator_b@1",
                &[],
                &[],
                Some(&["test.watch_b@1"]),
            )
            .unwrap();
        b.model_registry_mut()
            .declare_builtin_scene_validator_borrow::<WatchTagB>(
                "test.validator_b@1",
                "test.watch_b@1",
            )
            .unwrap();
        b.add_system(SystemDescriptor::new("watched_driver"), |world, ctx| {
            // Every tick moves Transform (unwatched by both validators).
            world.get_mut::<Transform>(&uuid(1)).unwrap().translation[0] = ctx.tick as f32 * 0.25;
            if ctx.tick == 3 {
                // Tick 3: mutate ONLY WatchTagA to a valid value -> only validator_a should run!
                world.get_mut::<WatchTagA>(&uuid(1)).unwrap().limit = 20.0;
            }
            if ctx.tick == 5 {
                // Tick 5: mutate WatchTagB to an invalid value -> caught immediately on tick 5!
                world.get_mut::<WatchTagB>(&uuid(2)).unwrap().code = 999;
            }
            Ok(())
        })
        .unwrap();

        let mut engine = b.build(two_tag_scene(false), 77).unwrap();
        // Step 1 (ctx.tick == 0): full pass warms cache (runs both A and B).
        engine.step(InputState::default()).unwrap();
        let a_after_t0 = calls_a.load(Ordering::Relaxed);
        let b_after_t0 = calls_b.load(Ordering::Relaxed);

        // Steps 2 & 3 (ctx.tick == 1, 2): only Transform mutates -> NEITHER validator runs!
        engine.step(InputState::default()).unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(calls_a.load(Ordering::Relaxed), a_after_t0);
        assert_eq!(calls_b.load(Ordering::Relaxed), b_after_t0);

        // Step 4 (ctx.tick == 3): WatchTagA mutates validly -> ONLY validator A runs!
        engine.step(InputState::default()).unwrap();
        assert_eq!(calls_a.load(Ordering::Relaxed), a_after_t0 + 1);
        assert_eq!(calls_b.load(Ordering::Relaxed), b_after_t0);

        // Step 5 (ctx.tick == 4): only Transform mutates -> NEITHER runs; fast_restore tested.
        let fast = engine.fast_snapshot().unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(calls_a.load(Ordering::Relaxed), a_after_t0 + 1);
        assert_eq!(calls_b.load(Ordering::Relaxed), b_after_t0);

        // Step 6 (ctx.tick == 5): WatchTagB mutates to 999 -> caught immediately!
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(err.contains("watch_b_forbidden"), "unexpected error: {err}");
        assert_eq!(Err(err), legacy_validate(&engine.world));

        // fast_restore + validate_full must re-run all watched scene validators.
        engine.fast_restore(&fast).unwrap();
        let a_before_full = calls_a.load(Ordering::Relaxed);
        let b_before_full = calls_b.load(Ordering::Relaxed);
        engine.validate_full().unwrap();
        assert!(calls_a.load(Ordering::Relaxed) > a_before_full);
        assert!(calls_b.load(Ordering::Relaxed) > b_before_full);
    }

    #[test]
    fn ancestor_transform_watch_triggers_only_when_parent_transform_mutates() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);

        let mut b = EngineBuilder::new();
        b.register_component::<WatchTagA>(
            "test.watch_a@1",
            json!({"fields": {"limit": {"type": "number"}}}),
            |_| Ok(()),
        )
        .unwrap();
        b.enable_runtime_component_validation::<WatchTagA>("test.watch_a@1", |_| true)
            .unwrap();
        b.register_component::<WatchTagB>(
            "test.watch_b@1",
            json!({"fields": {"code": {"type": "integer"}}}),
            |_| Ok(()),
        )
        .unwrap();
        b.enable_runtime_component_validation::<WatchTagB>("test.watch_b@1", |_| true)
            .unwrap();
        b.model_registry_mut()
            .register_watched_context_scene_validator(
                "test.ancestor_guard@1",
                engine_model::SceneValidatorWatch::new(&[])
                    .with_ancestor_transforms(true)
                    .with_hierarchy(true),
                move |ctx| {
                    calls_ref.fetch_add(1, Ordering::Relaxed);
                    let mut diags = Vec::new();
                    for (id, e) in &ctx.scene().entities {
                        if let Some(parent_id) = e.parent.as_deref()
                            && let Some(t) = ctx
                                .runtime_component::<Transform>(parent_id, engine_model::TRANSFORM)
                                .cloned()
                                .or_else(|| {
                                    ctx.decode::<Transform>(parent_id, engine_model::TRANSFORM)
                                        .ok()
                                        .flatten()
                                        .map(|rc| (*rc).clone())
                                })
                            && (t.scale[0] - t.scale[1]).abs() > 1e-4
                        {
                            diags.push(engine_model::Diagnostic::new(
                                "non_uniform_ancestor",
                                format!("/entities/{id}/parent"),
                                "Ancestor scale must be uniform",
                            ));
                        }
                    }
                    diags
                },
            )
            .unwrap();
        b.model_registry_mut()
            .declare_builtin_scene_validator_reads(
                "test.ancestor_guard@1",
                &[],
                &[],
                Some(&["test.watch_b@1"]),
            )
            .unwrap();
        b.add_system(
            SystemDescriptor::new("move_leaf_then_parent"),
            |world, ctx| {
                if ctx.tick <= 2 {
                    // Moving child leaf only must NOT trigger ancestor_transform validator.
                    world.get_mut::<Transform>(&uuid(2)).unwrap().translation[0] = ctx.tick as f32;
                } else if ctx.tick == 3 {
                    // Mutating parent anchor to non-uniform scale MUST trigger immediately!
                    world.get_mut::<Transform>(&uuid(1)).unwrap().scale = [1.0, 2.0, 1.0];
                }
                Ok(())
            },
        )
        .unwrap();

        let mut engine = b.build(two_tag_scene(true), 88).unwrap();
        // Step 1 (ctx.tick == 0): warms cache.
        engine.step(InputState::default()).unwrap();
        let after_t0 = calls.load(Ordering::Relaxed);

        // Steps 2 & 3 (ctx.tick == 1, 2): child moves, ancestor does not -> validator skipped!
        engine.step(InputState::default()).unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), after_t0);

        // Step 4 (ctx.tick == 3): parent anchor gets non-uniform scale -> caught immediately!
        let err = engine.step(InputState::default()).unwrap_err();
        assert!(
            err.contains("non_uniform_ancestor"),
            "unexpected error: {err}"
        );
        assert_eq!(Err(err), legacy_validate(&engine.world));
    }
}
