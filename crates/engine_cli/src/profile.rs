//! Read-only monotonic elapsed observations around the normal scenario path.
//!
//! The unprofiled reference, warmups and measured runs start from the same pinned
//! source. Only final authoritative snapshots are compared; clocks and report
//! allocations remain outside the engine. This is not a GPU or wall-time budget
//! supervisor: trusted game callbacks can still block the calling process.
mod source;
pub use source::ScenarioSource;

use crate::scenario::{
    PreparedScenario, ScenarioMode, ScenarioRequest, ScenarioRuntime, activate_session,
    session_fault,
};
use crate::{CliError, project::Project};
use engine_core::{
    Engine, ForcedValidation, InputState, PresentationMode, ProfileOptions, TickProfile,
    ValidationPolicy,
};
use engine_runtime::profile_stats::{Statistics, statistics};
use engine_runtime::session::WorldSession;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::time::Instant;

pub const MAX_TICKS: u32 = 10_000;
pub const MAX_TOTAL_TICKS: u32 = 30_000;
pub const MAX_SAMPLES: usize = 128;
pub const MAX_SERIES: usize = 256;
pub const MAX_TIMING_VALUES: usize = 1_000_000;
pub const MAX_REPORT_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileRequest<S = ScenarioRequest> {
    pub scenario: S,
    #[serde(default = "default_runs")]
    pub runs: u32,
    #[serde(default = "default_warmup")]
    pub warmup_runs: u32,
    #[serde(default = "default_samples")]
    pub max_samples: usize,
    /// Include nested samples for restore validators actually reached by measured ticks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restore_validators: bool,
    /// Time the stages reached inside each complete world validation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub world_validation_stages: bool,
    /// Validation policy of the measured runs (`docs/validation-policy.md`): `"full"`
    /// (default; omitted from the request digest) or `{"periodic": N}`, N in 1..=600.
    /// The unprofiled reference and warmups always run Full, so `exact_snapshot_replay`
    /// also compares the measured policy against Full.
    #[serde(default, skip_serializing_if = "is_full")]
    pub validation: ValidationPolicy,
    /// Presentation maintenance of the measured runs (CONT-5 evidence): `"dirty_rows"`
    /// (default; omitted from the request digest) or `"per_tick"`, the full rebuild, so one
    /// session isolates dirty rows. Both publish identical bytes; the unprofiled reference
    /// and warmups use the default, so `exact_snapshot_replay` also compares the two.
    #[serde(default, skip_serializing_if = "is_dirty_rows")]
    pub presentation: PresentationMode,
}
fn is_full(policy: &ValidationPolicy) -> bool {
    *policy == ValidationPolicy::Full
}
fn is_dirty_rows(mode: &PresentationMode) -> bool {
    *mode == PresentationMode::DirtyRows
}
fn default_runs() -> u32 {
    3
}
fn default_warmup() -> u32 {
    1
}
fn default_samples() -> usize {
    16
}

impl ProfileRequest {
    pub fn validate(&self) -> Result<(), CliError> {
        crate::scenario::validate_request(&self.scenario)?;
        if !self.scenario.ui_observations.is_empty() {
            return Err(CliError::new(
                "profile_ui_observations",
                "Use scenario/verify for live UI observations; profiling does not execute input-boundary observations",
                json!({}),
            ));
        }
        self.validation.check().map_err(|error| {
            CliError::new(
                "profile_validation",
                error,
                json!({"maximum":engine_core::validation_policy::MAX_VALIDATION_EVERY}),
            )
        })?;
        if self.validation != ValidationPolicy::Full && self.scenario.mode == ScenarioMode::Session
        {
            return Err(CliError::new(
                "profile_validation",
                "World sessions run full validation only; periodic validation profiles a scene",
                json!({}),
            ));
        }
        if self.presentation != PresentationMode::DirtyRows
            && self.scenario.mode == ScenarioMode::Session
        {
            return Err(CliError::new(
                "profile_presentation",
                "World sessions keep the default presentation mode; per_tick profiles a scene",
                json!({}),
            ));
        }
        // Response selection controls scenario transport only; profiling always
        // retains full internal observations and exact reference comparisons.
        if self.scenario.playtest.is_some() {
            return Err(CliError::new(
                "profile_playtest",
                "Use scenario/verify for recorded playtests; profiling requires an ordinary scenario",
                json!({}),
            ));
        }
        if self.scenario.platform.is_some() {
            return Err(CliError::new(
                "profile_platform",
                "Profile the scenario's resolved_request: profiling requires an ordinary scenario",
                json!({}),
            ));
        }
        let executions = self
            .runs
            .checked_add(self.warmup_runs)
            .and_then(|n| n.checked_add(1));
        let total_ticks = executions.and_then(|n| n.checked_mul(self.scenario.ticks));
        if !(1..=10).contains(&self.runs)
            || self.warmup_runs > 3
            || !(1..=MAX_TICKS).contains(&self.scenario.ticks)
            || self.max_samples > MAX_SAMPLES
            || total_ticks.is_none_or(|ticks| ticks > MAX_TOTAL_TICKS)
        {
            return Err(CliError::new(
                "profile_limit",
                "Profile request exceeds the bounded execution or sample limits",
                json!({"limits":limits(),"total_ticks":total_ticks}),
            ));
        }
        let bytes = crate::store::json_byte_len(self)?;
        if bytes as u64 > crate::MAX_DOCUMENT_BYTES {
            return Err(CliError::new(
                "profile_limit",
                "Profile request exceeds the document byte limit",
                json!({"bytes":bytes,"maximum":crate::MAX_DOCUMENT_BYTES}),
            ));
        }
        Ok(())
    }
}

