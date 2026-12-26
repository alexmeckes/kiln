//! Scene projection, direct-live validation, and whole-world validation passes.
use crate::*;

mod live_validators;
mod projection;
#[cfg(test)]
mod tests;
mod watched;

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

struct CachedDirectNonLive {
    name: String,
    encode_checked: fn(&EcsWorld, Entity, &str) -> Result<Option<Value>, String>,
    can_validate_typed: bool,
    validate_typed_streaming: registry::ValidateTypedStreamingFn,
}

struct CachedDirectCodec {
    comp_id: bevy_ecs::component::ComponentId,
    live: Option<CachedDirectLive>,
    non_live: Option<CachedDirectNonLive>,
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
    eligible: Option<RuntimeComponentEligibility>,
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

type DirectLiveArchRange = Option<(usize, usize, bool, bool)>;

struct DirectLiveState {
    codecs: Vec<CachedDirectCodec>,
    /// Per-archetype `(start, end, has_live_assets, has_non_live_assets)`.
    arch_ranges: Vec<DirectLiveArchRange>,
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
            && !world.world_swapped()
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
        let direct_codecs_opt = if matches!(output, ValidationOutput::Restore(_)) {
            None
        } else {
            self.direct_live_codecs(&present_codecs, &present, &live_names)
        };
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
                if discard_output && !present_codecs.is_empty() {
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
