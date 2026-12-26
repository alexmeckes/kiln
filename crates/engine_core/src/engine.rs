//! Fixed-tick Engine stepping, checkpoints, snapshots, and validation scheduling.
use crate::*;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub format: u32,
    pub engine: String,
    pub catalog_hash: String,
    pub scene_revision: String,
    pub tick: u64,
    pub seed: u64,
    pub scene: Scene,
    pub resources: BTreeMap<String, Value>,
    pub events: Vec<GameEvent>,
    pub checksum: String,
}
impl Checkpoint {
    pub(crate) fn digest(&self) -> Result<String, String> {
        hash(&(
            self.format,
            &self.engine,
            &self.catalog_hash,
            &self.scene_revision,
            self.tick,
            self.seed,
            &self.scene,
            &self.resources,
            &self.events,
        ))
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub tick: u64,
    pub seed: u64,
    pub scene_revision: String,
    pub state_hash: String,
    pub scene: Scene,
    pub resources: BTreeMap<String, Value>,
    pub entities: Vec<RenderEntity>,
    pub events: Vec<GameEvent>,
    pub fault: Option<String>,
}
/// Deterministic read-only summary of mutations recorded during the most recent `Engine::step`.
/// Diagnostics/observation only; never enters checkpoints, snapshots, or `state_hash`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StepDelta {
    pub tick: u64,
    pub changed_entities: Vec<String>,
    pub touched_resources: Vec<String>,
    pub event_count: usize,
}

#[derive(Clone, Default)]
pub(crate) struct LastStepRecord {
    has_stepped: bool,
    tick: u64,
    boundary: u32,
    this_run: u32,
    world_swapped: bool,
    structural: Vec<String>,
    touched_resource_indices: Vec<usize>,
    event_count: usize,
}

impl LastStepRecord {
    fn record(
        &mut self,
        world: &EngineWorld,
        boundary: bevy_ecs::change_detection::Tick,
        this_run: bevy_ecs::change_detection::Tick,
        world_swapped: bool,
        event_count: usize,
    ) {
        self.has_stepped = true;
        self.tick = world.tick;
        self.boundary = boundary.get();
        self.this_run = this_run.get();
        self.world_swapped = world_swapped;
        self.event_count = event_count;
        const MAX_LAST_STEP_STRUCTURAL_CAP: usize = 1_024;
        const MAX_LAST_STEP_RESOURCES_CAP: usize = 256;
        self.structural.clear();
        if self.structural.capacity() > MAX_LAST_STEP_STRUCTURAL_CAP {
            self.structural.shrink_to_fit();
        }
        self.structural
            .extend(world.structural_changes().map(str::to_owned));
        self.touched_resource_indices.clear();
        if self.touched_resource_indices.capacity() > MAX_LAST_STEP_RESOURCES_CAP {
            self.touched_resource_indices.shrink_to_fit();
        }
        if !world_swapped {
            let slots = world.touched_resource_slots();
            self.touched_resource_indices.extend_from_slice(slots);
            if self.touched_resource_indices.len() > 1 {
                self.touched_resource_indices.sort_unstable();
            }
        }
    }

    fn materialize(&self, world: &EngineWorld) -> StepDelta {
        if !self.has_stepped {
            return StepDelta {
                tick: world.tick,
                ..StepDelta::default()
            };
        }
        let mut changed_entities: Vec<String> = if self.world_swapped {
            world.entities.keys().map(str::to_owned).collect()
        } else {
            let boundary = bevy_ecs::change_detection::Tick::new(self.boundary);
            let this_run = bevy_ecs::change_detection::Tick::new(self.this_run);
            let codecs: Vec<bevy_ecs::component::ComponentId> = world
                .registry
                .components
                .values()
                .filter_map(|binding| world.ecs.components().get_id(binding.ty))
                .collect();
            let mut out = Vec::new();
            for (id, meta) in &world.entities {
                let entity_ref = world.ecs.entity(meta.entity);
                let archetype = entity_ref.archetype();
                let changed = codecs.iter().any(|&comp_id| {
                    archetype.contains(comp_id)
                        && entity_ref
                            .get_change_ticks_by_id(comp_id)
                            .is_some_and(|ticks| ticks.is_changed(boundary, this_run))
                });
                if changed {
                    out.push(id.to_owned());
                }
            }
            out
        };
        if !self.structural.is_empty() {
            changed_entities.extend(self.structural.iter().cloned());
            changed_entities.sort_unstable();
            changed_entities.dedup();
        }
        let touched_resources: Vec<String> = if self.world_swapped {
            world.registry.resources.keys().cloned().collect()
        } else {
            let mut out = Vec::with_capacity(self.touched_resource_indices.len());
            let mut idx_iter = self.touched_resource_indices.iter().copied().peekable();
            for (idx, name) in world.registry.resources.keys().enumerate() {
                if idx_iter.peek() == Some(&idx) {
                    out.push(name.clone());
                    idx_iter.next();
                }
            }
            out
        };
        StepDelta {
            tick: self.tick,
            changed_entities,
            touched_resources,
            event_count: self.event_count,
        }
    }
}

const MAX_WAVE_SLOTS_CAP: usize = 256;

pub(crate) struct PrecomputedTickWave {
    pub(crate) parallel_indices: Vec<usize>,
    pub(crate) serial_indices: Vec<usize>,
}

pub(crate) struct TickWaveSchedule {
    pub(crate) waves: Vec<PrecomputedTickWave>,
    pub(crate) wave_of: Vec<usize>,
    pub(crate) has_parallel_wave: bool,
}

impl TickWaveSchedule {
    pub(crate) fn from_registered(systems: &[RegisteredSystem]) -> Self {
        let raw_waves = system_access::StagePlan::from_registered(systems).parallel_waves();
        let mut wave_of = vec![0usize; systems.len()];
        let mut waves = Vec::with_capacity(raw_waves.len());
        let mut has_parallel_wave = false;
        for (wave_idx, wave) in raw_waves.into_iter().enumerate() {
            let mut parallel_indices = Vec::new();
            let mut serial_indices = Vec::new();
            for sys_idx in wave.system_indices {
                wave_of[sys_idx] = wave_idx;
                if systems[sys_idx].is_parallel() {
                    parallel_indices.push(sys_idx);
                } else {
                    serial_indices.push(sys_idx);
                }
            }
            if parallel_indices.len() >= 2 {
                has_parallel_wave = true;
            }
            waves.push(PrecomputedTickWave {
                parallel_indices,
                serial_indices,
            });
        }
        Self {
            waves,
            wave_of,
            has_parallel_wave,
        }
    }
}

struct ParallelDispatchSlot {
    system_idx: usize,
    override_context: Option<TickContext>,
    result: Result<(), String>,
    output: system_access::ParallelOutput,
}

#[derive(Default)]
pub(crate) struct ParallelWaveScratch {
    outputs: Vec<system_access::ParallelOutput>,
    pending_results: Vec<Option<Result<(), String>>>,
    serial_done: Vec<bool>,
    wave_slots: Vec<ParallelDispatchSlot>,
}

impl ParallelWaveScratch {
    fn ensure_outputs(&mut self, system_count: usize) {
        if self.outputs.len() < system_count {
            self.outputs
                .resize_with(system_count, system_access::ParallelOutput::default);
        }
    }

    fn prepare_untraced_tick(&mut self, system_count: usize) {
        self.ensure_outputs(system_count);
        for output in &mut self.outputs[..system_count] {
            output.clear_and_cap();
        }
        self.pending_results.clear();
        self.pending_results.resize_with(system_count, || None);
        self.serial_done.clear();
        self.serial_done.resize(system_count, false);
        self.wave_slots.clear();
        if self.wave_slots.capacity() > MAX_WAVE_SLOTS_CAP {
            self.wave_slots.shrink_to_fit();
        }
    }

    fn clear_pending_and_slots(&mut self) {
        for slot in self.wave_slots.drain(..) {
            if let Some(target) = self.outputs.get_mut(slot.system_idx) {
                *target = slot.output;
            }
        }
        if self.wave_slots.capacity() > MAX_WAVE_SLOTS_CAP {
            self.wave_slots.shrink_to_fit();
        }
        for output in &mut self.outputs {
            output.clear_and_cap();
        }
        self.pending_results.fill(None);
    }
}

/// Immutable per-engine flags derived once from `Registry` at build time so
/// `Engine::step_inner` skips absent optional kernel subsystems with zero resource lookups.
#[derive(Clone, Copy, Debug)]
pub(crate) struct StepFeatureFlags {
    pub(crate) has_player_controls: bool,
    pub(crate) has_host_channels: bool,
    pub(crate) has_scopes: bool,
    pub(crate) has_value_modifiers: bool,
    pub(crate) has_time_domains: bool,
    pub(crate) has_deferred_commands: bool,
    pub(crate) has_reservations: bool,
    pub(crate) has_runtime_jobs: bool,
    pub(crate) has_message_boundaries: bool,
    pub(crate) has_input_contexts: bool,
}