pub fn limits() -> Value {
    json!({
        "max_ticks_per_run": MAX_TICKS,
        "max_total_ticks_including_reference_and_warmups": MAX_TOTAL_TICKS,
        "max_runs": 10,
        "max_warmup_runs": 3,
        "max_samples": MAX_SAMPLES,
        "max_series": MAX_SERIES,
        "max_timing_values": MAX_TIMING_VALUES,
        "max_report_bytes": MAX_REPORT_BYTES,
    })
}

pub fn request_schema() -> Value {
    let mut scenario = crate::scenario::request_schema();
    scenario["properties"]["ticks"]["minimum"] = json!(1);
    scenario["properties"]["ticks"]["maximum"] = json!(MAX_TICKS);
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["scenario"],
        "properties": {
            "scenario": {"oneOf": [scenario, {"type":"string","pattern":"\\.scenario\\.json$","description":"Project-relative authored scenario file. The report pins the exact source revision."}]},
            "runs": {"type":"integer","minimum":1,"maximum":10,"default":default_runs()},
            "warmup_runs": {"type":"integer","minimum":0,"maximum":3,"default":default_warmup()},
            "max_samples": {"type":"integer","minimum":0,"maximum":MAX_SAMPLES,"default":default_samples()},
            "world_validation_stages": {"type":"boolean","default":false,"description":"Time the invariants, projection, model and resource stages reached during full world validation."},
            "restore_validators": {"type":"boolean","default":false,"description":"Time each attempted complete-world invariant within the restore validation phase."},
            "validation": {
                "description": "Validation policy of the measured runs; the reference and warmups run full. Periodic requires a scene scenario.",
                "default": "full",
                "oneOf": [
                    {"const": "full"},
                    {"type":"object","additionalProperties":false,"required":["periodic"],
                     "properties":{"periodic":{"type":"integer","minimum":1,"maximum":engine_core::validation_policy::MAX_VALIDATION_EVERY}}},
                ],
            },
            "presentation": {
                "description": "Presentation maintenance of the measured runs; the reference and warmups use dirty_rows. per_tick requires a scene scenario.",
                "default": "dirty_rows",
                "enum": ["dirty_rows", "per_tick"],
            },
        },
        "description": "Read-only native elapsed-time profile (including preemption and callback blocking). All runs plus one unprofiled reference must total at most 30000 ticks. Requires a fresh selected application build; never rebuilds or selects.",
    })
}

#[derive(Default)]
struct Measurements {
    series: BTreeMap<String, Vec<f64>>,
    values: usize,
    slow_ticks: Vec<SlowTick>,
    clock_valid: bool,
    transition_events: TransitionEvents,
}

/// Counts cover measured executions only. Event timings exclude idle steps;
/// failures remain samples so latency reports cannot select only successes.
#[derive(Default, Serialize)]
struct TransitionEvents {
    prepare: EventCounts,
    activation: EventCounts,
}

#[derive(Default, Serialize)]
struct EventCounts {
    attempted: usize,
    succeeded: usize,
    failed: usize,
}

impl EventCounts {
    fn record(&mut self, succeeded: bool) {
        self.attempted += 1;
        if succeeded {
            self.succeeded += 1;
        } else {
            self.failed += 1;
        }
    }
}

/// Presentation work of the measured scene steps (additive `presentation` report).
#[derive(Default)]
struct PresentationStats {
    rows: usize,
    dirty_rows: Vec<f64>,
    full_pass_steps: u64,
    reasons: BTreeMap<String, u64>,
}

