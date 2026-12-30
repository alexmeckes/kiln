//! Backwards-compatible re-export facade over [`engine_cli_inspect::discovery`] plus
//! `Project::discover`.

pub use engine_cli_inspect::discovery::*;

use crate::{CliError, project::Project};
use serde_json::Value;

impl Project {
    /// Inspect registered declarations without building or running a game world.
    pub fn discover(&self, request: DiscoveryRequest) -> Result<Value, CliError> {
        request.validate()?;
        if let Some(result) = crate::toolchain::dispatch_read_only(
            self.root(),
            "discover",
            crate::wire_value(&request)?,
        ) {
            return result;
        }
        if !engine_runtime::has_application()
            && crate::scripted_runtime::is_scripted_project(self.root())
        {
            let bytes = {
                let _guard = self.observation_guard()?;
                let path = crate::playtest::resolve_scene_path(self.root(), None)?;
                crate::store::SceneStore::open_for_observation(&self.scene_path(&path)?)?
                    .read_raw_bytes_bounded(crate::store::MAX_DOCUMENT_BYTES)?
            };
            let scene = crate::store::load_scene_model(&bytes)?;
            return discover_scripted_entry(
                &request,
                &scene.model,
                crate::schema::operation_schemas,
                crate::schema::operation_description,
            );
        }
        discover_with_operations(
            &request,
            crate::schema::operation_schemas,
            crate::schema::operation_description,
        )
    }
}
