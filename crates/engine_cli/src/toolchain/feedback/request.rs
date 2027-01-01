use super::super::identity::BuildInputs;
use super::FeedbackCapture;
#[cfg(feature = "full-cli")]
use super::capture;
use crate::{
    CliError,
    scenario::{ScenarioMode, ScenarioRequest},
};
use engine_core::ValidationPolicy;
use engine_core::validation_policy::MAX_VALIDATION_EVERY;
use serde::{Deserialize, Serialize};
#[cfg(feature = "full-cli")]
use serde_json::Value;
use serde_json::json;
use std::collections::BTreeSet;
use std::path::PathBuf;

/// Minimum default native feedback worker deadline (30 seconds).
pub const MIN_DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// Base overhead added to per-tick default deadline scaling.
pub const DEFAULT_TIMEOUT_BASE_MS: u64 = 10_000;
/// Per-tick allowance for default dev-build worker deadlines.
pub const DEFAULT_TIMEOUT_MS_PER_TICK: u64 = 50;
/// Native feedback worker deadline ceiling: 30 min of wall clock over the whole worker.
pub(crate) const MAX_TIMEOUT_MS: u64 = 1_800_000;
/// Maximum scenarios in one local `feedback --batch` request.
pub const MAX_BATCH_CASES: usize = 500;
/// Maximum combined input ticks across one local `feedback --batch` request.
pub const MAX_BATCH_TICKS: u64 = 1_000_000;

/// Scale the default feedback deadline with requested ticks (`max(30_000, 10_000 + ticks * 50)`),
/// clamped to `MAX_TIMEOUT_MS`. Explicit `timeout_ms` / `--timeout-ms` overrides still apply.
pub fn default_timeout_for_ticks(ticks: u64) -> u64 {
    DEFAULT_TIMEOUT_BASE_MS
        .saturating_add(ticks.saturating_mul(DEFAULT_TIMEOUT_MS_PER_TICK))
        .clamp(MIN_DEFAULT_TIMEOUT_MS, MAX_TIMEOUT_MS)
}

#[derive(Debug, Clone, Serialize)]
pub struct FeedbackRequest {
    pub scenario: ScenarioRequest,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub captures: Vec<FeedbackCapture>,
    pub timeout_ms: u64,
    /// Validation policy of every scene run (`docs/architecture/validation-policy.md`): `"full"`
    /// (default; omitted when serialized) or `{"periodic": N}`, N in 1..=600. A
    /// non-Full scene run ends with one complete-world check before its result is read.
    #[serde(default, skip_serializing_if = "is_full")]
    pub validation: ValidationPolicy,
}

impl<'de> Deserialize<'de> for FeedbackRequest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            scenario: ScenarioRequest,
            #[serde(default)]
            pub(super) captures: Vec<FeedbackCapture>,
            #[serde(default)]
            timeout_ms: Option<u64>,
            #[serde(default)]
            pub(super) validation: ValidationPolicy,
        }
        let raw = Raw::deserialize(deserializer)?;
        let timeout_ms = raw
            .timeout_ms
            .unwrap_or_else(|| default_timeout_for_ticks(u64::from(raw.scenario.ticks)));
        Ok(Self {
            scenario: raw.scenario,
            captures: raw.captures,
            timeout_ms,
            validation: raw.validation,
        })
    }
}

fn is_full(policy: &ValidationPolicy) -> bool {
    *policy == ValidationPolicy::Full
}

/// One explicit scenario in a batch; IDs are caller-owned result correlation keys.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackCase {
    pub id: String,
    pub scenario: ScenarioRequest,
}

#[derive(Debug, Clone, Serialize)]
pub struct FeedbackBatchRequest {
    pub cases: Vec<FeedbackCase>,
    /// One deadline for registration, admission, all cases and final validation.
    pub timeout_ms: u64,
    /// Validation policy of every case; see [`FeedbackRequest::validation`].
    #[serde(default, skip_serializing_if = "is_full")]
    pub validation: ValidationPolicy,
    /// Collapse passing cases to `{id, outcome, elapsed_ms, tick, passed}` while retaining full evidence for failing cases.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub compact_passing: bool,
}

impl<'de> Deserialize<'de> for FeedbackBatchRequest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            pub(super) cases: Vec<FeedbackCase>,
            #[serde(default)]
            timeout_ms: Option<u64>,
            #[serde(default)]
            pub(super) validation: ValidationPolicy,
            #[serde(default)]
            pub(super) compact_passing: bool,
        }
        let raw = Raw::deserialize(deserializer)?;
        let total_ticks: u64 = raw
            .cases
            .iter()
            .map(|case| u64::from(case.scenario.ticks))
            .sum();
        let timeout_ms = raw
            .timeout_ms
            .unwrap_or_else(|| default_timeout_for_ticks(total_ticks));
        Ok(Self {
            cases: raw.cases,
            timeout_ms,
            validation: raw.validation,
            compact_passing: raw.compact_passing,
        })
    }
}