impl PresentationStats {
    fn observe(&mut self, full_passes_before: u64, engine: &Engine) {
        let receipt = engine.presentation_receipt();
        self.rows = self.rows.max(receipt.rows);
        self.dirty_rows.push(receipt.dirty_rows_last_step as f64);
        if receipt.full_passes > full_passes_before {
            self.full_pass_steps += 1;
            let reason = match receipt.last_full_reason {
                Some(engine_core::FullPresentationReason::Modifier(name)) => {
                    format!("modifier:{name}")
                }
                other => serde_json::to_value(other)
                    .ok()
                    .and_then(|value| value["kind"].as_str().map(str::to_owned))
                    .unwrap_or_default(),
            };
            *self.reasons.entry(reason).or_default() += 1;
        }
    }
    fn report(&mut self, mode: PresentationMode) -> Value {
        let steps = self.dirty_rows.len();
        let mean = if steps == 0 {
            0.
        } else {
            self.dirty_rows.iter().sum::<f64>() / steps as f64
        };
        json!({
            "mode": mode,
            "scope": "measured_runs",
            "reference_and_warmups": PresentationMode::DirtyRows,
            "rows": self.rows,
            "mean_dirty_rows_per_step": mean,
            "dirty_rows": statistics(&mut self.dirty_rows),
            "full_pass_steps": self.full_pass_steps,
            "full_pass_reasons": self.reasons,
        })
    }
}

/// Which validation ran on the measured scene steps (additive `validation_policy` report).
#[derive(Default)]
struct ValidationStats {
    full_steps: u64,
    partial_steps: u64,
    reasons: BTreeMap<String, u64>,
    changed_components: Vec<f64>,
    component_values: usize,
    resource_runs: BTreeMap<String, u64>,
    swap_steps: u64,
    swap_component_validation_ms: Vec<f64>,
}

impl ValidationStats {
    /// Compare the receipt across one measured step (counters are cumulative and survive
    /// candidates, so a mid-step pause toggle still counts once).
    fn observe(&mut self, before: (u64, u64), engine: &Engine, profile: &TickProfile) {
        let receipt = engine.validation_receipt();
        if receipt.full_steps > before.0 {
            self.full_steps += 1;
            let reason = match receipt.last_reason {
                ForcedValidation::Watermark(name) => format!("watermark:{name}"),
                other => serde_json::to_value(other)
                    .ok()
                    .and_then(|value| value.as_str().map(str::to_owned))
                    .unwrap_or_default(),
            };
            *self.reasons.entry(reason).or_default() += 1;
        } else if receipt.partial_steps > before.1 {
            self.partial_steps += 1;
            let check = engine.last_component_check();
            self.changed_components.push(check.components as f64);
            self.component_values = self.component_values.max(check.component_values);
            for name in &check.resources {
                *self.resource_runs.entry(name.clone()).or_default() += 1;
            }
            if check.world_swapped {
                self.swap_steps += 1;
                self.swap_component_validation_ms.extend(
                    profile
                        .phases
                        .iter()
                        .filter(|phase| phase.name == "component_validation")
                        .map(|phase| phase.duration_ms),
                );
            }
        }
    }
    fn report(&mut self, policy: ValidationPolicy) -> Value {
        let steps = self.full_steps + self.partial_steps;
        json!({
            "policy": policy,
            "scope": "measured_runs",
            "reference_and_warmups": ValidationPolicy::Full,
            "full_steps": self.full_steps,
            "partial_steps": self.partial_steps,
            "full_step_share": if steps == 0 { 0. } else { self.full_steps as f64 / steps as f64 },
            "reasons": self.reasons,
            "component_local": {
                "changed_components": statistics(&mut self.changed_components),
                "component_values": self.component_values,
                "resource_validator_runs": self.resource_runs,
                "world_swap_steps": self.swap_steps,
                "world_swap_component_validation_ms": statistics(&mut self.swap_component_validation_ms),
            },
            "notes": "Steps that did not run full validation ran component-local checks of the values written since the previous step boundary. snapshot() does not validate: the reference snapshot and state_hash read the world the last step left.",
        })
    }
}

