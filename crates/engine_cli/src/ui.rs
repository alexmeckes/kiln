//! Backwards-compatible re-export facade over [`engine_cli_authoring::ui`].
pub use engine_cli_authoring::ui::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    pub fn ui_layout(&self, request: UiQueryRequest) -> Result<Value, CliError> {
        engine_cli_authoring::ui::ui_layout(self, request)
    }

    pub fn ui_layout_batch(&self, request: UiBatchRequest) -> Result<Value, CliError> {
        engine_cli_authoring::ui::ui_layout_batch(self, request)
    }

    #[doc(hidden)]
    pub fn verify_ui_batch_documents(&self, request: &UiBatchRequest) -> Result<(), CliError> {
        engine_cli_authoring::ui::verify_ui_batch_documents(self, request)
    }
}