impl StepFeatureFlags {
    pub(crate) fn from_registry(registry: &Registry) -> Self {
        Self {
            has_player_controls: registry
                .resources
                .contains_key("engine.player_control_latch@1"),
            has_host_channels: !registry.host_channels.0.is_empty(),
            has_scopes: registry.resources.contains_key(scopes::OWNERSHIP_SCOPES),
            has_value_modifiers: registry.value_modifiers.is_some(),
            has_time_domains: registry.resources.contains_key(time::TIME_DOMAINS),
            has_deferred_commands: registry
                .resources
                .contains_key(deferred_commands::DEFERRED_COMMANDS),
            has_reservations: registry.resources.contains_key(reservations::RESERVATIONS),
            has_runtime_jobs: jobs::execution_enabled(registry),
            has_message_boundaries: !registry.message_boundaries.is_empty(),
            has_input_contexts: registry
                .resources
                .contains_key(input_contexts::INPUT_CONTEXTS),
        }
    }
}

pub struct Engine {
    pub(crate) world: EngineWorld,
    pub(crate) registry: Arc<Registry>,
    pub(crate) systems: Vec<RegisteredSystem>,
    pub(crate) tick_schedule: Arc<TickWaveSchedule>,
    pub(crate) reconcile: Vec<RegisteredSystem>,
    pub(crate) restore_validators: Vec<WorldValidator>,
    pub(crate) restore_validator_gates: Arc<Vec<Option<registry::RestoreValidatorGate>>>,
    pub(crate) restore_validator_stamps: Vec<Option<(u64, u64, u64)>>,
    pub(crate) restore_validator_names: Arc<BTreeMap<usize, &'static str>>,
    pub(crate) last_change_tick_check: u32,
    pub(crate) catalog: Arc<Value>,
    pub(crate) fingerprint: String,
    pub(crate) source_revision: String,
    pub(crate) source_id: String,
    pub(crate) source_label: String,
    // The published rows and the dirty-row cache behind them (CONT-5).
    pub(crate) presentation: on_demand_presentation::OnDemandPresentation,
    pub(crate) fault: Option<String>,
    pub(crate) validation: validation_policy::ValidationSchedule,
    pub(crate) component_check: ComponentCheck,
    pub(crate) last_step: LastStepRecord,
    pub(crate) last_tick_dirty: profiling::TickDirtyStats,
    pub(crate) tick_timing_ring: profiling::TickTimingRing,
    pub(crate) parallel_systems: bool,
    pub(crate) last_wave_stats: system_access::ParallelWaveStats,
    pub(crate) wave_scratch: ParallelWaveScratch,
    pub(crate) domain_before_scratch: Vec<(String, u64)>,
    pub(crate) step_flags: StepFeatureFlags,
}
impl Engine {
    pub fn world(&self) -> &EngineWorld {
        &self.world
    }
    pub fn tick(&self) -> u64 {
        self.world.tick
    }
    /// Borrow the opt-in `engine.sprite_batches@1` resource if registered.
    pub fn sprite_batches(&self) -> Option<&SpriteBatches2d> {
        self.world.sprite_batches()
    }
    pub fn seed(&self) -> u64 {
        self.world.seed
    }
    pub fn scene_revision(&self) -> &str {
        &self.source_revision
    }
    pub fn catalog(&self) -> Value {
        self.catalog.as_ref().clone()
    }
    /// Read-only component contracts for this exact runtime, including types
    /// installed by runtime plugins that are absent from authoring-only builds.
    pub fn model_registry(&self) -> &ComponentRegistry {
        &self.registry.model
    }
    pub fn catalog_hash(&self) -> &str {
        &self.fingerprint
    }
    pub fn application_identity(&self) -> Option<&str> {
        self.registry.application_identity.as_deref()
    }

    /// Number of callbacks in this engine's ordered complete-world restore
    /// validation pass. Indices are local to this exact constructed engine.
    #[doc(hidden)]
    pub fn restore_validator_count(&self) -> usize {
        self.restore_validators.len()
    }

    /// Run one actual registered restore callback for read-only diagnostics.
    /// This partial check does not run startup, step, ordinary world validation,
    /// or any other restore callback. Its success does not establish that the
    /// complete world or a checkpoint is valid. Normal validation is unchanged.
    #[doc(hidden)]
    pub fn validate_restore_validator(&self, index: usize) -> Result<(), String> {
        let validate = self.restore_validators.get(index).ok_or_else(|| {
            format!(
                "Restore validator index {index} is out of range for {} callbacks",
                self.restore_validators.len()
            )
        })?;
        validate(&self.world)
    }
    pub fn presentation(&self) -> Vec<RenderEntity> {
        self.presentation.published().to_vec()
    }
    /// The rows the latest successful step (or build, restore or edit) published, equal
    /// byte for byte to `EngineWorld::presentation` at that point. `engine_core` maintains
    /// them by dirty rows at each step (`PresentationMode`): reading this is free, so hosts
    /// read it every drawn frame and must not cache or rebuild presentation themselves. A
    /// presentation error quarantines the step that caused it and leaves the last good
    /// rows here.
    pub fn presentation_ref(&self) -> &[RenderEntity] {
        self.presentation.published()
    }
    /// Zero-copy slice of contiguous column-major 4×4 world matrices maintained by
    /// `OnDemandPresentation` in canonical entity ID order (64 bytes per entity).
    /// Matches `presentation_ref()[i].world_matrix` without materializing cold `RenderEntity` rows.
    #[inline]
    pub fn presentation_hot_world_matrices(&self) -> &[[f32; 16]] {
        self.presentation.hot_world_matrices()
    }
    /// Zero-copy slice of contiguous hot TRS transforms (`translation`, `rotation`, `scale`)
    /// maintained by `OnDemandPresentation` in canonical entity ID order.
    /// Matches `presentation_ref()[i]` without materializing cold `RenderEntity` rows.
    #[inline]
    pub fn presentation_hot_trs(&self) -> &[HotTrs] {
        self.presentation.hot_trs()
    }
    /// Zero-copy slice of contiguous `active` flags maintained by `OnDemandPresentation`
    /// in canonical entity ID order.
    /// Matches `presentation_ref()[i].active` without materializing cold `RenderEntity` rows.
    #[inline]
    pub fn presentation_hot_active(&self) -> &[bool] {
        self.presentation.hot_active()
    }
    /// Monotonic counter incremented every time `presentation_ref()` is updated by a step,
    /// restore, or rebuild. Host-side observation only; never enters checkpoints or `state_hash`.
    pub fn presentation_revision(&self) -> u64 {
        self.presentation.revision()
    }
    /// Exact row indices into `presentation_ref()` modified by the latest incremental step
    /// (`None` when the latest update performed a full rebuild or `PresentationMode::PerTick`).
    /// Host-side observation only; never enters checkpoints or `state_hash`.
    pub fn last_presentation_dirty_indices(&self) -> Option<&[usize]> {
        self.presentation.last_dirty_indices()
    }
    /// Choose how steps maintain `presentation_ref`. Host configuration, never catalog
    /// identity or state, inherited by every engine built from this one. `DirtyRows` (the
    /// default) and `PerTick` publish identical bytes; `PerTick` is the legacy full
    /// rebuild, kept as a reference and kill switch.
    pub fn set_presentation_mode(&mut self, mode: PresentationMode) {
        self.presentation.set_mode(mode);
    }
    pub fn presentation_mode(&self) -> PresentationMode {
        self.presentation.mode()
    }
    /// Toggle deterministic parallel execution for conflict-free `ParallelSystemFn` and
    /// `ParallelWriteSystemFn` waves.
    /// Host policy only: never affects catalog identity, checkpoints, or state hashes.
    pub fn set_parallel_systems(&mut self, enabled: bool) {
        self.parallel_systems = enabled;
    }
    pub fn parallel_systems(&self) -> bool {
        self.parallel_systems
    }
    /// Execution wave counters recorded during the most recent step.
    pub fn parallel_wave_stats(&self) -> system_access::ParallelWaveStats {
        self.last_wave_stats
    }
    #[cfg(test)]
    pub(crate) fn parallel_wave_scratch_caps(&self) -> (usize, usize, Vec<(usize, usize, usize)>) {
        (
            self.wave_scratch.wave_slots.capacity(),
            self.wave_scratch.outputs.capacity(),
            self.wave_scratch
                .outputs
                .iter()
                .map(system_access::ParallelOutput::capacities)
                .collect(),
        )
    }
    #[cfg(test)]
    pub(crate) fn parallel_wave_slab_counts(&self) -> Vec<usize> {
        self.wave_scratch
            .outputs
            .iter()
            .map(system_access::ParallelOutput::slab_count)
            .collect()
    }
    /// Serializable summary of this engine's tick stage schedule (waves, max width, conflicts).
    pub fn tick_stage_summary(&self) -> system_access::StagePlanSummary {
        system_access::StagePlan::from_registered(&self.systems).summary()
    }
    /// Rows, dirty rows of the latest step, full passes and the latest full pass's reason.
    /// Deterministic summary of mutations recorded during the latest completed `step()`.
    /// Computed lazily on read with zero overhead when never queried.
    pub fn last_step_delta(&self) -> StepDelta {
        self.last_step.materialize(&self.world)
    }
    /// O(1) dirty-write counters captured at the end of the most recent completed step.
    /// Observation only; never enters checkpoints, snapshots, or `state_hash`.
    pub fn last_tick_dirty_stats(&self) -> profiling::TickDirtyStats {
        self.last_tick_dirty
    }
    /// Fixed-capacity zero-allocation rolling ring buffer of per-tick timing and dirty-write
    /// observations. Never enters checkpoints, snapshots, or `state_hash`.
    pub fn tick_timing_ring(&self) -> &profiling::TickTimingRing {
        &self.tick_timing_ring
    }
    /// Mutable access to the observation-only rolling tick timing ring (e.g., to clear samples).
    pub fn tick_timing_ring_mut(&mut self) -> &mut profiling::TickTimingRing {
        &mut self.tick_timing_ring
    }
    /// Record externally measured phase durations (in microseconds) paired with the latest
    /// tick's O(1) dirty-write counters into [`Self::tick_timing_ring`]. Zero heap allocations.
    pub fn record_tick_timing_us(
        &mut self,
        total_us: u32,
        systems_us: u32,
        validation_us: u32,
        presentation_us: u32,
    ) {
        let dirty = self.last_tick_dirty;
        self.tick_timing_ring.push(profiling::TickTimingSample {
            tick: self.world.tick,
            total_us,
            systems_us,
            validation_us,
            presentation_us,
            dirty_entities: dirty.dirty_entities,
            dirty_components: dirty.dirty_components,
            dirty_resources: dirty.dirty_resources,
            structural_changes: dirty.structural_changes,
            entity_count: dirty.entity_count,
        });
    }
    pub fn presentation_receipt(&self) -> PresentationReceipt {
        self.presentation.receipt()
    }

