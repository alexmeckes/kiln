//! Read-only monotonic elapsed observations around the normal scenario path.
//!
//! The unprofiled reference, warmups and measured runs start from the same pinned
//! source. Only final authoritative snapshots are compared; clocks and report
//! allocations remain outside the engine. This is not a GPU or wall-time budget
//! supervisor: trusted game callbacks can still block the calling process.
use crate::CliError;
use crate::scenario::{
    PreparedScenario, ScenarioMode, ScenarioProjectHost, ScenarioRequest, ScenarioRuntime,
    session_fault,
};
use engine_core::{
    Engine, ForcedValidation, InputState, PresentationMode, ProfileOptions, TickProfile,
    ValidationPolicy,
};
use engine_runtime::profile_stats::{Statistics, statistics};
use engine_runtime::session::WorldSession;
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::io::Read;
use std::path::Path;
use std::time::Instant;

#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum ScenarioSource {
    Inline(Box<ScenarioRequest>),
    File(String),
}

impl<'de> Deserialize<'de> for ScenarioSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SourceVisitor;
        impl<'de> de::Visitor<'de> for SourceVisitor {
            type Value = ScenarioSource;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an inline scenario or a project-relative .scenario.json filename")
            }
            fn visit_str<E: de::Error>(self, path: &str) -> Result<Self::Value, E> {
                Ok(ScenarioSource::File(path.to_owned()))
            }
            fn visit_map<M: de::MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                ScenarioRequest::deserialize(de::value::MapAccessDeserializer::new(map))
                    .map(Box::new)
                    .map(ScenarioSource::Inline)
            }
        }
        deserializer.deserialize_any(SourceVisitor)
    }
}

#[derive(Serialize)]
pub struct FilePin {
    pub path: String,
    pub revision: String,
}

impl FilePin {
    pub fn read(
        project_root: &Path,
        project: &impl ScenarioProjectHost,
        path: &str,
    ) -> Result<Vec<u8>, CliError> {
        if !path.ends_with(".scenario.json") {
            return Err(CliError::new(
                "invalid_profile_source",
                "Use a project-relative .scenario.json file",
                json!({"path":path}),
            ));
        }
        let _guard = project.observation_guard_box()?;
        let full = engine_cli_core::confined_path(project_root, path, false)?;
        if !std::fs::metadata(&full)
            .map_err(|e| CliError::io(&full, e))?
            .is_file()
        {
            return Err(CliError::new(
                "invalid_profile_source",
                "Scenario source must be a regular file",
                json!({"path":path}),
            ));
        }
        engine_cli_core::read_bounded(&full, crate::MAX_DOCUMENT_BYTES)
    }

    pub fn is_current(
        &self,
        project_root: &Path,
        project: &impl ScenarioProjectHost,
    ) -> Result<bool, CliError> {
        Ok(
            engine_cli_core::digest(&Self::read(project_root, project, &self.path)?)
                == self.revision,
        )
    }
}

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
    /// Validation policy of the measured runs and warmups (`docs/validation-policy.md`):
    /// `"full"` (default; omitted from the request digest) or `{"periodic": N}`, N in 1..=600.
    /// The unprofiled reference always runs Full, so `exact_snapshot_replay` still compares
    /// the measured policy against Full.
    #[serde(default, skip_serializing_if = "is_full")]
    pub validation: ValidationPolicy,
    /// Presentation maintenance of the measured runs: `"dirty_rows"`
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
                "description": "Validation policy of the warmups and measured runs; the unprofiled reference always runs full. Periodic supports scene and session scenarios.",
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
    key_buf: String,
    values: usize,
    slow_ticks: Vec<SlowTick>,
    clock_valid: bool,
    transition_events: TransitionEvents,
    dirty_writes: DirtyWriteStats,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct CountStatistics {
    count: usize,
    min: f64,
    mean: f64,
    median: f64,
    p95: f64,
    p99: f64,
    max: f64,
}

