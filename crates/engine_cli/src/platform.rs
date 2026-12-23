//! Backwards-compatible re-export facade over [`engine_cli_inspect::platform`] plus
//! `Project::platform`.

pub use engine_cli_inspect::platform::*;

use crate::{CliError, project::Project, store::SceneStore, wire_value};
use engine_model::Scene;
use serde_json::Value;

impl Project {
    pub fn platform(&self, request: PlatformRequest) -> Result<Value, CliError> {
        self.platform_read_only(request).map_err(bounded_error)
    }

    fn platform_read_only(&self, request: PlatformRequest) -> Result<Value, CliError> {
        request.validate()?;
        if let Some(result) =
            crate::toolchain::dispatch_read_only(self.root(), "platform", wire_value(&request)?)
        {
            return result;
        }
        let read_scene = |path: &str| -> Result<Scene, CliError> {
            let file = self
                .scene_path(path)
                .map_err(|error| invalid("scene", format!("{}: {}", error.code, error.message)))?;
            let _guard = self.observation_guard()?;
            Ok(SceneStore::open_for_observation(&file)?
                .read_scene_model()?
                .model)
        };
        execute_local(self.root(), &read_scene, request)
    }
}