    /// Edit an independent checkpoint-restored candidate without stepping or
    /// startup. Failed edits leave the source untouched. The callback is trusted
    /// Rust like ordinary systems and must keep external side effects out.
    pub fn edited_candidate(
        &self,
        edit: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
    ) -> Result<Self, String> {
        self.edited_candidate_with_resources(BTreeMap::new(), edit)
    }

    /// Admit coordinated entity/resource edits on a private restored candidate.
    /// All resources decode before edits; whole-world checks run after both.
    pub fn edited_candidate_with_resources(
        &self,
        replacements: BTreeMap<String, Value>,
        edit: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
    ) -> Result<Self, String> {
        if self.fault.is_some() {
            return Err("Cannot checkpoint a faulted world".into());
        }
        self.world.validate()?;
        for validate in &self.restore_validators {
            validate(&self.world)?;
        }
        for system in &self.systems {
            processing::validate_system(&self.world, &system.descriptor)?;
        }
        let mut candidate_world = self.world.clone_live();
        for (name, value) in replacements {
            let binding = self
                .registry
                .resources
                .get(&name)
                .ok_or_else(|| format!("Unknown replacement resource {name}"))?;
            validate_wire_numbers(&value)?;
            let resource = (binding.decode)(&value)?;
            (binding.validate)(resource.as_ref())?;
            candidate_world.replace_resource_by_name(&name, resource);
            candidate_world.record_resource_change(&name);
        }
        edit(&mut candidate_world)?;
        candidate_world.validate()?;
        let context = TickContext {
            tick: candidate_world.tick,
            dt: 0.,
            input: InputState::default(),
        };
        if !self.reconcile.is_empty() {
            for system in &self.reconcile {
                system
                    .invoke(&mut candidate_world, &context)
                    .map_err(|e| format!("Reconcile {}: {e}", system.descriptor.name))?;
            }
            candidate_world.validate()?;
        }
        for validate in &self.restore_validators {
            validate(&candidate_world)?;
        }
        let presentation = self
            .presentation
            .rebuilt(&candidate_world, FullPresentationReason::Edit)?;
        candidate_world.presentation_epoch = self.world.presentation_epoch;
        candidate_world.presentation_reset_epoch = self.world.presentation_reset_epoch;
        candidate_world.mark_presentation_discontinuity();
        let validation = self.validation.inherit(&candidate_world);
        let last_change_tick_check = candidate_world.ecs.read_change_tick().get();
        let restore_validator_stamps = vec![None; self.restore_validators.len()];
        Ok(Self {
            world: candidate_world,
            registry: self.registry.clone(),
            systems: self.systems.clone(),
            tick_schedule: self.tick_schedule.clone(),
            reconcile: self.reconcile.clone(),
            restore_validators: self.restore_validators.clone(),
            restore_validator_gates: self.restore_validator_gates.clone(),
            restore_validator_stamps,
            restore_validator_names: self.restore_validator_names.clone(),
            last_change_tick_check,
            catalog: self.catalog.clone(),
            fingerprint: self.fingerprint.clone(),
            source_revision: self.source_revision.clone(),
            source_id: self.source_id.clone(),
            source_label: self.source_label.clone(),
            presentation,
            fault: None,
            validation,
            component_check: ComponentCheck::default(),
            last_step: LastStepRecord::default(),
            last_tick_dirty: profiling::TickDirtyStats::default(),
            tick_timing_ring: profiling::TickTimingRing::new(),
            parallel_systems: self.parallel_systems,
            last_wave_stats: system_access::ParallelWaveStats::default(),
            wave_scratch: ParallelWaveScratch::default(),
            domain_before_scratch: Vec::new(),
            step_flags: self.step_flags,
        })
    }

    /// Atomically replace named registered resources without exposing mutable
    /// world access. Decode first, then check whole-world invariants and rebuild
    /// presentation. Returned validation errors restore every previous resource.
    /// As with other plugin callbacks, validators are trusted Rust code.
    pub fn replace_resources(
        &mut self,
        replacements: BTreeMap<String, Value>,
    ) -> Result<(), String> {
        if self.fault.is_some() {
            return Err("Cannot replace resources in a faulted world".into());
        }
        let mut decoded = BTreeMap::new();
        for (name, value) in replacements {
            let binding = self
                .registry
                .resources
                .get(&name)
                .ok_or_else(|| format!("Unknown replacement resource {name}"))?;
            validate_wire_numbers(&value).map_err(|error| format!("Resource {name}: {error}"))?;
            let resource =
                (binding.decode)(&value).map_err(|error| format!("Resource {name}: {error}"))?;
            (binding.validate)(resource.as_ref())
                .map_err(|error| format!("Resource {name}: {error}"))?;
            decoded.insert(name, resource);
        }
        let previous: Vec<(usize, String, Box<dyn Any + Send + Sync>)> = decoded
            .into_iter()
            .map(|(name, value)| {
                let slot = self
                    .world
                    .resource_slot_by_name(&name)
                    .expect("Replacement resource was registered and initialized");
                let old = std::mem::replace(&mut self.world.resources[slot], value);
                self.world.tick_dirty.bump_resource_version(slot);
                (slot, name, old)
            })
            .collect();
        self.world.invalidate_validation_cache();
        self.restore_validator_stamps.fill(None);
        let validated = (|| {
            self.world.validate()?;
            for validate in &self.restore_validators {
                validate(&self.world)?;
            }
            self.presentation
                .rebuilt(&self.world, FullPresentationReason::ReplaceResources)
        })();
        match validated {
            Ok(presentation) => {
                let mut had_discontinuity = false;
                for (_, name, _) in &previous {
                    self.world.record_resource_change(name);
                    if name == change_tracking::CHANGE_TRACKING || name == ENTITY_LIFECYCLE {
                        had_discontinuity = true;
                    }
                }
                // A valid replacement can rewind journal history or change live
                // incarnations without a component mutation. External derived
                // observations must establish a new baseline after publication.
                if had_discontinuity {
                    self.world.mark_presentation_discontinuity();
                }
                self.presentation = presentation;
                self.validation
                    .reset(&self.world, ForcedValidation::Restore);
                Ok(())
            }
            Err(error) => {
                for (slot, _, old) in previous {
                    self.world.resources[slot] = old;
                    self.world.tick_dirty.bump_resource_version(slot);
                }
                self.world.invalidate_validation_cache();
                self.restore_validator_stamps.fill(None);
                Err(error)
            }
        }
    }
    pub fn step(&mut self, input: InputState) -> Result<(), String> {
        self.step_inner(input, false, StepObservability::default())
            .map(|_| ())
    }
    #[inline]
    fn will_mutate_input_actions(&self, input: &InputState) -> bool {
        if self.step_flags.has_input_contexts {
            return true;
        }
        if self.step_flags.has_player_controls
            && let Some(action) = self.pause_action_name()
            && input.actions.contains_key(action)
        {
            return true;
        }
        false
    }
    /// Step while recycling `input`'s action map buffer back into `*input` when the
    /// engine does not mutate `input.actions` during admission, eliminating per-tick
    /// `BTreeMap` and action-key `String` clones in steady-state rollouts.
    pub fn step_reusing_input(&mut self, input: &mut InputState) -> Result<(), String> {
        if !self.will_mutate_input_actions(input) && input.messages.is_empty() {
            self.validate_input_actions(input)?;
            let moved = std::mem::take(input);
            let returned = self.step_inner(moved, true, StepObservability::default())?;
            *input = returned;
            Ok(())
        } else {
            self.step(input.clone())
        }
    }
    /// Step like [`Self::step_reusing_input`] while recording compact phase timings and O(1)
    /// dirty-write counters into [`Self::tick_timing_ring`] using a host-supplied monotonic
    /// millisecond clock with **zero heap allocations**.
    /// Observation only: never alters `state_hash()`, snapshots, or checkpoints.
    pub fn step_timed_reusing_input(
        &mut self,
        input: &mut InputState,
        now_ms: &mut dyn FnMut() -> f64,
    ) -> Result<(), String> {
        let mut timer = profiling::LightweightTickTimer::new(now_ms);
        let obs = StepObservability {
            timer: Some(&mut timer),
            ..StepObservability::default()
        };
        if !self.will_mutate_input_actions(input) && input.messages.is_empty() {
            self.validate_input_actions(input)?;
            let moved = std::mem::take(input);
            let returned = self.step_inner(moved, true, obs)?;
            *input = returned;
        } else {
            let _ = self.step_inner(input.clone(), false, obs)?;
        }
        if let Some(sample) = timer.finish(self.world.tick, self.last_tick_dirty) {
            self.tick_timing_ring.push(sample);
        }
        Ok(())
    }
    fn validate_input_actions(&self, input: &InputState) -> Result<(), String> {
        input.validate()?;
        for (name, value) in &input.actions {
            let action = self
                .registry
                .actions
                .get(name)
                .ok_or_else(|| format!("Unknown input action: {name}"))?;
            if *value < action.minimum || *value > action.maximum {
                return Err(format!(
                    "Input action {name} is outside its registered range"
                ));
            }
        }
        Ok(())
    }
    /// Run the same simulation schedule while collecting bounded event provenance.
    /// Observation does not change state hashes. On failure the trace includes the failing system.
    pub fn step_traced(&mut self, input: InputState) -> (Result<(), String>, Vec<SystemTrace>) {
        let mut trace = Vec::new();
        let result = self
            .step_inner(
                input,
                false,
                StepObservability {
                    trace: Some(&mut trace),
                    ..StepObservability::default()
                },
            )
            .map(|_| ());
        (result, trace)
    }
    /// Observe selected registered values immediately around actual callbacks.
    /// This cannot see writes reverted within one callback or establish causality.
    /// Invalid selectors are rejected before any input or boundary work occurs.
    pub fn step_watched(
        &mut self,
        input: InputState,
        config: &SystemWatchConfig,
    ) -> (Result<(), String>, Vec<SystemTrace>) {
        if let Err(error) = self.validate_system_watch(config) {
            return (Err(error), Vec::new());
        }
        let mut trace = Vec::new();
        let result = self
            .step_inner(
                input,
                false,
                StepObservability {
                    trace: Some(&mut trace),
                    watch: Some(config),
                    ..StepObservability::default()
                },
            )
            .map(|_| ());
        (result, trace)
    }
    /// Opt-in single-tick causal provenance recording for a target RFC 6901 snapshot pointer.
    /// Runs the exact same schedule serially and never alters `state_hash()` or checkpoints.
    pub fn step_causal(
        &mut self,
        input: InputState,
        target_pointer: &str,
    ) -> (Result<(), String>, CausalTickTrace) {
        if let Err(error) = causal_trace::parse_pointer_segments(target_pointer) {
            let empty = CausalTickTrace {
                tick_before: self.world.tick,
                tick_after: self.world.tick,
                target_pointer: target_pointer.to_owned(),
                before: None,
                after: None,
                changed: false,
                input_frame: CausalInputFrame::default(),
                boundaries: Vec::new(),
            };
            return (Err(error), empty);
        }
        let mut collector = causal_trace::CausalStepCollector::begin(self, target_pointer, &input);
        let result = self
            .step_inner(
                input,
                false,
                StepObservability {
                    causal: Some(&mut collector),
                    ..StepObservability::default()
                },
            )
            .map(|_| ());
        let trace = collector.finish(self);
        (result, trace)
    }
    /// Read a targeted RFC 6901 snapshot pointer directly without encoding the entire snapshot.
    pub fn read_snapshot_pointer(&self, pointer: &str) -> Result<Option<Value>, String> {
        causal_trace::read_engine_snapshot_pointer(self, pointer)
    }
    /// Measure the identical schedule with a host-supplied monotonic clock.
    /// The report includes attempted work on failure and is never checkpointed.
    pub fn step_profiled(
        &mut self,
        input: InputState,
        now_ms: &mut dyn FnMut() -> f64,
    ) -> (Result<(), String>, TickProfile) {
        self.step_profiled_with_options(input, now_ms, ProfileOptions::default())
    }