fn count_statistics(values: &mut [f64]) -> Option<CountStatistics> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let count = values.len();
    let median = if count.is_multiple_of(2) {
        (values[count / 2 - 1] + values[count / 2]) / 2.
    } else {
        values[count / 2]
    };
    let mean = values.iter().sum::<f64>() / count as f64;
    Some(CountStatistics {
        count,
        min: values[0],
        mean,
        median,
        p95: engine_runtime::profile_stats::nearest_rank(values, 95),
        p99: engine_runtime::profile_stats::nearest_rank(values, 99),
        max: values[count - 1],
    })
}

const HIGH_DIRTY_RATIO_ENTITY_THRESHOLD: u32 = 16;
const HIGH_DIRTY_RATIO_P95_THRESHOLD: f64 = 0.5;

/// Per-tick dirty-write observations across measured runs (additive `dirty_writes` report).
#[derive(Default)]
struct DirtyWriteStats {
    max_entity_count: u32,
    dirty_entities: Vec<f64>,
    dirty_components: Vec<f64>,
    dirty_resources: Vec<f64>,
    structural_changes: Vec<f64>,
    dirty_entity_ratios: Vec<f64>,
}

impl DirtyWriteStats {
    fn observe(&mut self, tick: &TickProfile) {
        if tick.fault.is_some() {
            return;
        }
        self.max_entity_count = self.max_entity_count.max(tick.entity_count);
        self.dirty_entities.push(f64::from(tick.dirty_entities));
        self.dirty_components.push(f64::from(tick.dirty_components));
        self.dirty_resources.push(f64::from(tick.dirty_resources));
        self.structural_changes
            .push(f64::from(tick.structural_changes));
        let ratio = if tick.entity_count > 0 {
            (f64::from(tick.dirty_entities) / f64::from(tick.entity_count)).min(1.0)
        } else {
            0.0
        };
        self.dirty_entity_ratios.push(ratio);
    }