#[derive(Clone, Copy)]
struct SampleLocation {
    run: u32,
    input_index: u32,
    max_samples: usize,
    options: ProfileOptions,
}
#[derive(Serialize)]
struct SlowTick {
    run: u32,
    input_index: u32,
    scene_id: Option<String>,
    tick_before: u64,
    tick_after: u64,
    session_tick: Option<u64>,
    duration_ms: f64,
    failed_phase: Option<String>,
}
impl Measurements {
    fn new() -> Self {
        Self {
            clock_valid: true,
            ..Self::default()
        }
    }
    fn add(&mut self, name: String, duration: f64) -> Result<(), CliError> {
        if !duration.is_finite() || duration < 0. {
            self.clock_valid = false;
            return Ok(());
        }
        if self.values >= MAX_TIMING_VALUES
            || (!self.series.contains_key(&name) && self.series.len() >= MAX_SERIES)
        {
            return Err(CliError::new(
                "profile_limit",
                "Measured timing data exceeds the bounded report workspace",
                limits(),
            ));
        }
        self.values += 1;
        self.series.entry(name).or_default().push(duration);
        Ok(())
    }
    fn tick(
        &mut self,
        tick: &TickProfile,
        run: u32,
        input_index: u32,
        scene_id: Option<String>,
        session_tick: Option<u64>,
        max_samples: usize,
    ) -> Result<(), CliError> {
        self.clock_valid &= tick.clock_valid;
        self.add("tick.total".into(), tick.total_ms)?;
        for phase in &tick.phases {
            self.add(format!("phase.{}", phase.name), phase.duration_ms)?;
        }
        for stage in &tick.world_validation_stages {
            self.add(
                format!("world_validation.{}", stage.name),
                stage.duration_ms,
            )?;
        }
        for validator in &tick.restore_validators {
            // A session's scenes can install different validators at the same index.
            let key = match scene_id.as_ref() {
                Some(scene) if validator.name.starts_with('#') => {
                    format!("restore_validator.{scene}.{}", validator.name)
                }
                _ => format!("restore_validator.{}", validator.name),
            };
            self.add(key, validator.duration_ms)?;
        }
        for system in &tick.systems {
            self.add(format!("system.{}", system.name), system.duration_ms)?;
        }
        if max_samples > 0 {
            self.slow_ticks.push(SlowTick {
                run,
                input_index,
                scene_id,
                tick_before: tick.tick_before,
                tick_after: tick.tick_after,
                session_tick,
                duration_ms: tick.total_ms,
                failed_phase: tick.failed_phase.clone(),
            });
            self.slow_ticks
                .sort_by(|a, b| b.duration_ms.total_cmp(&a.duration_ms));
            self.slow_ticks.truncate(max_samples);
        }
        Ok(())
    }
    fn statistics(&mut self) -> BTreeMap<String, Statistics> {
        self.series
            .iter_mut()
            // A series exists only once it has a value, so none is empty.
            .filter_map(|(name, values)| Some((name.clone(), statistics(values)?)))
            .collect()
    }
}

fn elapsed(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}
fn hash<T: Serialize>(value: &T) -> Result<String, CliError> {
    engine_core::canonical_hash(value).map_err(crate::runtime_error)
}

/// Report only bounded assertion evidence. Full snapshots are compared in memory
/// and hashed, never copied into the compact timing response.
fn evidence(result: &Value) -> Result<Value, CliError> {
    let assertions = result["assertions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|assertion| {
            Ok(json!({
                "path": assertion["path"],
                "op": assertion["op"],
                "passed": assertion["passed"],
                "actual_exists": assertion["actual_exists"],
                "actual": bounded_value(&assertion["actual"])?,
                "expected": bounded_value(&assertion["expected"])?,
            }))
        })
        .collect::<Result<Vec<Value>, CliError>>()?;
    let fault_text = serde_json::to_string(&result["fault"]).map_err(crate::serialization_error)?;
    let fault = if fault_text.len() > 4096 {
        json!({"truncated":true,"bytes":fault_text.len(),"digest":hash(&result["fault"])?,"prefix":fault_text.chars().take(1024).collect::<String>()})
    } else {
        result["fault"].clone()
    };
    Ok(
        json!({"passed":result["passed"],"tick":result["tick"],"state_hash":result["state_hash"],"snapshot_digest":hash(&result["snapshot"])?,"fault":fault,"assertions":assertions}),
    )
}

/// Small assertion values remain directly actionable; larger values retain exact
/// digests and byte counts without multiplying snapshot size by assertion count.
fn bounded_value(value: &Value) -> Result<Value, CliError> {
    let bytes = serde_json::to_vec(value)
        .map_err(crate::serialization_error)?
        .len();
    if bytes <= 256 {
        Ok(json!({"value":value,"digest":hash(value)?,"bytes":bytes,"omitted":false}))
    } else {
        Ok(json!({"digest":hash(value)?,"bytes":bytes,"omitted":true}))
    }
}