    /// Profile a single step with optional child timings on the same host clock.
    pub fn step_profiled_with_options(
        &mut self,
        input: InputState,
        now_ms: &mut dyn FnMut() -> f64,
        options: ProfileOptions,
    ) -> (Result<(), String>, TickProfile) {
        let mut profiler = profiling::TickProfiler::new(self.tick(), now_ms, options);
        let result = self
            .step_inner(
                input,
                false,
                StepObservability {
                    profiler: Some(&mut profiler),
                    ..StepObservability::default()
                },
            )
            .map(|_| ());
        let entity_count = self.world.entities.len().min(u32::MAX as usize) as u32;
        let report = profiler.finish(self.tick(), entity_count, &result);
        (result, report)
    }
    fn step_inner(
        &mut self,
        mut input: InputState,
        input_prevalidated: bool,
        obs: StepObservability<'_, '_, '_, '_, '_, '_, '_>,
    ) -> Result<InputState, String> {
        let StepObservability {
            mut trace,
            mut profiler,
            watch,
            mut causal,
            mut timer,
        } = obs;
        let flags = self.step_flags;
        let mut watch_budget = watch.map(system_watch::TraceBudget::new);
        profiling::observe_phase(&mut profiler, "input_admission", || {
            if !input_prevalidated {
                self.validate_input_actions(&input)?;
            }
            if flags.has_host_channels {
                host_channels::check_admission(&self.registry.host_channels, &input)?;
            }
            if let Some(fault) = &self.fault {
                return Err(format!("Session is faulted: {fault}"));
            }
            if self.world.tick >= MAX_TICK {
                return Err("Tick limit reached".into());
            }
            Ok(())
        })?;
        // F3: computed before the partition consumes the host-channel messages.
        let events_before = self.world.events_emitted;
        let host_message = flags.has_host_channels
            && self.validation.is_periodic()
            && !input.messages.is_empty()
            && input
                .messages
                .iter()
                .any(|message| self.registry.host_channels.contains(&message.channel));
        if let Some(c) = &mut causal {
            c.prepare_boundary(&mut self.world);
        }
        let gameplay_admitted = if flags.has_player_controls {
            self.admit_player_input(&mut input)
                .inspect_err(|error| self.fault = Some(error.clone()))?
        } else {
            true
        };
        if let Some(c) = &mut causal {
            c.set_gameplay_admitted(gameplay_admitted);
            c.record_kernel_boundary(&mut self.world, "kernel.input_admission", None);
            c.prepare_boundary(&mut self.world);
        }
        let host_res = if flags.has_host_channels {
            host_channels::partition_and_dispatch(
                &mut self.world,
                &self.registry.host_channels,
                &mut input,
                gameplay_admitted,
            )
        } else {
            Ok(())
        };
        if let Some(c) = &mut causal {
            c.record_kernel_boundary(
                &mut self.world,
                "kernel.host_channels",
                host_res.as_ref().err().cloned(),
            );
        }
        host_res.inspect_err(|error| self.fault = Some(error.clone()))?;
        if flags.has_scopes {
            scopes::expire(&mut self.world);
        }
        if flags.has_value_modifiers {
            value_modifiers::expire(&mut self.world);
        }
        let mut domain_before = std::mem::take(&mut self.domain_before_scratch);
        if flags.has_time_domains {
            time::clock_samples_into(&self.world, &mut domain_before);
        } else {
            domain_before.clear();
        }
        let step_result = (|| -> Result<InputState, String> {
            if gameplay_admitted && flags.has_deferred_commands {
                if let Some(c) = &mut causal {
                    c.prepare_boundary(&mut self.world);
                }
                let flush_res =
                    profiling::observe_phase(&mut profiler, "deferred_commands", || {
                        deferred_commands::flush(&mut self.world)
                    });
                if let Some(c) = &mut causal {
                    c.record_kernel_boundary(
                        &mut self.world,
                        "kernel.deferred_commands",
                        flush_res.as_ref().err().cloned(),
                    );
                }
                flush_res.inspect_err(|error| self.fault = Some(error.clone()))?;
            }
            // Deferred destruction must close action lifetimes before any job,
            // subscription or independent timer can publish at this boundary.
            if flags.has_scopes {
                scopes::expire(&mut self.world);
            }
            if flags.has_value_modifiers {
                value_modifiers::expire(&mut self.world);
            }
            if flags.has_reservations {
                reservations::advance(&mut self.world);
            }
            if gameplay_admitted && flags.has_runtime_jobs {
                if let Some(c) = &mut causal {
                    c.prepare_boundary(&mut self.world);
                }
                let jobs_res = profiling::observe_phase(&mut profiler, "runtime_jobs", || {
                    jobs::advance(&mut self.world)
                });
                if let Some(c) = &mut causal {
                    c.record_kernel_boundary(
                        &mut self.world,
                        "kernel.runtime_jobs",
                        jobs_res.as_ref().err().cloned(),
                    );
                }
                jobs_res.inspect_err(|error| self.fault = Some(error.clone()))?;
            }
            if let Some(c) = &mut causal {
                c.prepare_boundary(&mut self.world);
            }
            if flags.has_message_boundaries {
                for boundary in &self.registry.message_boundaries {
                    let res = boundary(&mut self.world);
                    if let Err(error) = res {
                        if let Some(c) = &mut causal {
                            c.record_kernel_boundary(
                                &mut self.world,
                                "kernel.message_boundaries",
                                Some(error.clone()),
                            );
                        }
                        self.fault = Some(error.clone());
                        return Err(error);
                    }
                }
            }
            if let Some(c) = &mut causal {
                c.record_kernel_boundary(&mut self.world, "kernel.message_boundaries", None);
            }
            if flags.has_time_domains {
                if let Some(c) = &mut causal {
                    c.prepare_boundary(&mut self.world);
                }
                let time_res = profiling::observe_phase(&mut profiler, "time_domains", || {
                    time::advance(&mut self.world, !gameplay_admitted)
                });
                if let Some(c) = &mut causal {
                    c.record_kernel_boundary(
                        &mut self.world,
                        "kernel.time_domains",
                        time_res.as_ref().err().cloned(),
                    );
                }
                time_res.inspect_err(|error| self.fault = Some(error.clone()))?;
            }
            if let Some(c) = &mut causal {
                c.prepare_boundary(&mut self.world);
            }
            let ctx_res = if flags.has_input_contexts {
                input_contexts::advance(&mut self.world, &mut input, gameplay_admitted)
            } else {
                Ok(())
            };
            if let Some(c) = &mut causal {
                c.record_kernel_boundary(
                    &mut self.world,
                    "kernel.input_contexts",
                    ctx_res.as_ref().err().cloned(),
                );
            }
            ctx_res.inspect_err(|error| self.fault = Some(error.clone()))?;
            let gameplay_context = TickContext {
                tick: self.world.tick(),
                dt: 1. / TICK_HZ as f32,
                input,
            };
            let systems_start = timer
                .as_deref_mut()
                .map(profiling::LightweightTickTimer::now_ms);
            let mut wave_stats = system_access::ParallelWaveStats::default();
            let can_parallel_waves = self.parallel_systems
                && profiler.is_none()
                && watch.is_none()
                && causal.is_none()
                && parallel::worker_count() > 1
                && self.tick_schedule.has_parallel_wave;

            if !can_parallel_waves {
                wave_stats.waves_executed = self.tick_schedule.waves.len();
                for system_idx in 0..self.systems.len() {
                    self.execute_tick_system_serial(
                        system_idx,
                        gameplay_admitted,
                        &domain_before,
                        &gameplay_context,
                        SerialTickObservability {
                            trace: &mut trace,
                            profiler: &mut profiler,
                            watch,
                            watch_budget: &mut watch_budget,
                            causal: &mut causal,
                        },
                    )?;
                }
            } else if trace.is_none() {
                let schedule = Arc::clone(&self.tick_schedule);
                let system_count = self.systems.len();
                self.wave_scratch.prepare_untraced_tick(system_count);
                let mut next_commit_idx = 0usize;

                for wave in &schedule.waves {
                    wave_stats.waves_executed += 1;
                    if wave.parallel_indices.len() >= 2 {
                        self.compute_parallel_system_batch(
                            &wave.parallel_indices,
                            gameplay_admitted,
                            &domain_before,
                            &gameplay_context,
                            next_commit_idx,
                            &mut wave_stats,
                        )?;
                    } else {
                        for &system_idx in &wave.parallel_indices {
                            self.compute_parallel_system_single(
                                system_idx,
                                gameplay_admitted,
                                &domain_before,
                                &gameplay_context,
                                next_commit_idx,
                            )?;
                        }
                    }

                    self.drain_parallel_finalizers(&mut next_commit_idx)?;

                    for &system_idx in &wave.serial_indices {
                        self.drain_parallel_finalizers(&mut next_commit_idx)?;
                        if let Err(err) = self.execute_tick_system_serial(
                            system_idx,
                            gameplay_admitted,
                            &domain_before,
                            &gameplay_context,
                            SerialTickObservability {
                                trace: &mut None,
                                profiler: &mut profiler,
                                watch: None,
                                watch_budget: &mut watch_budget,
                                causal: &mut None,
                            },
                        ) {
                            self.wave_scratch.clear_pending_and_slots();
                            return Err(err);
                        }
                        self.wave_scratch.serial_done[system_idx] = true;
                        self.drain_parallel_finalizers(&mut next_commit_idx)?;
                    }
                }
                self.drain_parallel_finalizers(&mut next_commit_idx)?;
            } else {
                // Traced execution preserves exact 0..N registration trace ordering while still
                // dispatching contiguous same-wave runs of `>= 2` parallel systems concurrently.
                let schedule = Arc::clone(&self.tick_schedule);
                let mut idx = 0usize;
                while idx < self.systems.len() {
                    wave_stats.waves_executed += 1;
                    if self.systems[idx].is_parallel() {
                        let start = idx;
                        let start_wave = schedule.wave_of[start];
                        while idx < self.systems.len()
                            && self.systems[idx].is_parallel()
                            && schedule.wave_of[idx] == start_wave
                        {
                            idx += 1;
                        }
                        if idx - start >= 2 {
                            self.execute_parallel_system_batch(
                                start..idx,
                                gameplay_admitted,
                                &domain_before,
                                &gameplay_context,
                                &mut trace,
                                &mut wave_stats,
                            )?;
                        } else {
                            self.execute_tick_system_serial(
                                start,
                                gameplay_admitted,
                                &domain_before,
                                &gameplay_context,
                                SerialTickObservability {
                                    trace: &mut trace,
                                    profiler: &mut profiler,
                                    watch: None,
                                    watch_budget: &mut watch_budget,
                                    causal: &mut None,
                                },
                            )?;
                        }
                    } else {
                        self.execute_tick_system_serial(
                            idx,
                            gameplay_admitted,
                            &domain_before,
                            &gameplay_context,
                            SerialTickObservability {
                                trace: &mut trace,
                                profiler: &mut profiler,
                                watch: None,
                                watch_budget: &mut watch_budget,
                                causal: &mut None,
                            },
                        )?;
                        idx += 1;
                    }
                }
            }
            self.last_wave_stats = wave_stats;
            if let (Some(t), Some(start)) = (timer.as_deref_mut(), systems_start) {
                t.record_systems(start);
            }
            if gameplay_admitted {
                self.world
                    .record_previous_actions(&gameplay_context.input.actions);
            }
            // Validation policy (docs/validation-policy.md): complete-world validation at
            // every forced point, component-local checks of this step's writes otherwise.
            let validation_start = timer
                .as_deref_mut()
                .map(profiling::LightweightTickTimer::now_ms);
            self.validation.read_marks_into_scratch(&self.world);
            let tick_after = self.world.tick + u64::from(gameplay_admitted);
            let periodic = self.validation.is_periodic();
            let full = self.validation.decide_from_scratch(
                self.world.tick,
                gameplay_admitted,
                host_message,
            );
            let full = full.map(|reason| self.validation.begin_full(reason, tick_after));
            let mut projection = None;
            if full.is_some() {
                if periodic {
                    // Forced validation under Periodic policy must execute a fresh full O(N) pass
                    // including all active scene validators rather than reusing steady-state cache.
                    self.world.invalidate_validation_cache();
                    self.restore_validator_stamps.fill(None);
                    profiling::skip_phase(&mut profiler, "component_validation");
                }
                let output = if self.world.registry.reuse_restore_projection {
                    ValidationOutput::Restore(&mut projection)
                } else {
                    ValidationOutput::Discard
                };
                if let Err(error) =
                    profiling::observe_world_validation(&mut profiler, &self.world, output)
                {
                    self.fault = Some(error.clone());
                    return Err(error);
                }
            } else {
                self.validation.begin_partial();
                let check = &mut self.component_check;
                let world = &mut self.world;
                if let Err(error) =
                    profiling::observe_phase(&mut profiler, "component_validation", || {
                        world.validate_changed(check)
                    })
                {
                    self.fault = Some(error.clone());
                    return Err(error);
                }
                profiling::skip_phase(&mut profiler, "world_validation");
            }
            if gameplay_admitted {
                self.world.tick += 1;
            }
            if full.is_some() {
                if periodic {
                    self.restore_validator_stamps.fill(None);
                }
                let restored = self.world.restore_projection.with_scene(projection, || {
                    profiling::observe_restore_validation(
                        &mut profiler,
                        &self.restore_validators,
                        &self.restore_validator_gates,
                        &mut self.restore_validator_stamps,
                        &self.restore_validator_names,
                        &self.world,
                    )
                });
                if let Err(error) = restored {
                    self.restore_validator_stamps.fill(None);
                    self.fault = Some(error.clone());
                    return Err(error);
                }
                // Amortize clamping old bevy change ticks every 65,536 ticks (32,768x below
                // Bevy's MAX_CHANGE_AGE = 2^31) instead of sweeping every table column per tick.
                const CHECK_CHANGE_TICKS_INTERVAL: u32 = 65_536;
                let now_tick = self.world.ecs.read_change_tick().get();
                if self.world.world_swapped() {
                    self.last_change_tick_check = now_tick;
                } else if now_tick.wrapping_sub(self.last_change_tick_check)
                    >= CHECK_CHANGE_TICKS_INTERVAL
                {
                    self.world.ecs.check_change_ticks();
                    self.last_change_tick_check = now_tick;
                }
            } else {
                profiling::skip_phase(&mut profiler, "restore_validation");
            }
            self.validation.finish_step();
            if let (Some(t), Some(start)) = (timer.as_deref_mut(), validation_start) {
                t.record_validation(start);
            }
            // Dirty rows (CONT-5): recompute the rows this step can have changed, commit only
            // when every row and modifier succeeded, so a fault keeps the last good list.
            let presentation_start = timer
                .as_deref_mut()
                .map(profiling::LightweightTickTimer::now_ms);
            let (world, presentation) = (&mut self.world, &mut self.presentation);
            profiling::observe_phase(&mut profiler, "presentation", || presentation.step(world))
                .inspect_err(|e| self.fault = Some(e.clone()))?;
            if let (Some(t), Some(start)) = (timer, presentation_start) {
                t.record_presentation(start);
            }
            let step_end = self.world.ecs.read_change_tick();
            let step_boundary =
                bevy_ecs::change_detection::Tick::new(step_end.get().wrapping_sub(1));
            let event_count = (self.world.events_emitted - events_before) as usize;
            self.last_step.record(
                &self.world,
                step_boundary,
                step_end,
                self.world.world_swapped(),
                event_count,
            );
            if profiler.is_some() && !self.world.has_computed_dirty() {
                self.world.compute_dirty_values();
            }
            let dirty_stats = self.world.tick_dirty_stats();
            self.last_tick_dirty = dirty_stats;
            if let Some(p) = profiler {
                p.record_dirty_stats(dirty_stats);
            }
            self.world.finish_tick_dirty();
            Ok(gameplay_context.input)
        })();
        self.domain_before_scratch = domain_before;
        step_result
    }

