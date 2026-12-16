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
        self.structural.clear();
        self.structural
            .extend(world.structural_changes().map(str::to_owned));
        self.touched_resource_indices.clear();
        if !world_swapped {
            let mut touched_iter = world.touched_resources().peekable();
            for (idx, name) in world.registry.resources.keys().enumerate() {
                if touched_iter.peek() == Some(&name.as_str()) {
                    self.touched_resource_indices.push(idx);
                    touched_iter.next();
                }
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
            world.entities.keys().cloned().collect()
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
                    out.push(id.clone());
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

pub struct Engine {
    pub(crate) world: EngineWorld,
    pub(crate) registry: Arc<Registry>,
    pub(crate) systems: Vec<RegisteredSystem>,
    pub(crate) reconcile: Vec<RegisteredSystem>,
    pub(crate) restore_validators: Vec<WorldValidator>,
    pub(crate) restore_validator_names: Arc<BTreeMap<usize, &'static str>>,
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
    /// Choose how steps maintain `presentation_ref`. Host configuration, never catalog
    /// identity or state, inherited by every engine built from this one. `DirtyRows` (the
    /// default) and `PerTick` publish identical bytes; `PerTick` is the pre-CONT-5 full
    /// rebuild, kept as a reference and kill switch.
    pub fn set_presentation_mode(&mut self, mode: PresentationMode) {
        self.presentation.set_mode(mode);
    }
    pub fn presentation_mode(&self) -> PresentationMode {
        self.presentation.mode()
    }
    /// Rows, dirty rows of the latest step, full passes and the latest full pass's reason.
    /// Deterministic summary of mutations recorded during the latest completed `step()`.
    /// Computed lazily on read with zero overhead when never queried.
    pub fn last_step_delta(&self) -> StepDelta {
        self.last_step.materialize(&self.world)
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
            candidate_world.resources.insert(name.clone(), resource);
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
        Ok(Self {
            world: candidate_world,
            registry: self.registry.clone(),
            systems: self.systems.clone(),
            reconcile: self.reconcile.clone(),
            restore_validators: self.restore_validators.clone(),
            restore_validator_names: self.restore_validator_names.clone(),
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
        let previous: BTreeMap<_, _> = decoded
            .into_iter()
            .map(|(name, value)| {
                let old = self
                    .world
                    .resources
                    .insert(name.clone(), value)
                    .expect("Replacement resource was registered and initialized");
                (name, old)
            })
            .collect();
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
                for name in previous.keys() {
                    self.world.record_resource_change(name);
                }
                // A valid replacement can rewind journal history or change live
                // incarnations without a component mutation. External derived
                // observations must establish a new baseline after publication.
                if previous.contains_key(change_tracking::CHANGE_TRACKING)
                    || previous.contains_key(ENTITY_LIFECYCLE)
                {
                    self.world.mark_presentation_discontinuity();
                }
                self.presentation = presentation;
                self.validation
                    .reset(&self.world, ForcedValidation::Restore);
                Ok(())
            }
            Err(error) => {
                self.world.resources.extend(previous);
                Err(error)
            }
        }
    }
    pub fn step(&mut self, input: InputState) -> Result<(), String> {
        self.step_inner(input, None, None, None)
    }
    /// Run the same simulation schedule while collecting bounded event provenance.
    /// Observation does not change state hashes. On failure the trace includes the failing system.
    pub fn step_traced(&mut self, input: InputState) -> (Result<(), String>, Vec<SystemTrace>) {
        let mut trace = Vec::new();
        let result = self.step_inner(input, Some(&mut trace), None, None);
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
        let result = self.step_inner(input, Some(&mut trace), None, Some(config));
        (result, trace)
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
        let result = self.step_inner(input, None, Some(&mut profiler), None);
        let report = profiler.finish(self.tick(), &result);
        (result, report)
    }
    fn step_inner(
        &mut self,
        mut input: InputState,
        mut trace: Option<&mut Vec<SystemTrace>>,
        mut profiler: Option<&mut profiling::TickProfiler<'_>>,
        watch: Option<&SystemWatchConfig>,
    ) -> Result<(), String> {
        let mut watch_budget = watch.map(system_watch::TraceBudget::new);
        profiling::observe_phase(&mut profiler, "input_admission", || {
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
            host_channels::check_admission(&self.registry.host_channels, &input)?;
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
        let host_message = self.validation.is_periodic() && !input.messages.is_empty() && {
            let channels = self.host_channels();
            input
                .messages
                .iter()
                .any(|message| channels.contains(&message.channel.as_str()))
        };
        let gameplay_admitted = self
            .admit_player_input(&mut input)
            .inspect_err(|error| self.fault = Some(error.clone()))?;
        host_channels::partition_and_dispatch(
            &mut self.world,
            &self.registry.host_channels,
            &mut input,
            gameplay_admitted,
        )
        .inspect_err(|error| self.fault = Some(error.clone()))?;
        scopes::expire(&mut self.world);
        value_modifiers::expire(&mut self.world);
        let domain_before = time::clock_samples(&self.world);
        if gameplay_admitted
            && self
                .world
                .resource::<deferred_commands::DeferredCommands>()
                .is_some()
        {
            profiling::observe_phase(&mut profiler, "deferred_commands", || {
                deferred_commands::flush(&mut self.world)
            })
            .inspect_err(|error| self.fault = Some(error.clone()))?;
        }
        // Deferred destruction must close action lifetimes before any job,
        // subscription or independent timer can publish at this boundary.
        scopes::expire(&mut self.world);
        value_modifiers::expire(&mut self.world);
        reservations::advance(&mut self.world);
        if gameplay_admitted && jobs::execution_enabled(&self.registry) {
            profiling::observe_phase(&mut profiler, "runtime_jobs", || {
                jobs::advance(&mut self.world)
            })
            .inspect_err(|error| self.fault = Some(error.clone()))?;
        }
        for boundary in &self.registry.message_boundaries {
            boundary(&mut self.world).inspect_err(|error| self.fault = Some(error.clone()))?;
        }
        if self.world.resource::<time::TimeState>().is_some() {
            profiling::observe_phase(&mut profiler, "time_domains", || {
                time::advance(&mut self.world, !gameplay_admitted)
            })
            .inspect_err(|error| self.fault = Some(error.clone()))?;
        }
        input_contexts::advance(&mut self.world, &mut input, gameplay_admitted)
            .inspect_err(|error| self.fault = Some(error.clone()))?;
        let gameplay_context = TickContext {
            tick: self.world.tick(),
            dt: 1. / TICK_HZ as f32,
            input,
        };
        for system in &self.systems {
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
                &domain_before,
                &gameplay_context,
            ) else {
                continue;
            };
            let sampling = watch_budget.as_ref().is_none_or(|budget| budget.sampling());
            if trace.is_some() && sampling {
                self.world.trace_events = Some(Vec::new());
                self.world.trace_events_dropped = 0;
            }
            let before = watch
                .filter(|_| sampling)
                .map(|config| system_watch::sample(&self.world, config));
            let result = profiling::observe_system(&mut profiler, &system.descriptor.name, || {
                system.invoke(&mut self.world, &context)
            });
            if let Some(trace) = &mut trace {
                let watched = before.map(|before| {
                    system_watch::differences(
                        before,
                        system_watch::sample(&self.world, watch.unwrap()),
                    )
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
                if let Some(budget) = &mut watch_budget {
                    budget.push(trace, record);
                } else {
                    trace.push(record);
                }
            }
            if let Err(error) = result {
                self.fault = Some(format!("{}: {error}", system.descriptor.name));
                return Err(self.fault.clone().unwrap());
            }
        }
        if gameplay_admitted {
            self.world
                .record_previous_actions(&gameplay_context.input.actions);
        }
        // Validation policy (docs/validation-policy.md): complete-world validation at
        // every forced point, component-local checks of this step's writes otherwise.
        self.validation.read_marks_into_scratch(&self.world);
        let tick_after = self.world.tick + u64::from(gameplay_admitted);
        let periodic = self.validation.is_periodic();
        let full =
            self.validation
                .decide_from_scratch(self.world.tick, gameplay_admitted, host_message);
        let full = full.map(|reason| self.validation.begin_full(reason, tick_after));
        let mut projection = None;
        if full.is_some() {
            if periodic {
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
            let restored = self.world.restore_projection.with_scene(projection, || {
                profiling::observe_restore_validation(
                    &mut profiler,
                    &self.restore_validators,
                    &self.restore_validator_names,
                    &self.world,
                )
            });
            if let Err(error) = restored {
                self.fault = Some(error.clone());
                return Err(error);
            }
            // Clamp old bevy change ticks so a wrap can never hide a change.
            self.world.ecs.check_change_ticks();
        } else {
            profiling::skip_phase(&mut profiler, "restore_validation");
        }
        self.validation.finish_step();
        // Dirty rows (CONT-5): recompute the rows this step can have changed, commit only
        // when every row and modifier succeeded, so a fault keeps the last good list.
        let (world, presentation) = (&mut self.world, &mut self.presentation);
        profiling::observe_phase(&mut profiler, "presentation", || presentation.step(world))
            .inspect_err(|e| self.fault = Some(e.clone()))?;
        let step_end = self.world.ecs.read_change_tick();
        let step_boundary = bevy_ecs::change_detection::Tick::new(step_end.get().wrapping_sub(1));
        let event_count = (self.world.events_emitted - events_before) as usize;
        self.last_step.record(
            &self.world,
            step_boundary,
            step_end,
            self.world.world_swapped(),
            event_count,
        );
        self.world.finish_tick_dirty();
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
        for _ in 0..ticks {
            self.step(input.clone())?;
            input.messages.clear();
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
            candidate.resources.insert(name, resource);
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
        Ok(Self {
            world: candidate,
            registry: self.registry.clone(),
            systems: self.systems.clone(),
            reconcile: self.reconcile.clone(),
            restore_validators: self.restore_validators.clone(),
            restore_validator_names: self.restore_validator_names.clone(),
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
        })
    }
    /// The authoritative digest from `snapshot()`, without projecting render entities.
    /// Reads the same wire-checked scene and resources, including fallible codecs.
    pub fn state_hash(&self) -> Result<String, String> {
        canonical_hash::state::hash(self)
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