fn selected_identity(project: &Project) -> Result<Value, CliError> {
    if !crate::toolchain::has_manifest(project.root()) {
        return Ok(json!({"kind":"direct_application"}));
    }
    let status = crate::toolchain::observe_current_build(project.root())?;
    Ok(
        json!({"kind":"project_build","build_id":status["build_id"],"source_hash":status["source_hash"],"profile":status["profile"],"native":status["native"],"web":status["web"]}),
    )
}
fn executable_digest() -> Result<String, CliError> {
    let path = std::env::current_exe()
        .map_err(|error| CliError::new("profile_identity", error.to_string(), json!({})))?;
    let mut file = std::fs::File::open(&path).map_err(|error| CliError::io(&path, error))?;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 65536];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|error| CliError::io(&path, error))?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

// Bound the per-tick detail vector before invoking the active scene. Aggregation
// applies the ordinary shared limits across all scenes, systems and phases.
fn check_validator_series(engine: &Engine, options: ProfileOptions) -> Result<(), CliError> {
    if options.restore_validators && engine.restore_validator_count() > MAX_SERIES {
        return Err(CliError::new(
            "profile_limit",
            "Restore validator details exceed the series limit",
            limits(),
        ));
    }
    Ok(())
}

/// Observe the existing session step and shared scenario activation rule. The
/// epoch advances on preparation success or failure, but not on unrelated tick
/// faults. This identifies events even when a clock reports zero duration.
fn measure_session_step(
    session: &mut WorldSession,
    input: InputState,
    location: SampleLocation,
    clock: &mut dyn FnMut() -> f64,
    measurements: &mut Measurements,
) -> Result<Result<(), Value>, CliError> {
    let epoch_before = session.status().epoch;
    check_validator_series(session.active().engine(), location.options)?;
    let (result, profile) = session.step_profiled_with_options(input, clock, location.options);
    let status_after = session.status();
    measurements.clock_valid &= profile.clock_valid;
    measurements.add("session.step_total".into(), profile.total_ms)?;
    measurements.add("session.admission".into(), profile.admission_ms)?;
    measurements.add("session.context".into(), profile.context_ms)?;
    // Preserve the original per-step series, including zero/no-op samples.
    measurements.add(
        "session.transition_prepare".into(),
        profile.transition_prepare_ms,
    )?;
    if status_after.epoch != epoch_before {
        measurements
            .transition_events
            .prepare
            .record(result.is_ok());
        measurements.add(
            "session.transition_prepare_event".into(),
            profile.transition_prepare_ms,
        )?;
    }
    if let Some(tick) = &profile.tick {
        measurements.tick(
            tick,
            location.run,
            location.input_index,
            Some(profile.scene_id),
            Some(profile.session_before),
            location.max_samples,
        )?;
    }
    match result.map_err(session_fault) {
        Err(error) => Ok(Err(error)),
        Ok(()) => {
            let activation_requested = status_after.pending.is_some();
            let start = Instant::now();
            let activated = activate_session(session);
            let duration_ms = elapsed(start);
            // Activation is outside Engine::step, not part of the requesting
            // system. Its event sample uses the same observation as the legacy
            // per-step series, without a second call or a second timer.
            measurements.add("session.activation".into(), duration_ms)?;
            if activation_requested {
                measurements
                    .transition_events
                    .activation
                    .record(activated.is_ok());
                measurements.add("session.activation_event".into(), duration_ms)?;
            }
            Ok(activated)
        }
    }
}