    fn execute_tick_system_serial(
        &mut self,
        system_idx: usize,
        gameplay_admitted: bool,
        domain_before: &[(String, u64)],
        gameplay_context: &TickContext,
        obs: SerialTickObservability<'_, '_, '_, '_, '_>,
    ) -> Result<(), String> {
        let SerialTickObservability {
            trace,
            profiler,
            watch,
            watch_budget,
            causal,
        } = obs;
        let system = &self.systems[system_idx];
        if system.descriptor.input_context.is_some()
            || system.descriptor.processing.is_some()
            || system.descriptor.owner.is_some()
        {
            processing::validate_system(&self.world, &system.descriptor)
                .inspect_err(|error| self.fault = Some(error.clone()))?;
        }
        let Some(context) = processing::sample(
            &system.descriptor,
            &self.world,
            gameplay_admitted,
            domain_before,
            gameplay_context,
        ) else {
            return Ok(());
        };
        if trace.is_none()
            && profiler.is_none()
            && watch.is_none()
            && causal.is_none()
            && !system.is_active(&self.world, context.as_ref())
        {
            return Ok(());
        }
        let sampling = watch_budget.as_ref().is_none_or(|budget| budget.sampling());
        if let Some(c) = causal.as_deref_mut() {
            c.prepare_boundary(&mut self.world);
        } else if trace.is_some() && sampling {
            self.world.trace_events = Some(Vec::new());
            self.world.trace_events_dropped = 0;
        }
        let before = watch
            .filter(|_| sampling)
            .map(|config| system_watch::sample(&self.world, config));
        let is_parallel = self.systems[system_idx].is_parallel();
        if is_parallel {
            self.wave_scratch.ensure_outputs(self.systems.len());
        }
        let system = &self.systems[system_idx];
        let world = &mut self.world;
        let wave_scratch = &mut self.wave_scratch;
        let result = profiling::observe_system(profiler, &system.descriptor.name, || {
            if is_parallel {
                system.invoke_with_output(world, &context, &mut wave_scratch.outputs[system_idx])
            } else {
                system.invoke(world, &context)
            }
        });
        if let Some(c) = causal.as_deref_mut() {
            let events = self.world.trace_events.take().unwrap_or_default();
            c.record_system_boundary(
                &mut self.world,
                &self.systems[system_idx].descriptor,
                events,
                result.as_ref().err().cloned(),
            );
        }
        if let Some(trace) = trace {
            let watched = before.map(|before| {
                system_watch::differences(before, system_watch::sample(&self.world, watch.unwrap()))
            });
            let record = SystemTrace {
                system: system.descriptor.name.clone(),
                tick: context.tick,
                events: self.world.trace_events.take().unwrap_or_default(),
                events_dropped: self.world.trace_events_dropped,
                declared_reads: system.descriptor.reads.clone(),
                declared_writes: system.descriptor.writes.clone(),
                fault: result.as_ref().err().cloned(),
                watched: watch.map(|_| watched.unwrap_or_default()),
            };
            if let Some(budget) = watch_budget {
                budget.push(trace, record);
            } else {
                trace.push(record);
            }
        }
        if let Err(error) = result {
            self.fault = Some(format!("{}: {error}", system.descriptor.name));
            return Err(self.fault.clone().unwrap());
        }
        Ok(())
    }

