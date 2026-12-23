//! Serialized debugger contracts, bounded query projections, worker supervision,
//! and isolated worker execution extracted from `engine_cli`.

pub mod process;
pub mod query;
pub mod schema;
pub mod types;
pub mod worker;

use crate::CliError;
use serde_json::json;

pub fn error(code: &str, message: impl Into<String>) -> CliError {
    CliError::new(code, message, json!({}))
}

pub fn valid_uuid(id: &str) -> Result<(), CliError> {
    if uuid::Uuid::parse_str(id).is_err() || id.len() != 36 {
        return Err(error(
            "invalid_debug_id",
            "Debug IDs must be canonical UUID strings",
        ));
    }
    Ok(())
}