impl FeedbackBatchRequest {
    pub fn validate(&self) -> Result<(), CliError> {
        validate_timeout(self.timeout_ms)?;
        validate_validation(
            self.validation,
            self.cases.iter().map(|case| &case.scenario),
        )?;
        if self.cases.is_empty() || self.cases.len() > MAX_BATCH_CASES {
            return Err(CliError::new(
                "invalid_feedback_batch",
                format!("Provide 1–{MAX_BATCH_CASES} cases"),
                json!({"maximum": MAX_BATCH_CASES, "actual": self.cases.len()}),
            ));
        }
        let mut ids = BTreeSet::new();
        for case in &self.cases {
            if case.id.trim().is_empty() || case.id.len() > 128 || !ids.insert(&case.id) {
                return Err(CliError::new(
                    "invalid_feedback_batch",
                    "Case IDs must be unique, nonblank and at most 128 UTF-8 bytes",
                    json!({"id":case.id}),
                ));
            }
            crate::scenario::validate_request(&case.scenario)?;
        }
        if self.total_ticks() > MAX_BATCH_TICKS {
            return Err(CliError::new(
                "invalid_ticks",
                format!("A feedback batch is limited to {MAX_BATCH_TICKS} total input ticks"),
                json!({"maximum": MAX_BATCH_TICKS, "actual": self.total_ticks()}),
            ));
        }
        Ok(())
    }

    pub fn total_ticks(&self) -> u64 {
        self.cases
            .iter()
            .map(|case| u64::from(case.scenario.ticks))
            .sum()
    }
}

pub(super) fn validate_timeout(timeout_ms: u64) -> Result<(), CliError> {
    if !(100..=MAX_TIMEOUT_MS).contains(&timeout_ms) {
        return Err(CliError::new(
            "invalid_timeout",
            format!("Native feedback timeout must be 100–{MAX_TIMEOUT_MS} milliseconds"),
            json!({}),
        ));
    }
    Ok(())
}

/// Periodic validation needs a bound `every`, scene scenarios and no platform pass.
pub(super) fn validate_validation<'a>(
    policy: ValidationPolicy,
    scenarios: impl IntoIterator<Item = &'a ScenarioRequest>,
) -> Result<(), CliError> {
    policy.check().map_err(|message| {
        CliError::new(
            "feedback_validation",
            message,
            json!({"maximum":MAX_VALIDATION_EVERY}),
        )
    })?;
    if policy == ValidationPolicy::Full {
        return Ok(());
    }
    for scenario in scenarios {
        let reason = if scenario.mode == ScenarioMode::Session {
            "World sessions in feedback run full validation only; periodic feedback requires scene scenarios"
        } else if scenario.platform.is_some() {
            "Platform scenarios run full validation only"
        } else {
            continue;
        };
        return Err(CliError::new(
            "feedback_validation",
            reason,
            json!({"path":scenario.path}),
        ));
    }
    Ok(())
}

#[cfg(feature = "full-cli")]
fn validation_schema() -> Value {
    json!({
        "description": "Validation policy of every scene run: full (default) or periodic with a complete-world check before each result. Periodic requires scene scenarios without platform.",
        "default": "full",
        "oneOf": [
            {"const": "full"},
            {"type":"object","additionalProperties":false,"required":["periodic"],
             "properties":{"periodic":{"type":"integer","minimum":1,"maximum":MAX_VALIDATION_EVERY}}},
        ],
    })
}

#[cfg(feature = "full-cli")]
pub fn request_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["scenario"],"properties":{
        "scenario":crate::scenario::request_schema(),
        "captures":capture::schema(),
        "timeout_ms":{"type":"integer","minimum":100,"maximum":MAX_TIMEOUT_MS,"description":"Worker deadline in ms; defaults to max(30000, 10000 + ticks * 50) capped at 1800000"},
        "validation":validation_schema()}})
}

#[cfg(feature = "full-cli")]
pub fn batch_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["cases"],"properties":{
        "cases":{"type":"array","minItems":1,"maxItems":MAX_BATCH_CASES,"items":{
            "type":"object","additionalProperties":false,"required":["id","scenario"],"properties":{
                "id":{"type":"string","minLength":1,"maxLength":128},
                "scenario":crate::scenario::request_schema()}}},
        "timeout_ms":{"type":"integer","minimum":100,"maximum":MAX_TIMEOUT_MS,"description":"Worker deadline in ms; defaults to max(30000, 10000 + total_ticks * 50) capped at 1800000"},
        "validation":validation_schema(),
        "compact_passing":{"type":"boolean","default":false,"description":"Collapse passing batch cases to compact summaries while preserving full evidence for failing cases"}}})
}

#[derive(Deserialize, Serialize)]
pub(super) struct WorkerRequest {
    pub(super) project: PathBuf,
    pub(super) inputs: BuildInputs,
    pub(super) executable_hash: String,
    /// Cargo's authoritative output when a macOS worker launches through a verified link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cargo_executable: Option<PathBuf>,
    /// A retained worker can overlap independent reads at each guard boundary.
    #[serde(default)]
    pub(super) published: bool,
    pub(super) cases: Vec<FeedbackCase>,
    pub(super) batch: bool,
    #[serde(default)]
    pub(super) compact_passing: bool,
    pub(super) captures: Vec<FeedbackCapture>,
    /// Absent from a coordinator without this field; the worker then runs Full.
    #[serde(default)]
    pub(super) validation: ValidationPolicy,
    /// Advisory progress file updated by the worker so `debug_timeout` reports
    /// completed ticks and stage to distinguish slow dev runs from hangs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) progress_file: Option<PathBuf>,
}