    fn finalize_parallel_outcome(
        &mut self,
        system_idx: usize,
        run_result: Result<(), String>,
        next_commit_idx: usize,
    ) {
        match run_result {
            Ok(()) => {
                if system_idx > next_commit_idx {
                    if let Err(err) =
                        self.wave_scratch.outputs[system_idx].apply_writes(&mut self.world)
                    {
                        self.wave_scratch.outputs[system_idx].clear_and_cap();
                        self.wave_scratch.pending_results[system_idx] = Some(Err(err));
                    } else {
                        self.wave_scratch.pending_results[system_idx] = Some(Ok(()));
                    }
                } else {
                    self.wave_scratch.pending_results[system_idx] = Some(Ok(()));
                }
            }
            Err(err) => {
                self.wave_scratch.outputs[system_idx].clear_and_cap();
                self.wave_scratch.pending_results[system_idx] = Some(Err(err));
            }
        }
    }

    fn drain_parallel_finalizers(&mut self, next_commit_idx: &mut usize) -> Result<(), String> {
        while *next_commit_idx < self.systems.len() {
            let idx = *next_commit_idx;
            if self.wave_scratch.serial_done[idx] {
                *next_commit_idx += 1;
                continue;
            }
            let Some(run_result) = self.wave_scratch.pending_results[idx].take() else {
                break;
            };
            let final_result = match run_result {
                Ok(()) => self.wave_scratch.outputs[idx].apply_all_in_place(&mut self.world),
                Err(error) => Err(error),
            };
            self.wave_scratch.outputs[idx].clear_and_cap();
            if let Err(error) = final_result {
                self.wave_scratch.clear_pending_and_slots();
                self.fault = Some(format!("{}: {error}", self.systems[idx].descriptor.name));
                return Err(self.fault.clone().unwrap());
            }
            *next_commit_idx += 1;
        }
        Ok(())
    }

    fn compute_parallel_system_single(
        &mut self,
        system_idx: usize,
        gameplay_admitted: bool,
        domain_before: &[(String, u64)],
        gameplay_context: &TickContext,
        next_commit_idx: usize,
    ) -> Result<(), String> {
        let system = &self.systems[system_idx];
        if (system.descriptor.input_context.is_some()
            || system.descriptor.processing.is_some()
            || system.descriptor.owner.is_some())
            && let Err(error) = processing::validate_system(&self.world, &system.descriptor)
        {
            self.wave_scratch.clear_pending_and_slots();
            self.fault = Some(error.clone());
            return Err(error);
        }
        let Some(context) = processing::sample(
            &system.descriptor,
            &self.world,
            gameplay_admitted,
            domain_before,
            gameplay_context,
        ) else {
            if !self.wave_scratch.outputs[system_idx].is_empty() {
                self.wave_scratch.outputs[system_idx].clear_and_cap();
            }
            self.wave_scratch.pending_results[system_idx] = Some(Ok(()));
            return Ok(());
        };
        if !system.is_active(&self.world, context.as_ref()) {
            if !self.wave_scratch.outputs[system_idx].is_empty() {
                self.wave_scratch.outputs[system_idx].clear_and_cap();
            }
            self.wave_scratch.pending_results[system_idx] = Some(Ok(()));
            return Ok(());
        }
        let run_result = self.systems[system_idx].invoke_parallel_into(
            &self.world,
            context.as_ref(),
            &mut self.wave_scratch.outputs[system_idx],
        );
        self.finalize_parallel_outcome(system_idx, run_result, next_commit_idx);
        Ok(())
    }