    fn report(&mut self) -> Value {
        let dirty_entity_ratio_p95 = if self.dirty_entity_ratios.is_empty() {
            0.0
        } else {
            self.dirty_entity_ratios.sort_by(f64::total_cmp);
            engine_runtime::profile_stats::nearest_rank(&self.dirty_entity_ratios, 95)
        };
        let high_dirty_ratio_warning = if self.max_entity_count >= HIGH_DIRTY_RATIO_ENTITY_THRESHOLD
            && dirty_entity_ratio_p95 > HIGH_DIRTY_RATIO_P95_THRESHOLD
        {
            Some(format!(
                "High per-tick dirty ratio ({:.1}% of {} entities at p95): systems are mutating more than half of live entities every tick, reducing dirty-row presentation and component-local validation savings. Prefer deadline ticks or TimeDomains instead of per-tick counter decrements.",
                dirty_entity_ratio_p95 * 100.0,
                self.max_entity_count,
            ))
        } else {
            None
        };
        json!({
            "scope": "measured_runs",
            "entity_count": self.max_entity_count,
            "dirty_entities_per_tick": count_statistics(&mut self.dirty_entities),
            "dirty_components_per_tick": count_statistics(&mut self.dirty_components),
            "dirty_resources_per_tick": count_statistics(&mut self.dirty_resources),
            "structural_changes_per_tick": count_statistics(&mut self.structural_changes),
            "dirty_entity_ratio_p95": dirty_entity_ratio_p95,
            "high_dirty_ratio_warning": high_dirty_ratio_warning,
        })
    }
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
            let static_reason = match &receipt.last_full_reason {
                Some(engine_core::FullPresentationReason::Build) => Some("build"),
                Some(engine_core::FullPresentationReason::Restore) => Some("restore"),
                Some(engine_core::FullPresentationReason::Edit) => Some("edit"),
                Some(engine_core::FullPresentationReason::ReplaceResources) => {
                    Some("replace_resources")
                }
                Some(engine_core::FullPresentationReason::Discontinuity) => Some("discontinuity"),
                Some(engine_core::FullPresentationReason::WorldSwapped) => Some("world_swapped"),
                Some(engine_core::FullPresentationReason::ModeChange) => Some("mode_change"),
                Some(engine_core::FullPresentationReason::PerTick) => Some("per_tick"),
                Some(engine_core::FullPresentationReason::Modifier(_)) => None,
                None => Some(""),
            };
            if let Some(reason) = static_reason {
                if let Some(count) = self.reasons.get_mut(reason) {
                    *count += 1;
                } else {
                    self.reasons.insert(reason.to_owned(), 1);
                }
            } else if let Some(engine_core::FullPresentationReason::Modifier(name)) =
                receipt.last_full_reason
            {
                *self.reasons.entry(format!("modifier:{name}")).or_default() += 1;
            }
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

/// Which validation ran on the measured scene or session steps (additive `validation_policy` report).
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
            let static_reason = match &receipt.last_reason {
                ForcedValidation::Policy => Some("policy"),
                ForcedValidation::Schedule => Some("schedule"),
                ForcedValidation::HostMessage => Some("host_message"),
                ForcedValidation::Watermark(_) => None,
                ForcedValidation::Admission => Some("admission"),
                ForcedValidation::Startup => Some("startup"),
                ForcedValidation::Restore => Some("restore"),
                ForcedValidation::Explicit => Some("explicit"),
            };
            if let Some(reason) = static_reason {
                if let Some(count) = self.reasons.get_mut(reason) {
                    *count += 1;
                } else {
                    self.reasons.insert(reason.to_owned(), 1);
                }
            } else if let ForcedValidation::Watermark(name) = receipt.last_reason {
                *self.reasons.entry(format!("watermark:{name}")).or_default() += 1;
            }
        } else if receipt.partial_steps > before.1 {
            self.partial_steps += 1;
            let check = engine.last_component_check();
            self.changed_components.push(check.components as f64);
            self.component_values = self.component_values.max(check.component_values);
            for name in &check.resources {
                if let Some(count) = self.resource_runs.get_mut(name.as_str()) {
                    *count += 1;
                } else {
                    self.resource_runs.insert(name.clone(), 1);
                }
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
            "reference": ValidationPolicy::Full,
            "warmups": policy,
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
    fn add(&mut self, name: &str, duration: f64) -> Result<(), CliError> {
        if !duration.is_finite() || duration < 0. {
            self.clock_valid = false;
            return Ok(());
        }
        if self.values >= MAX_TIMING_VALUES {
            return Err(CliError::new(
                "profile_limit",
                "Measured timing data exceeds the bounded report workspace",
                limits(),
            ));
        }
        if let Some(values) = self.series.get_mut(name) {
            self.values += 1;
            values.push(duration);
            return Ok(());
        }
        if self.series.len() >= MAX_SERIES {
            return Err(CliError::new(
                "profile_limit",
                "Measured timing data exceeds the bounded report workspace",
                limits(),
            ));
        }
        self.values += 1;
        self.series.insert(name.to_owned(), vec![duration]);
        Ok(())
    }
    fn add_prefixed(&mut self, prefix: &str, suffix: &str, duration: f64) -> Result<(), CliError> {
        self.key_buf.clear();
        self.key_buf.push_str(prefix);
        self.key_buf.push_str(suffix);
        if !duration.is_finite() || duration < 0. {
            self.clock_valid = false;
            return Ok(());
        }
        if self.values >= MAX_TIMING_VALUES {
            return Err(CliError::new(
                "profile_limit",
                "Measured timing data exceeds the bounded report workspace",
                limits(),
            ));
        }
        if let Some(values) = self.series.get_mut(self.key_buf.as_str()) {
            self.values += 1;
            values.push(duration);
            return Ok(());
        }
        if self.series.len() >= MAX_SERIES {
            return Err(CliError::new(
                "profile_limit",
                "Measured timing data exceeds the bounded report workspace",
                limits(),
            ));
        }
        self.values += 1;
        self.series.insert(self.key_buf.clone(), vec![duration]);
        Ok(())
    }
    fn add_scene_validator(
        &mut self,
        scene: &str,
        validator: &str,
        duration: f64,
    ) -> Result<(), CliError> {
        self.key_buf.clear();
        self.key_buf.push_str("restore_validator.");
        self.key_buf.push_str(scene);
        self.key_buf.push('.');
        self.key_buf.push_str(validator);
        if !duration.is_finite() || duration < 0. {
            self.clock_valid = false;
            return Ok(());
        }
        if self.values >= MAX_TIMING_VALUES {
            return Err(CliError::new(
                "profile_limit",
                "Measured timing data exceeds the bounded report workspace",
                limits(),
            ));
        }
        if let Some(values) = self.series.get_mut(self.key_buf.as_str()) {
            self.values += 1;
            values.push(duration);
            return Ok(());
        }
        if self.series.len() >= MAX_SERIES {
            return Err(CliError::new(
                "profile_limit",
                "Measured timing data exceeds the bounded report workspace",
                limits(),
            ));
        }
        self.values += 1;
        self.series.insert(self.key_buf.clone(), vec![duration]);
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
        self.dirty_writes.observe(tick);
        self.add("tick.total", tick.total_ms)?;
        for phase in &tick.phases {
            self.add_prefixed("phase.", &phase.name, phase.duration_ms)?;
        }
        for stage in &tick.world_validation_stages {
            self.add_prefixed("world_validation.", &stage.name, stage.duration_ms)?;
        }
        for validator in &tick.restore_validators {
            // A session's scenes can install different validators at the same index.
            match scene_id.as_deref() {
                Some(scene) if validator.name.starts_with('#') => {
                    self.add_scene_validator(scene, &validator.name, validator.duration_ms)?;
                }
                _ => {
                    self.add_prefixed(
                        "restore_validator.",
                        &validator.name,
                        validator.duration_ms,
                    )?;
                }
            }
        }
        for system in &tick.systems {
            self.add_prefixed("system.", &system.name, system.duration_ms)?;
        }
        if max_samples > 0 {
            let qualifies = self.slow_ticks.len() < max_samples
                || self
                    .slow_ticks
                    .last()
                    .is_none_or(|last| tick.total_ms.total_cmp(&last.duration_ms).is_gt());
            if qualifies {
                let pos = self
                    .slow_ticks
                    .partition_point(|row| row.duration_ms.total_cmp(&tick.total_ms).is_ge());
                if pos < max_samples {
                    self.slow_ticks.insert(
                        pos,
                        SlowTick {
                            run,
                            input_index,
                            scene_id,
                            tick_before: tick.tick_before,
                            tick_after: tick.tick_after,
                            session_tick,
                            duration_ms: tick.total_ms,
                            failed_phase: tick.failed_phase.clone(),
                        },
                    );
                    self.slow_ticks.truncate(max_samples);
                }
            }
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

pub fn cpu_delta(
    before: Option<(f64, f64)>,
    after: Option<(f64, f64)>,
    wall_ms: f64,
) -> Option<(f64, f64, f64, f64)> {
    let ((u0, s0), (u1, s1)) = (before?, after?);
    let user_ms = (u1 - u0).max(0.0);
    let sys_ms = (s1 - s0).max(0.0);
    let total_ms = user_ms + sys_ms;
    let share = if wall_ms > 0.0 {
        total_ms / wall_ms
    } else {
        0.0
    };
    Some((user_ms, sys_ms, total_ms, share))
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
    let snapshot_digest = match result.get("snapshot_digest").and_then(Value::as_str) {
        Some(existing) => existing.to_owned(),
        None => hash(&result["snapshot"])?,
    };
    let mut evidence = json!({"passed":result["passed"],"tick":result["tick"],"state_hash":result["state_hash"],"snapshot_digest":snapshot_digest,"fault":fault,"assertions":assertions});
    if let Some(summary) = result.get("invariants") {
        evidence["invariants"] = summary.clone();
    }
    Ok(evidence)
}

/// Small assertion values remain directly actionable; larger values retain exact
/// digests and byte counts without multiplying snapshot size by assertion count.
fn bounded_value(value: &Value) -> Result<Value, CliError> {
    let bytes = crate::scenario::response::encoded_bytes(value)?;
    if bytes <= 256 {
        Ok(json!({"value":value,"digest":hash(value)?,"bytes":bytes,"omitted":false}))
    } else {
        Ok(json!({"digest":hash(value)?,"bytes":bytes,"omitted":true}))
    }
}

fn selected_identity(project_root: &Path) -> Result<Value, CliError> {
    if !engine_cli_toolchain::has_manifest(project_root) {
        return Ok(json!({"kind":"direct_application"}));
    }
    let status = engine_cli_toolchain::observe_current_native_build(project_root)?;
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
/// session counts every preparation that reached source admission, including a
/// refused one, but not unrelated tick faults. This identifies events even when
/// a clock reports zero duration.
fn measure_session_step(
    session: &mut WorldSession,
    input: InputState,
    location: SampleLocation,
    clock: &mut dyn FnMut() -> f64,
    measurements: &mut Measurements,
    validation: &mut ValidationStats,
) -> Result<Result<(), Value>, CliError> {
    let receipt = session.active().engine().validation_receipt();
    let preparations_before = session.preparation_entries();
    check_validator_series(session.active().engine(), location.options)?;
    let (result, profile) = session.step_profiled_with_options(input, clock, location.options);
    let status_after = session.status();
    measurements.clock_valid &= profile.clock_valid;
    measurements.add("session.step_total", profile.total_ms)?;
    measurements.add("session.admission", profile.admission_ms)?;
    measurements.add("session.context", profile.context_ms)?;
    // Preserve the original per-step series, including zero/no-op samples.
    measurements.add("session.transition_prepare", profile.transition_prepare_ms)?;
    if session.preparation_entries() != preparations_before {
        measurements
            .transition_events
            .prepare
            .record(result.is_ok());
        measurements.add(
            "session.transition_prepare_event",
            profile.transition_prepare_ms,
        )?;
    }
    if let Some(tick) = &profile.tick {
        // Admission can upgrade a partial step. Observe the source before activation.
        validation.observe(
            (receipt.full_steps, receipt.partial_steps),
            session.active().engine(),
            tick,
        );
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
            let activated = if activation_requested {
                session.activate_pending().map_err(session_fault)
            } else {
                Ok(())
            };
            let duration_ms = elapsed(start);
            // Activation is outside Engine::step, not part of the requesting
            // system. Its event sample uses the same observation as the legacy
            // per-step series, without a second call or a second timer.
            measurements.add("session.activation", duration_ms)?;
            if activation_requested {
                measurements
                    .transition_events
                    .activation
                    .record(activated.is_ok());
                measurements.add("session.activation_event", duration_ms)?;
            }
            Ok(activated)
        }
    }
}

struct ReferenceEvidence<'a> {
    result: &'a Value,
    snapshot_digest: Option<&'a str>,
    presentation_hash: Option<&'a str>,
}

struct ProfileAccumulators<'a> {
    measurements: &'a mut Measurements,
    validation: &'a mut ValidationStats,
    presentation: &'a mut PresentationStats,
}

/// Run one fresh measured execution. ScenarioRun remains responsible for fault
/// admission and final assertions, so profiling cannot change scenario semantics.
fn measure_run(
    prepared: &PreparedScenario,
    run_index: u32,
    request: &ProfileRequest,
    reference: &ReferenceEvidence<'_>,
    accumulators: &mut ProfileAccumulators<'_>,
) -> Result<(Value, bool), CliError> {
    let ProfileAccumulators {
        measurements,
        validation,
        presentation,
    } = accumulators;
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
            .set_presentation_mode(request.presentation);
    }
    measurements.add("outside_tick.initialization", elapsed(initialization))?;
    let mut monitor = (!prepared.request.invariants.is_empty())
        .then(crate::scenario::invariants::Monitor::default);
    let clock_start = Instant::now();
    let mut clock = || elapsed(clock_start);
    for input_index in 0..=prepared.request.ticks as usize {
        if let Some(monitor) = &mut monitor {
            let observing = Instant::now();
            monitor.sample(&prepared.request, input_index as u32, &run, None)?;
            measurements.add("outside_tick.invariants", elapsed(observing))?;
        }
        if input_index == prepared.request.ticks as usize {
            break;
        }
        let mapping = Instant::now();
        let input = run.runtime.input_at(&prepared.request, input_index)?;
        measurements.add("outside_tick.input_mapping", elapsed(mapping))?;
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
            ScenarioRuntime::Session(session) => measure_session_step(
                session,
                input,
                location,
                &mut clock,
                measurements,
                validation,
            )?,
        };
        let admission = Instant::now();
        let result = result.and_then(|()| run.admit_pages());
        measurements.add("outside_tick.source_pages", elapsed(admission))?;
        if !run.accept_step(result) {
            break;
        }
    }
    let observation = Instant::now();
    if let Some(monitor) = monitor {
        monitor.finish(&prepared.request, &mut run);
    }
    if request.validation != ValidationPolicy::Full
        && matches!(run.runtime, ScenarioRuntime::Session(_))
    {
        run.close_validation();
    }
    let result = run.finish_for_profile(
        &prepared.request,
        reference.result,
        reference.snapshot_digest,
        reference.presentation_hash,
    )?;
    measurements.add(
        "outside_tick.observation_and_assertions",
        elapsed(observation),
    )?;
    Ok(result)
}