/// Run one fresh measured execution. ScenarioRun remains responsible for fault
/// admission and final assertions, so profiling cannot change scenario semantics.
fn measure_run(
    prepared: &PreparedScenario,
    run_index: u32,
    request: &ProfileRequest,
    measurements: &mut Measurements,
    validation: &mut ValidationStats,
    presentation: &mut PresentationStats,
) -> Result<Value, CliError> {
    let initialization = Instant::now();
    let mut run = prepared.start()?;
    let options = ProfileOptions {
        restore_validators: request.restore_validators,
        world_validation_stages: request.world_validation_stages,
    };
    if let ScenarioRuntime::Scene(simulation) = &mut run.runtime {
        check_validator_series(simulation.engine(), options)?;
        simulation
            .engine_mut()
            .set_validation_policy(request.validation)
            .map_err(crate::runtime_error)?;
        simulation
            .engine_mut()
            .set_presentation_mode(request.presentation);
    }
    measurements.add(
        "outside_tick.initialization".into(),
        elapsed(initialization),
    )?;
    let clock_start = Instant::now();
    let mut clock = || elapsed(clock_start);
    for input_index in 0..prepared.request.ticks as usize {
        let mapping = Instant::now();
        let input = run.runtime.input_at(&prepared.request, input_index)?;
        measurements.add("outside_tick.input_mapping".into(), elapsed(mapping))?;
        let location = SampleLocation {
            run: run_index,
            input_index: input_index as u32,
            max_samples: request.max_samples,
            options,
        };
        let result = match &mut run.runtime {
            ScenarioRuntime::Scene(simulation) => {
                let receipt = simulation.engine().validation_receipt();
                let full_passes = simulation.engine().presentation_receipt().full_passes;
                let (result, profile) = simulation
                    .engine_mut()
                    .step_profiled_with_options(input, &mut clock, options);
                validation.observe(
                    (receipt.full_steps, receipt.partial_steps),
                    simulation.engine(),
                    &profile,
                );
                if result.is_ok() {
                    presentation.observe(full_passes, simulation.engine());
                }
                measurements.tick(
                    &profile,
                    location.run,
                    location.input_index,
                    None,
                    None,
                    location.max_samples,
                )?;
                result.map_err(Value::String)
            }
            ScenarioRuntime::Session(session) => {
                measure_session_step(session, input, location, &mut clock, measurements)?
            }
        };
        let admission = Instant::now();
        let result = result.and_then(|()| run.admit_pages());
        measurements.add("outside_tick.source_pages".into(), elapsed(admission))?;
        if !run.accept_step(result) {
            break;
        }
    }
    let observation = Instant::now();
    let result = run.finish(&prepared.request)?;
    measurements.add(
        "outside_tick.observation_and_assertions".into(),
        elapsed(observation),
    )?;
    Ok(result)
}

fn matches_reference(result: &Value, reference: &Value) -> bool {
    result["snapshot"] == reference["snapshot"] && result["fault"] == reference["fault"]
}

pub(crate) fn run(project: &Project, request: ProfileRequest) -> Result<Value, CliError> {
    run_pinned(project, request, None)
}