    fn compute_parallel_system_batch(
        &mut self,
        indices: &[usize],
        gameplay_admitted: bool,
        domain_before: &[(String, u64)],
        gameplay_context: &TickContext,
        next_commit_idx: usize,
        wave_stats: &mut system_access::ParallelWaveStats,
    ) -> Result<(), String> {
        self.wave_scratch.wave_slots.clear();
        for &system_idx in indices {
            let system = &self.systems[system_idx];
            if (system.descriptor.input_context.is_some()
                || system.descriptor.processing.is_some()
                || system.descriptor.owner.is_some())
                && let Err(error) = processing::validate_system(&self.world, &system.descriptor)
            {
                self.wave_scratch.clear_pending_and_slots();
                self.fault = Some(error.clone());
                return Err(error);
            }
            match processing::sample(
                &system.descriptor,
                &self.world,
                gameplay_admitted,
                domain_before,
                gameplay_context,
            ) {
                Some(context) if system.is_active(&self.world, context.as_ref()) => {
                    let override_context = match context {
                        std::borrow::Cow::Borrowed(_) => None,
                        std::borrow::Cow::Owned(ctx) => Some(ctx),
                    };
                    let output = std::mem::take(&mut self.wave_scratch.outputs[system_idx]);
                    self.wave_scratch.wave_slots.push(ParallelDispatchSlot {
                        system_idx,
                        override_context,
                        result: Ok(()),
                        output,
                    });
                }
                _ => {
                    if !self.wave_scratch.outputs[system_idx].is_empty() {
                        self.wave_scratch.outputs[system_idx].clear_and_cap();
                    }
                    self.wave_scratch.pending_results[system_idx] = Some(Ok(()));
                }
            }
        }
        if self.wave_scratch.wave_slots.is_empty() {
            return Ok(());
        }
        if self.wave_scratch.wave_slots.len() < 2 {
            let mut slot = self.wave_scratch.wave_slots.pop().unwrap();
            let ctx = slot.override_context.as_ref().unwrap_or(gameplay_context);
            let run_result = self.systems[slot.system_idx].invoke_parallel_into(
                &self.world,
                ctx,
                &mut slot.output,
            );
            self.wave_scratch.outputs[slot.system_idx] = slot.output;
            self.finalize_parallel_outcome(slot.system_idx, run_result, next_commit_idx);
            return Ok(());
        }

        wave_stats.parallel_waves_run += 1;
        wave_stats.systems_run_in_parallel += self.wave_scratch.wave_slots.len();

        let world_ref = &self.world;
        let systems_ref = &self.systems;
        parallel::for_each_chunk_mut(&mut self.wave_scratch.wave_slots, 1, |_, slot_chunk| {
            for slot in slot_chunk.iter_mut() {
                let ctx = slot.override_context.as_ref().unwrap_or(gameplay_context);
                slot.result = systems_ref[slot.system_idx].invoke_parallel_into(
                    world_ref,
                    ctx,
                    &mut slot.output,
                );
            }
        });

        let count = self.wave_scratch.wave_slots.len();
        for i in 0..count {
            let system_idx = self.wave_scratch.wave_slots[i].system_idx;
            let run_result = std::mem::replace(&mut self.wave_scratch.wave_slots[i].result, Ok(()));
            self.wave_scratch.outputs[system_idx] =
                std::mem::take(&mut self.wave_scratch.wave_slots[i].output);
            self.finalize_parallel_outcome(system_idx, run_result, next_commit_idx);
        }
        self.wave_scratch.wave_slots.clear();
        Ok(())
    }

    fn execute_parallel_system_batch(
        &mut self,
        range: std::ops::Range<usize>,
        gameplay_admitted: bool,
        domain_before: &[(String, u64)],
        gameplay_context: &TickContext,
        trace: &mut Option<&mut Vec<SystemTrace>>,
        wave_stats: &mut system_access::ParallelWaveStats,
    ) -> Result<(), String> {
        self.wave_scratch.ensure_outputs(self.systems.len());
        self.wave_scratch.wave_slots.clear();
        for system_idx in range {
            let system = &self.systems[system_idx];
            if (system.descriptor.input_context.is_some()
                || system.descriptor.processing.is_some()
                || system.descriptor.owner.is_some())
                && let Err(error) = processing::validate_system(&self.world, &system.descriptor)
            {
                self.wave_scratch.clear_pending_and_slots();
                self.fault = Some(error.clone());
                return Err(error);
            }
            if let Some(context) = processing::sample(
                &system.descriptor,
                &self.world,
                gameplay_admitted,
                domain_before,
                gameplay_context,
            ) {
                let override_context = match context {
                    std::borrow::Cow::Borrowed(_) => None,
                    std::borrow::Cow::Owned(ctx) => Some(ctx),
                };
                let output = std::mem::take(&mut self.wave_scratch.outputs[system_idx]);
                self.wave_scratch.wave_slots.push(ParallelDispatchSlot {
                    system_idx,
                    override_context,
                    result: Ok(()),
                    output,
                });
            }
        }
        if self.wave_scratch.wave_slots.is_empty() {
            return Ok(());
        }
        if self.wave_scratch.wave_slots.len() < 2 {
            let mut slot = self.wave_scratch.wave_slots.pop().unwrap();
            let ctx = slot.override_context.as_ref().unwrap_or(gameplay_context);
            if trace.is_some() {
                self.world.trace_events = Some(Vec::new());
                self.world.trace_events_dropped = 0;
            }
            let result = self.systems[slot.system_idx].invoke_with_output(
                &mut self.world,
                ctx,
                &mut slot.output,
            );
            let tick = ctx.tick;
            self.wave_scratch.outputs[slot.system_idx] = slot.output;
            let system = &self.systems[slot.system_idx];
            if let Some(trace) = trace {
                trace.push(SystemTrace {
                    system: system.descriptor.name.clone(),
                    tick,
                    events: self.world.trace_events.take().unwrap_or_default(),
                    events_dropped: self.world.trace_events_dropped,
                    declared_reads: system.descriptor.reads.clone(),
                    declared_writes: system.descriptor.writes.clone(),
                    fault: result.as_ref().err().cloned(),
                    watched: None,
                });
            }
            if let Err(error) = result {
                self.fault = Some(format!("{}: {error}", system.descriptor.name));
                return Err(self.fault.clone().unwrap());
            }
            return Ok(());
        }

        wave_stats.parallel_waves_run += 1;
        wave_stats.systems_run_in_parallel += self.wave_scratch.wave_slots.len();

        let world_ref = &self.world;
        let systems_ref = &self.systems;
        parallel::for_each_chunk_mut(&mut self.wave_scratch.wave_slots, 1, |_, slot_chunk| {
            for slot in slot_chunk.iter_mut() {
                let ctx = slot.override_context.as_ref().unwrap_or(gameplay_context);
                slot.result = systems_ref[slot.system_idx].invoke_parallel_into(
                    world_ref,
                    ctx,
                    &mut slot.output,
                );
            }
        });

        let count = self.wave_scratch.wave_slots.len();
        let mut first_fault: Option<String> = None;
        for i in 0..count {
            let system_idx = self.wave_scratch.wave_slots[i].system_idx;
            let tick = self.wave_scratch.wave_slots[i]
                .override_context
                .as_ref()
                .unwrap_or(gameplay_context)
                .tick;
            let run_result = std::mem::replace(&mut self.wave_scratch.wave_slots[i].result, Ok(()));
            self.wave_scratch.outputs[system_idx] =
                std::mem::take(&mut self.wave_scratch.wave_slots[i].output);
            if first_fault.is_some() {
                self.wave_scratch.outputs[system_idx].clear_and_cap();
                continue;
            }
            if trace.is_some() {
                self.world.trace_events = Some(Vec::new());
                self.world.trace_events_dropped = 0;
            }
            let final_result = match run_result {
                Ok(()) => self.wave_scratch.outputs[system_idx].apply_all_in_place(&mut self.world),
                Err(error) => Err(error),
            };
            self.wave_scratch.outputs[system_idx].clear_and_cap();
            let system = &self.systems[system_idx];
            if let Some(trace) = trace {
                trace.push(SystemTrace {
                    system: system.descriptor.name.clone(),
                    tick,
                    events: self.world.trace_events.take().unwrap_or_default(),
                    events_dropped: self.world.trace_events_dropped,
                    declared_reads: system.descriptor.reads.clone(),
                    declared_writes: system.descriptor.writes.clone(),
                    fault: final_result.as_ref().err().cloned(),
                    watched: None,
                });
            }
            if let Err(error) = final_result {
                let msg = format!("{}: {error}", system.descriptor.name);
                self.fault = Some(msg.clone());
                first_fault = Some(msg);
            }
        }
        self.wave_scratch.wave_slots.clear();
        if let Some(error) = first_fault {
            return Err(error);
        }
        Ok(())
    }