pub fn run(
    project_root: &Path,
    project: &impl ScenarioProjectHost,
    request: ProfileRequest,
    cpu_time: fn() -> Option<(f64, f64)>,
) -> Result<Value, CliError> {
    run_pinned(project_root, project, request, None, cpu_time)
}

pub fn run_pinned(
    project_root: &Path,
    project: &impl ScenarioProjectHost,
    mut request: ProfileRequest,
    file: Option<FilePin>,
    cpu_time: fn() -> Option<(f64, f64)>,
) -> Result<Value, CliError> {
    request.validate()?;
    request.scenario.response = None;
    let setup = Instant::now();
    let build_before = selected_identity(project_root)?;
    let native_sha256 = executable_digest()?;
    let prepared = PreparedScenario::observe(project, request.scenario.clone())?;
    let source = prepared.identity().clone();
    let input_digest = hash(
        &json!({"seed":request.scenario.seed,"mode":request.scenario.mode,"actions":request.scenario.actions,"device_inputs":request.scenario.device_inputs}),
    )?;
    let setup_ms = elapsed(setup);
    let reference_start = Instant::now();
    let mut reference_presentation_hash: Option<String> = None;
    let reference = prepared.execute_observed(&mut |boundary, runtime| {
        if boundary == prepared.request.ticks {
            reference_presentation_hash = Some(runtime.presentation_hash()?);
        }
        Ok(())
    })?;
    let reference_ms = elapsed(reference_start);
    let reference_observation = Instant::now();
    let reference_evidence = evidence(&reference)?;
    let reference_snapshot_digest = reference_evidence["snapshot_digest"].as_str();
    let reference_evidence_ms = elapsed(reference_observation);
    let mut equivalent = true;
    let mut scenario_passed = reference["passed"] == true;
    let mut warmups = Vec::new();
    let mut policy_prepared = prepared.clone();
    policy_prepared.set_validation(request.validation);
    let warmup_start = Instant::now();
    for _ in 0..request.warmup_runs {
        let (result, matches) = policy_prepared
            .execute_against_reference(&reference, reference_presentation_hash.as_deref())?;
        equivalent &= matches;
        scenario_passed &= result["passed"] == true;
        warmups.push(json!({"matches_reference":matches,"state_hash":result["state_hash"]}));
    }
    let warmup_ms = elapsed(warmup_start);
    let mut measurements = Measurements::new();
    let mut validation = ValidationStats::default();
    let mut presentation = PresentationStats::default();
    let mut runs = Vec::new();
    let mut total_run_wall_ms = 0.0_f64;
    let mut total_cpu_user_ms = 0.0_f64;
    let mut total_cpu_sys_ms = 0.0_f64;
    let mut cpu_available = true;
    for run_index in 0..request.runs {
        let run_wall_start = Instant::now();
        let cpu_before = cpu_time();
        let (result, matches) = measure_run(
            &policy_prepared,
            run_index,
            &request,
            &ReferenceEvidence {
                result: &reference,
                snapshot_digest: reference_snapshot_digest,
                presentation_hash: reference_presentation_hash.as_deref(),
            },
            &mut ProfileAccumulators {
                measurements: &mut measurements,
                validation: &mut validation,
                presentation: &mut presentation,
            },
        )?;
        let wall_ms = elapsed(run_wall_start);
        let cpu_after = cpu_time();
        total_run_wall_ms += wall_ms;
        let replay_start = Instant::now();
        equivalent &= matches;
        scenario_passed &= result["passed"] == true;
        let run_evidence = if matches
            && result["fault"].is_null()
            && reference["fault"].is_null()
            && result["passed"] == reference["passed"]
            && result["tick"] == reference["tick"]
            && result["state_hash"] == reference["state_hash"]
            && result["assertions"] == reference["assertions"]
        {
            reference_evidence.clone()
        } else {
            evidence(&result)?
        };
        let mut run_row = json!({
            "run": run_index,
            "matches_reference": matches,
            "wall_ms": wall_ms,
            "result": run_evidence
        });
        if let Some((cpu_user_ms, cpu_sys_ms, cpu_ms, cpu_share)) =
            cpu_delta(cpu_before, cpu_after, wall_ms)
        {
            total_cpu_user_ms += cpu_user_ms;
            total_cpu_sys_ms += cpu_sys_ms;
            run_row["cpu_user_ms"] = json!(cpu_user_ms);
            run_row["cpu_sys_ms"] = json!(cpu_sys_ms);
            run_row["cpu_ms"] = json!(cpu_ms);
            run_row["cpu_share"] = json!(cpu_share);
        } else {
            cpu_available = false;
        }
        runs.push(run_row);
        measurements.add("outside_tick.replay_and_evidence", elapsed(replay_start))?;
    }
    let verification = Instant::now();
    let build_after = selected_identity(project_root)?;
    let source_after = PreparedScenario::observe(project, request.scenario.clone())?;
    let provenance_unchanged = build_before == build_after
        && &source == source_after.identity()
        && native_sha256 == executable_digest()?
        && match &file {
            Some(pin) => pin.is_current(project_root, project)?,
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
        "schedule_plan": engine_runtime::schedule_telemetry::summarize_catalog_systems(
            &reference["catalog"]["systems"],
        )
        .ok(),
        "reference": reference_evidence,
        "warmups": warmups,
        "runs": runs,
        "timings": series,
        "transition_events": measurements.transition_events,
        "validation_policy": validation.report(request.validation),
        "presentation": presentation.report(request.presentation),
        "dirty_writes": measurements.dirty_writes.report(),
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
            "scope": "Per-tick/phase series measure monotonic wall elapsed around native work; each measured run also reports OS process CPU time (cpu_user_ms, cpu_sys_ms, cpu_ms, cpu_share) so host preemption is visible. Does not measure GPU duration or browser timing",
            "instrumentation": "Opt-in clock calls and small profile vectors add overhead; ordinary stepping is the same execution path",
            "series_overlap": "tick.total includes phases and systems; session.step_total includes tick and session phases; do not sum parent and child series",
            "transition_sampling": "session.transition_prepare samples every attempted session step, including zero preparation; session.activation samples every successful session step, including no-op checks. The additive *_event series sample only actual attempts, including failures and zero-duration events; absent when no event occurs. transition_events counts measured attempts/outcomes only, excluding reference and warmups",
            "reporting": "Final snapshot serialization/assertions, identity verification and aggregation are outside tick timers",
            "containment": "Trusted callbacks run synchronously; count/byte limits are not a callback timeout",
        },
    });
    if cpu_available {
        let total_cpu_ms = total_cpu_user_ms + total_cpu_sys_ms;
        let cpu_share = if total_run_wall_ms > 0.0 {
            total_cpu_ms / total_run_wall_ms
        } else {
            0.0
        };
        report["cpu"] = json!({
            "wall_ms": total_run_wall_ms,
            "cpu_user_ms": total_cpu_user_ms,
            "cpu_sys_ms": total_cpu_sys_ms,
            "cpu_ms": total_cpu_ms,
            "cpu_share": cpu_share,
        });
    }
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
    let bytes = crate::store::json_byte_len(&report)?;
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
                &mut ValidationStats::default(),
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
            measured.add("system.example", value).unwrap();
        }
        let statistics = measured.statistics();
        let result = &statistics["system.example"];
        assert_eq!(result.count, 4);
        assert_eq!(result.median_ms, 2.5);
        assert_eq!(result.p95_ms, 4.);
        assert_eq!(result.total_ms, 10.);
        for index in 1..MAX_SERIES {
            measured.add(&format!("system.{index}"), 0.).unwrap();
        }
        assert_eq!(
            measured.add("system.too_many", 0.).unwrap_err().code,
            "profile_limit"
        );
        assert_eq!(measured.series.len(), MAX_SERIES);
        measured.add("system.example", f64::NAN).unwrap();
        assert!(!measured.clock_valid);
        assert_eq!(measured.series["system.example"].len(), 4);
    }

    #[test]
    fn dirty_writes_report_surfaces_percentiles_and_hotspot_warning() {
        // High dirty ratio (>= 16 entities and p95 > 0.5) emits hotspot warning.
        let mut high = DirtyWriteStats::default();
        for i in 1..=20u32 {
            high.observe(&TickProfile {
                clock_valid: true,
                dirty_entities: if i <= 18 { 14 } else { 18 },
                dirty_components: if i <= 18 { 28 } else { 36 },
                dirty_resources: 2,
                structural_changes: 0,
                entity_count: 20,
                ..Default::default()
            });
        }
        let report = high.report();
        assert_eq!(report["entity_count"], 20);
        assert_eq!(report["dirty_entities_per_tick"]["min"], 14.0);
        assert_eq!(report["dirty_entities_per_tick"]["median"], 14.0);
        assert_eq!(report["dirty_entities_per_tick"]["p95"], 18.0);
        assert_eq!(report["dirty_entities_per_tick"]["p99"], 18.0);
        assert_eq!(report["dirty_entities_per_tick"]["max"], 18.0);
        assert_eq!(report["dirty_components_per_tick"]["min"], 28.0);
        assert_eq!(report["dirty_components_per_tick"]["p95"], 36.0);
        assert_eq!(report["dirty_components_per_tick"]["p99"], 36.0);
        assert_eq!(report["dirty_components_per_tick"]["max"], 36.0);
        assert!((report["dirty_entity_ratio_p95"].as_f64().unwrap() - 0.9).abs() < 1e-9);
        let warning = report["high_dirty_ratio_warning"]
            .as_str()
            .expect("expected high_dirty_ratio_warning");
        assert!(warning.contains("deadline ticks"));
        assert!(warning.contains("TimeDomains"));

        // Small scenes (< 16 entities) do not trigger warning even at 100% dirty ratio.
        let mut small = DirtyWriteStats::default();
        for _ in 0..10 {
            small.observe(&TickProfile {
                clock_valid: true,
                dirty_entities: 8,
                dirty_components: 12,
                entity_count: 8,
                ..Default::default()
            });
        }
        let small_report = small.report();
        assert_eq!(small_report["dirty_entity_ratio_p95"], 1.0);
        assert!(small_report["high_dirty_ratio_warning"].is_null());

        // Large scenes with sparse writes (<= 50% dirty) do not trigger warning.
        let mut sparse = DirtyWriteStats::default();
        for _ in 0..20 {
            sparse.observe(&TickProfile {
                clock_valid: true,
                dirty_entities: 8,
                dirty_components: 10,
                entity_count: 32,
                ..Default::default()
            });
        }
        let sparse_report = sparse.report();
        assert_eq!(sparse_report["dirty_entity_ratio_p95"], 0.25);
        assert!(sparse_report["high_dirty_ratio_warning"].is_null());
    }
}
