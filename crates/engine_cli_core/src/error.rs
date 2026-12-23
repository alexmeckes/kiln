//! Structured CLI error type and shared JSON/runtime error constructors.

use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Debug, Serialize)]
pub struct CliError {
    pub code: String,
    pub message: String,
    pub details: Value,
}

impl CliError {
    pub fn new(code: &str, message: impl Into<String>, details: Value) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details,
        }
    }

    pub fn io(path: &Path, error: std::io::Error) -> Self {
        Self::new("io_error", error.to_string(), json!({ "path": path }))
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CliError {}

pub fn serialization_error(error: serde_json::Error) -> CliError {
    CliError::new("serialization_error", error.to_string(), Value::Null)
}

pub fn wire_value(value: &impl Serialize) -> Result<Value, CliError> {
    let bytes = serde_json::to_vec(value).map_err(serialization_error)?;
    serde_json::from_slice(&bytes).map_err(serialization_error)
}

pub fn runtime_error(error: String) -> CliError {
    CliError::new("simulation_error", error, Value::Null)
}