    /// Choose the release validation policy. Host configuration: never catalog
    /// identity, never checkpointed, inherited by every engine built from this one.
    /// `Full` is the default; only a release host sets `ValidationPolicy::for_build()`.
    pub fn set_validation_policy(&mut self, policy: ValidationPolicy) -> Result<(), String> {
        policy.check()?;
        self.validation.set_policy(policy, &self.world);
        Ok(())
    }
    pub fn validation_policy(&self) -> ValidationPolicy {
        self.validation.policy()
    }
    /// The schedule so far: policy, last Full tick, Full and partial step counts, step
    /// calls since the last Full step and why the last Full validation ran.
    pub fn validation_receipt(&self) -> ValidationReceipt {
        self.validation.receipt()
    }
    /// Complete-world validation now (F7), before a host writes a save. Unlike
    /// `checkpoint`, a failure quarantines the session exactly as a faulting step does.
    pub fn validate_full(&mut self) -> Result<ValidationReceipt, String> {
        if let Some(fault) = &self.fault {
            return Err(format!("Session is faulted: {fault}"));
        }
        let validated = (|| -> Result<(), String> {
            self.world.invalidate_validation_cache();
            self.restore_validator_stamps.fill(None);
            self.world.validate()?;
            for validate in &self.restore_validators {
                validate(&self.world)?;
            }
            Ok(())
        })();
        if let Err(error) = validated {
            self.fault = Some(error.clone());
            return Err(error);
        }
        self.validation.explicit(self.world.tick);
        Ok(self.validation.receipt())
    }
    /// What the latest component-local pass checked (O1 measurements). Diagnostics only.
    #[doc(hidden)]
    pub fn last_component_check(&self) -> &ComponentCheck {
        &self.component_check
    }
    pub fn advance(&mut self, ticks: u32, mut input: InputState) -> Result<(), String> {
        if ticks > MAX_ADVANCE_TICKS
            || self
                .tick()
                .checked_add(ticks as u64)
                .is_none_or(|t| t > MAX_TICK)
        {
            return Err("Advance exceeds tick limits".into());
        }
        self.validate_input_actions(&input)?;
        if ticks == 0 {
            return Ok(());
        }
        if !self.will_mutate_input_actions(&input) {
            for _ in 0..ticks {
                input = self.step_inner(input, true, StepObservability::default())?;
                input.messages.clear();
            }
        } else {
            for _ in 0..ticks {
                let _ = self.step_inner(input.clone(), true, StepObservability::default())?;
                input.messages.clear();
            }
        }
        Ok(())
    }
    pub fn checkpoint(&self) -> Result<Checkpoint, String> {
        if self.fault.is_some() {
            return Err("Cannot checkpoint a faulted world".into());
        }
        let scene = self.world.validate_and_scene()?;
        for validate in &self.restore_validators {
            validate(&self.world)?;
        }
        let mut cp = Checkpoint {
            format: 1,
            engine: CORE_VERSION.into(),
            catalog_hash: self.fingerprint.clone(),
            scene_revision: self.source_revision.clone(),
            tick: self.tick(),
            seed: self.seed(),
            scene,
            resources: self.world.resource_values()?,
            events: self.world.events.clone(),
            checksum: String::new(),
        };
        cp.checksum = canonical_hash::state::checkpoint_hash(self, &cp.scene, &cp.resources)?;
        Ok(cp)
    }
    pub fn restore(&mut self, cp: Checkpoint) -> Result<(), String> {
        *self = self.restored_candidate(cp)?;
        Ok(())
    }

    /// Admit an independent checkpoint candidate against this immutable source
    /// and catalog. Startup never executes and the current world is untouched on
    /// both success and failure, so hosts may admit device assets before swapping.
    pub fn restored_candidate(&self, cp: Checkpoint) -> Result<Self, String> {
        if cp.format != 1
            || cp.engine != CORE_VERSION
            || cp.catalog_hash != self.fingerprint
            || cp.scene_revision != self.source_revision
            || cp.scene.id != self.source_id
            || cp.scene.label != self.source_label
        {
            return Err("Checkpoint scene or registration/schedule fingerprint mismatch".into());
        }
        if cp.tick > MAX_TICK
            || cp.seed > u32::MAX as u64
            || cp.events.len() > 256
            || cp.checksum != cp.digest()?
        {
            return Err("Invalid checkpoint bounds or checksum".into());
        }
        if cp.resources.keys().ne(self.registry.resources.keys()) {
            return Err("Checkpoint resource catalog mismatch".into());
        }
        let mut candidate = EngineWorld::from_scene(cp.scene, cp.seed, self.registry.clone())?;
        candidate.tick = cp.tick;
        candidate.events = cp.events;
        for (name, value) in cp.resources {
            let b = &self.registry.resources[&name];
            let resource = (b.decode)(&value)?;
            (b.validate)(resource.as_ref())?;
            candidate.replace_resource_by_name(&name, resource);
        }
        // `from_scene` already validated `cp.scene` against the model registry and
        // every resource was validated above; skip redundant full-scene re-validation
        // when all present components use trusted built-in decoders.
        if candidate.all_present_components_trusted_decode() {
            candidate.validate_world_invariants()?;
        } else {
            candidate.validate()?;
        }
        for validate in &self.restore_validators {
            validate(&candidate)?;
        }
        for system in &self.systems {
            processing::validate_system(&candidate, &system.descriptor)?;
        }
        // Every replacement engine keeps the host's presentation mode and rebuilds every row.
        let presentation = self
            .presentation
            .rebuilt(&candidate, FullPresentationReason::Restore)?;
        candidate.presentation_epoch = self.world.presentation_epoch.wrapping_add(1);
        candidate.presentation_reset_epoch = self.world.presentation_reset_epoch.wrapping_add(1);
        // Every replacement engine (restore, saves, edits, pause toggles) keeps the
        // host's policy and watermarks; only the schedule state restarts here.
        let validation = self.validation.inherit(&candidate);
        let last_change_tick_check = candidate.ecs.read_change_tick().get();
        let restore_validator_stamps = vec![None; self.restore_validators.len()];
        Ok(Self {
            world: candidate,
            registry: self.registry.clone(),
            systems: self.systems.clone(),
            tick_schedule: self.tick_schedule.clone(),
            reconcile: self.reconcile.clone(),
            restore_validators: self.restore_validators.clone(),
            restore_validator_gates: self.restore_validator_gates.clone(),
            restore_validator_stamps,
            restore_validator_names: self.restore_validator_names.clone(),
            last_change_tick_check,
            catalog: self.catalog.clone(),
            fingerprint: self.fingerprint.clone(),
            source_revision: self.source_revision.clone(),
            source_id: self.source_id.clone(),
            source_label: self.source_label.clone(),
            presentation,
            fault: None,
            validation,
            component_check: ComponentCheck::default(),
            last_step: LastStepRecord::default(),
            last_tick_dirty: profiling::TickDirtyStats::default(),
            tick_timing_ring: profiling::TickTimingRing::new(),
            parallel_systems: self.parallel_systems,
            last_wave_stats: system_access::ParallelWaveStats::default(),
            wave_scratch: ParallelWaveScratch::default(),
            domain_before_scratch: Vec::new(),
            step_flags: self.step_flags,
        })
    }
    /// The authoritative digest from `snapshot()`, without projecting render entities.
    /// Reads the same wire-checked scene and resources, including fallible codecs.
    pub fn state_hash(&self) -> Result<String, String> {
        canonical_hash::state::hash(self)
    }

    /// Full uncached reference digest for parity verification and paired benchmarks.
    /// Always 100% bit-identical to [`Self::state_hash`].
    #[doc(hidden)]
    pub fn state_hash_uncached(&self) -> Result<String, String> {
        canonical_hash::state::hash_uncached(self)
    }

    /// Deterministic, platform-independent O(dirty) Merkle-chunk state digest.
    ///
    /// Covers the exact same canonical simulation state as [`Self::state_hash`] (source
    /// revision, tick, seed, scene metadata, all entities and components in canonical order,
    /// all resources, and all events), but caches an independent SHA-256 digest per 64-entity
    /// chunk and per resource so unchanged chunks are never re-hashed across ticks.
    pub fn fast_state_hash(&self) -> Result<[u8; 32], String> {
        canonical_hash::state::fast_hash(self)
    }

    /// Lowercase hexadecimal representation of [`Self::fast_state_hash`].
    pub fn fast_state_hash_hex(&self) -> Result<String, String> {
        canonical_hash::state::fast_hash_hex(self)
    }

    /// Full uncached Merkle-chunk reference digest for parity verification and benchmarks.
    /// Always 100% bit-identical to [`Self::fast_state_hash`].
    #[doc(hidden)]
    pub fn fast_state_hash_uncached(&self) -> Result<[u8; 32], String> {
        canonical_hash::state::fast_hash_uncached(self)
    }

    fn hash_snapshot_state(
        &self,
        scene: &Scene,
        resources: &BTreeMap<String, Value>,
    ) -> Result<String, String> {
        hash(&(
            &self.source_revision,
            self.tick(),
            self.seed(),
            scene,
            resources,
            self.world.events(),
        ))
    }

    /// Does not validate (O3): a snapshot reads whatever the latest step left. Under
    /// `ValidationPolicy::Periodic` that world passed only the component-local checks
    /// unless `validation_receipt().skipped_since_full` is 0.
    pub fn snapshot(&self) -> Result<Snapshot, String> {
        let scene = self.world.scene()?;
        let resources = self.world.resource_values()?;
        let events = self.world.events.clone();
        let state_hash = self.hash_snapshot_state(&scene, &resources)?;
        Ok(Snapshot {
            tick: self.tick(),
            seed: self.seed(),
            scene_revision: self.source_revision.clone(),
            state_hash,
            scene,
            resources,
            entities: self.presentation(),
            events,
            fault: self.fault.clone(),
        })
    }
}

#[derive(Default)]
struct StepObservability<'t, 'p, 'q, 'w, 'c, 'm, 'n> {
    trace: Option<&'t mut Vec<SystemTrace>>,
    profiler: Option<&'p mut profiling::TickProfiler<'q>>,
    watch: Option<&'w SystemWatchConfig>,
    causal: Option<&'c mut causal_trace::CausalStepCollector>,
    timer: Option<&'m mut profiling::LightweightTickTimer<'n>>,
}

struct SerialTickObservability<'a, 't, 'p, 'q, 'c> {
    trace: &'a mut Option<&'t mut Vec<SystemTrace>>,
    profiler: &'a mut Option<&'p mut profiling::TickProfiler<'q>>,
    watch: Option<&'a SystemWatchConfig>,
    watch_budget: &'a mut Option<system_watch::TraceBudget>,
    causal: &'a mut Option<&'c mut causal_trace::CausalStepCollector>,
}
