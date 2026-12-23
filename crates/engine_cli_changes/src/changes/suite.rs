//! Change-plan admission layered over the shared exact regression-source reader.
use super::{EvaluationCase, MAX_CASES, evaluation};
use crate::{CliError, regression_suite};
pub use regression_suite::SuitePin;
use regression_suite::bound_diagnostic;
use serde_json::json;
use std::path::Path;

pub trait SuitePinExt {
    fn cases(&self, timeout_ms: u64) -> Result<Vec<EvaluationCase>, CliError>;
    fn verify_current(&self, root: &Path) -> Result<(), CliError>;
}

impl SuitePinExt for SuitePin {
    /// Deadline selection can change cost, never which declared assertions or
    /// input frames execute. The enclosing candidate pins the selected deadline.
    fn cases(&self, timeout_ms: u64) -> Result<Vec<EvaluationCase>, CliError> {
        if !(100..=evaluation::MAX_TIMEOUT_MS).contains(&timeout_ms) {
            return Err(CliError::new(
                "invalid_timeout",
                "Each worker deadline must be 100–300000 milliseconds",
                json!({"timeout_ms":timeout_ms}),
            ));
        }
        let cases = self
            .scenarios
            .iter()
            .map(|case| EvaluationCase {
                name: case.name.clone(),
                scenario: case.request.clone(),
                invariants: Vec::new(),
                timeout_ms,
            })
            .collect::<Vec<_>>();
        // An empty declaration is legitimate; preparation must still require at
        // least one case after combining it with explicitly supplied extras.
        if !cases.is_empty() {
            evaluation::validate_cases(&cases)?;
        }
        Ok(cases)
    }

    /// Never replace a pin after a conflict. Invalid or missing current files
    /// are a changed decision basis just as much as well-formed new test data.
    fn verify_current(&self, root: &Path) -> Result<(), CliError> {
        match observe(root) {
            Ok(current) if current.suite_id == self.suite_id => Ok(()),
            Ok(current) => Err(CliError::new(
                "change_suite_conflict",
                "Declared regression sources changed; observe and prepare a new candidate",
                json!({"expected_suite_id":self.suite_id,"actual_suite_id":current.suite_id}),
            )),
            Err(cause) => Err(CliError::new(
                "change_suite_conflict",
                "Declared regression sources no longer match the prepared observation",
                json!({"expected_suite_id":self.suite_id,"cause":cause}),
            )),
        }
    }
}

pub fn observe(root: &Path) -> Result<SuitePin, CliError> {
    observe_sources(root).map_err(bound_diagnostic)
}

pub fn observe_sources(root: &Path) -> Result<SuitePin, CliError> {
    let pin = regression_suite::observe_sources(root).map_err(|mut error| {
        // Preserve the published change API's diagnostics while sharing parsing.
        error.code = match error.code.as_str() {
            "invalid_regression_suite" => "invalid_change_suite".into(),
            "regression_suite_limit" => "change_suite_limit".into(),
            _ => error.code,
        };
        error
    })?;
    if pin.scenarios.len() > MAX_CASES {
        return Err(CliError::new(
            "change_suite_limit",
            "The complete declared suite exceeds the change-plan case limit; no tests were omitted",
            json!({"declared_cases":pin.scenarios.len(),"maximum_cases":MAX_CASES}),
        ));
    }
    pin.cases(crate::debug::types::timeout_default())?;
    Ok(pin)
}
