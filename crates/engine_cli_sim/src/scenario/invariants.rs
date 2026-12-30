//! Time-local gameplay expectations, evaluated on immutable scenario boundaries.
//! They never modify simulation state or quarantine an otherwise valid world.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const MAX_INVARIANTS: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invariant {
    pub name: String,
    /// Start observing at this input boundary (zero includes initial state).
    #[serde(default)]
    pub from: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<Assertion>,
    pub check: Assertion,
}

pub fn validate(rules: &[Invariant], ticks: u32) -> Result<(), CliError> {
    let invalid = |reason: &str| CliError::new("invalid_invariant", reason, json!({}));
    if rules.len() > MAX_INVARIANTS {
        return Err(invalid("At most 32 invariants are supported"));
    }
    let mut names = BTreeSet::new();
    for rule in rules {
        if rule.name.is_empty()
            || rule.name.len() > 64
            || !rule
                .name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            || !names.insert(&rule.name)
        {
            return Err(invalid(
                "Invariant names must be unique, 1..64 ASCII letters, digits, '.', '-' or '_'",
            ));
        }
        if rule.from > ticks {
            return Err(invalid("Invariant from must be within the input tape"));
        }
        for check in rule.when.iter().chain([&rule.check]) {
            validate_assertions(std::slice::from_ref(check))?;
            if check.path.len() > 512
                || check.other.as_ref().is_some_and(|path| path.len() > 512)
                || check
                    .value
                    .as_ref()
                    .map(response::encoded_bytes)
                    .transpose()?
                    .unwrap_or(0)
                    > 2048
            {
                return Err(invalid(
                    "Invariant pointers are limited to 512 bytes and operands to 2048 bytes",
                ));
            }
        }
    }
    Ok(())
}

#[cfg(feature = "full")]
pub fn schema(assertion: &Value) -> Value {
    json!({"type":"array","maxItems":MAX_INVARIANTS,
        "description":"Check named expectations after controls at every input boundary, including the initial and final states.",
        "items":{"type":"object","additionalProperties":false,"required":["name","check"],
        "properties":{"name":{"type":"string","pattern":"^[A-Za-z0-9._-]{1,64}$"},
        "from":{"type":"integer","minimum":0,"maximum":100000,"default":0},
        "when":assertion,"check":assertion}}})
}

/// First failure plus aggregate counts, bounded independently of tape length.
#[derive(Default, Debug, PartialEq)]
pub(crate) struct Boundary {
    pub checks: u32,
    pub failures: u32,
    pub first: Option<Value>,
}

pub(super) struct Reader<'a> {
    runtime: &'a ScenarioRuntime,
    session_hash: Option<String>,
    active_hash: Option<String>,
    snapshot: Option<Value>,
}

impl<'a> Reader<'a> {
    pub(super) fn new(runtime: &'a ScenarioRuntime) -> Self {
        Self {
            runtime,
            session_hash: None,
            active_hash: None,
            snapshot: None,
        }
    }

    pub(super) fn evaluate(&mut self, check: &Assertion) -> Result<Value, CliError> {
        let checks = std::slice::from_ref(check);
        if self.snapshot.is_none() {
            if let Some(mut rows) = evaluate_live_assertions(checks, false, |path| {
                self.runtime
                    .read_pointer(&mut self.session_hash, &mut self.active_hash, path)
            })
            .map_err(crate::runtime_error)?
            {
                return Ok(rows.pop().expect("one assertion"));
            }
            self.snapshot = Some(match self.runtime {
                ScenarioRuntime::Scene(s) => {
                    wire_value(&s.engine().snapshot().map_err(crate::runtime_error)?)?
                }
                ScenarioRuntime::Session(s) => {
                    wire_value(&s.snapshot().map_err(crate::runtime_error)?)?
                }
            });
        }
        Ok(
            evaluate_assertions(self.snapshot.as_ref().unwrap(), checks, false)
                .pop()
                .unwrap(),
        )
    }
}

pub(crate) fn observe(
    runtime: &ScenarioRuntime,
    rules: &[Invariant],
    at: u32,
) -> Result<Boundary, CliError> {
    let mut result = Boundary::default();
    let mut reader = Reader::new(runtime);
    for rule in rules.iter().filter(|rule| at >= rule.from) {
        let mut missing_guard = None;
        if let Some(when) = &rule.when {
            let condition = reader.evaluate(when)?;
            // A misspelled guard must not turn a check into a silent pass.
            // Use an explicit 'exists' guard for optional entities.
            if !matches!(when.op, Operator::Exists)
                && (condition["actual_exists"] != true || condition["other_exists"] == false)
            {
                missing_guard = Some(condition);
            } else if condition["passed"] != true {
                continue;
            }
        }
        result.checks += 1;
        let (phase, mut assertion) = match missing_guard {
            Some(row) => ("when", row),
            None => ("check", reader.evaluate(&rule.check)?),
        };
        if assertion["passed"] != true {
            result.failures += 1;
            if result.first.is_none() {
                for key in ["actual", "expected"] {
                    let bytes = response::encoded_bytes(&assertion[key])?;
                    if bytes > 2048 {
                        assertion.as_object_mut().unwrap().remove(key);
                        assertion["omitted"][key] = json!({"encoded_bytes":bytes});
                    }
                }
                result.first = Some(json!({"name":rule.name, "input_boundary":at,
                    "tick":runtime.tick_value(),"phase":phase,"assertion":assertion}));
            }
        }
    }
    Ok(result)
}

#[derive(Default)]
pub(crate) struct Monitor {
    counts: Boundary,
    boundaries: u32,
    trace: Sha256,
    divergence: Option<u32>,
}

impl Monitor {
    pub(crate) fn sample(
        &mut self,
        request: &ScenarioRequest,
        at: u32,
        run: &ScenarioRun,
        restored: Option<&ScenarioRun>,
    ) -> Result<(), CliError> {
        let sample = observe(&run.runtime, &request.invariants, at)?;
        let hash = run.runtime.state_hash().map_err(crate::runtime_error)?;
        self.trace.update(hash.as_bytes());
        self.boundaries += 1;
        if let Some(restored) = restored
            && self.divergence.is_none()
            && (hash
                != restored
                    .runtime
                    .state_hash()
                    .map_err(crate::runtime_error)?
                || sample != observe(&restored.runtime, &request.invariants, at)?)
        {
            self.divergence = Some(at);
        }
        self.counts.failures += sample.failures;
        self.counts.checks += sample.checks;
        if self.counts.first.is_none() {
            self.counts.first = sample.first;
        }
        Ok(())
    }

    pub(crate) fn finish(self, request: &ScenarioRequest, run: &mut ScenarioRun) {
        run.metadata["invariants"] = json!({
            "passed": self.counts.failures == 0 && self.boundaries == request.ticks + 1,
            "rules": request.invariants.len(), "boundaries": self.boundaries,
            "checks": self.counts.checks,"failures": self.counts.failures,
            "first_failure":self.counts.first,"restore_divergence":self.divergence,
            "state_trace_sha256":format!("{:x}",self.trace.finalize())
        });
    }
}