fn run_pinned(
    project: &Project,
    mut request: ProfileRequest,
    file: Option<source::FilePin>,
) -> Result<Value, CliError> {
    request.validate()?;
    request.scenario.response = None;
    let setup = Instant::now();
    let build_before = selected_identity(project)?;
    let native_sha256 = executable_digest()?;
    let prepared = PreparedScenario::observe(project, request.scenario.clone())?;
    let source = prepared.identity().clone();
    let input_digest = hash(
        &json!({"seed":request.scenario.seed,"mode":request.scenario.mode,"actions":request.scenario.actions,"device_inputs":request.scenario.device_inputs}),
    )?;
    let setup_ms = elapsed(setup);
    let reference_start = Instant::now();
    let reference = prepared.execute()?;
    let reference_ms = elapsed(reference_start);
    let reference_observation = Instant::now();
    let reference_evidence = evidence(&reference)?;
    let reference_evidence_ms = elapsed(reference_observation);
    let mut equivalent = true;
    let mut scenario_passed = reference["passed"] == true;
    let mut warmups = Vec::new();
    let warmup_start = Instant::now();
    for _ in 0..request.warmup_runs {
        let result = prepared.execute()?;
        let matches = matches_reference(&result, &reference);
        equivalent &= matches;
        scenario_passed &= result["passed"] == true;
        warmups.push(json!({"matches_reference":matches,"state_hash":result["state_hash"]}));
    }
    let warmup_ms = elapsed(warmup_start);
    let mut measurements = Measurements::new();
    let mut validation = ValidationStats::default();
    let mut presentation = PresentationStats::default();
    let mut runs = Vec::new();
    for run_index in 0..request.runs {
        let result = measure_run(
            &prepared,
            run_index,
            &request,
            &mut measurements,
            &mut validation,
            &mut presentation,
        )?;
        let replay_start = Instant::now();
        let matches = matches_reference(&result, &reference);
        equivalent &= matches;
        scenario_passed &= result["passed"] == true;
        runs.push(json!({"run":run_index,"matches_reference":matches,"result":evidence(&result)?}));
        measurements.add(
            "outside_tick.replay_and_evidence".into(),
            elapsed(replay_start),
        )?;
    }
    let verification = Instant::now();
    let build_after = selected_identity(project)?;
    let source_after = PreparedScenario::observe(project, request.scenario.clone())?;
    let provenance_unchanged = build_before == build_after
        && &source == source_after.identity()
        && native_sha256 == executable_digest()?
        && match &file {
            Some(pin) => pin.is_current(project)?,
            None => true,
        };
    let verification_ms = elapsed(verification);
    let report_start = Instant::now();
    let series = measurements.statistics();
    let mut report = json!({
        "version": 1,
        "kind": "native_cpu_profile",
        "passed": scenario_passed && equivalent && measurements.clock_valid && provenance_unchanged,
        "outcome": if !provenance_unchanged { "invalidated" }
            else if !scenario_passed { "assertion_failed" }
            else if !equivalent { "replay_mismatch" }
            else if !measurements.clock_valid { "invalid_clock" }
            else { "passed" },
        "identity": {
            "build": build_before,
            "native_sha256": native_sha256,
            "source": source,
            "catalog_digest": hash(&reference["catalog"])?,
            "application_identity": reference["catalog"]["application_identity"],
            "request_digest": hash(&request)?,
            "input_digest": input_digest,
        },
        "workload": {
            "path": request.scenario.path,
            "mode": request.scenario.mode,
            "ticks": request.scenario.ticks,
            "seed": request.scenario.seed,
            "runs": request.runs,
            "warmup_runs": request.warmup_runs,
            "reference_runs": 1,
        },
        "validation": {
            "exact_snapshot_replay": equivalent,
            "scenario_assertions": scenario_passed,
            "clock_valid": measurements.clock_valid,
            "provenance_unchanged": provenance_unchanged,
        },
        "schedule": reference["catalog"]["systems"],
        "reference": reference_evidence,
        "warmups": warmups,
        "runs": runs,
        "timings": series,
        "transition_events": measurements.transition_events,
        "validation_policy": validation.report(request.validation),
        "presentation": presentation.report(request.presentation),
        "slow_ticks": measurements.slow_ticks,
        "outside_measurements": {
            "source_and_identity_setup_ms": setup_ms,
            "unprofiled_reference_ms": reference_ms,
            "reference_evidence_ms": reference_evidence_ms,
            "warmups_ms": warmup_ms,
            "final_identity_verification_ms": verification_ms,
        },
        "limits": limits(),
        "measurement_contract": {
            "clock": "native_monotonic_instant",
            "unit": "milliseconds",
            "percentile": "nearest_rank",
            "scope": "Monotonic elapsed around native work, including preemption and callback blocking; not process CPU accounting, GPU duration or browser timing",
            "instrumentation": "Opt-in clock calls and small profile vectors add overhead; ordinary stepping is the same execution path",
            "series_overlap": "tick.total includes phases and systems; session.step_total includes tick and session phases; do not sum parent and child series",
            "transition_sampling": "session.transition_prepare samples every attempted session step, including zero preparation; session.activation samples every successful session step, including no-op checks. The additive *_event series sample only actual attempts, including failures and zero-duration events; absent when no event occurs. transition_events counts measured attempts/outcomes only, excluding reference and warmups",
            "reporting": "Final snapshot serialization/assertions, identity verification and aggregation are outside tick timers",
            "containment": "Trusted callbacks run synchronously; count/byte limits are not a callback timeout",
        },
    });
    if let Some(pin) = file {
        report["identity"]["scenario_document"] = json!(pin);
    }
    if request.world_validation_stages {
        report["measurement_contract"]["world_validation_sampling"] = json!(
            "world_validation.* measures stages actually reached inside phase.world_validation. Partial ticks produce no child samples. A fault includes the failing stage."
        );
    }
    if request.restore_validators {
        report["measurement_contract"]["restore_validator_sampling"] = json!(
            "Each restore_validator.* series samples only attempted callbacks, including failures and zero-duration events. phase.restore_validation includes these nested samples. Anonymous #N labels identify a registration index and are scoped to the active scene in session reports."
        );
    }
    report["outside_measurements"]["report_generation_ms"] = json!(elapsed(report_start));
    report["outside_measurements"]["operation_ms_until_report_serialization"] =
        json!(elapsed(setup));
    let bytes = serde_json::to_vec(&report)
        .map_err(crate::serialization_error)?
        .len();
    if bytes > MAX_REPORT_BYTES {
        return Err(CliError::new(
            "profile_limit",
            "Profile response exceeds the byte bound",
            json!({"bytes":bytes,"maximum":MAX_REPORT_BYTES}),
        ));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymous_validator_indices_stay_with_their_scene_after_a_transition() {
        let tick = TickProfile {
            clock_valid: true,
            restore_validators: ["#2", "game.shared"]
                .into_iter()
                .map(|name| engine_core::ProfileSample {
                    name: name.into(),
                    duration_ms: 1.,
                })
                .collect(),
            ..Default::default()
        };
        let mut measurements = Measurements::new();
        for scene in ["a", "b"] {
            measurements
                .tick(&tick, 0, 0, Some(scene.into()), Some(0), 0)
                .unwrap();
        }
        assert_eq!(measurements.series["restore_validator.a.#2"], [1.]);
        assert_eq!(measurements.series["restore_validator.b.#2"], [1.]);
        assert_eq!(
            measurements.series["restore_validator.game.shared"],
            [1., 1.]
        );
    }

    #[test]
    fn zero_duration_preparation_is_an_event_without_counting_idle_steps() {
        use engine_core::{EngineBuilder, SystemDescriptor};
        use engine_features::{FeaturesPlugin, WORLD, request_scene_transition};
        use engine_runtime::session::WorldBundle;
        const SCENE: &str = "b2000000-0000-4000-8000-000000000001";
        const META: &str = "b2000000-0000-4000-8000-000000000002";
        const EDGE: &str = "b2000000-0000-4000-8000-000000000003";
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.register_action("travel", "Travel", 0., 1.).unwrap();
        builder
            .add_system(SystemDescriptor::new("fixture.travel"), |world, tick| {
                if tick.input.action("travel") > 0. {
                    request_scene_transition(world, EDGE)?;
                }
                Ok(())
            })
            .unwrap();
        let bundle: WorldBundle = serde_json::from_value(json!({
            "format":"engine-world","version":1,"root_scene":SCENE,
            "scenes":{SCENE:{
                "schema_version":1,"id":SCENE,"label":"Fixture",
                "entities":{META:{"label":"World","parent":null,"components":{
                    WORLD:{"entry_scene":SCENE,"scenes":{SCENE:{"path":"scene.scene.json"}},
                    "transitions":{EDGE:{"label":"Reenter","from":SCENE,"to":SCENE}}}
                }}}
            }}
        }))
        .unwrap();
        let mut session = WorldSession::from_builder(bundle, 17, builder).unwrap();
        let mut measurements = Measurements::new();
        for (input_index, input) in [
            InputState::default(),
            InputState {
                actions: BTreeMap::from([("travel".into(), 1.)]),
                messages: Vec::new(),
            },
        ]
        .into_iter()
        .enumerate()
        {
            measure_session_step(
                &mut session,
                input,
                SampleLocation {
                    run: 0,
                    input_index: input_index as u32,
                    max_samples: 0,
                    options: ProfileOptions {
                        restore_validators: true,
                        world_validation_stages: true,
                    },
                },
                &mut || 0.,
                &mut measurements,
            )
            .unwrap()
            .unwrap();
        }
        assert!(measurements.clock_valid);
        assert!(
            measurements
                .series
                .contains_key("restore_validator.features.combined")
        );
        assert_eq!(measurements.series["world_validation.model"], [0., 0.]);
        assert_eq!(measurements.transition_events.prepare.attempted, 1);
        assert_eq!(measurements.transition_events.prepare.succeeded, 1);
        assert_eq!(measurements.transition_events.activation.attempted, 1);
        assert_eq!(measurements.series["session.transition_prepare"], [0., 0.]);
        assert_eq!(
            measurements.series["session.transition_prepare_event"],
            [0.]
        );
        assert_eq!(measurements.series["session.activation"].len(), 2);
        assert_eq!(measurements.series["session.activation_event"].len(), 1);
        assert_eq!(session.transition_sequence(), 1);
        assert_eq!(session.session_tick(), 2);
    }

    #[test]
    fn exact_statistics_and_storage_limits_do_not_silently_drop_samples() {
        let mut measured = Measurements::new();
        for value in [4., 1., 3., 2.] {
            measured.add("system.example".into(), value).unwrap();
        }
        let statistics = measured.statistics();
        let result = &statistics["system.example"];
        assert_eq!(result.count, 4);
        assert_eq!(result.median_ms, 2.5);
        assert_eq!(result.p95_ms, 4.);
        assert_eq!(result.total_ms, 10.);
        for index in 1..MAX_SERIES {
            measured.add(format!("system.{index}"), 0.).unwrap();
        }
        assert_eq!(
            measured.add("system.too_many".into(), 0.).unwrap_err().code,
            "profile_limit"
        );
        assert_eq!(measured.series.len(), MAX_SERIES);
        measured.add("system.example".into(), f64::NAN).unwrap();
        assert!(!measured.clock_valid);
        assert_eq!(measured.series["system.example"].len(), 4);
    }
}
