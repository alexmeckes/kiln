use crate::{
    CliError, self_teach,
    store::{SceneStore, catalog_revision, read_bounded},
};
use engine_runtime::Simulation;
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn relative_scene_text(scene: &Path) -> Result<&str, CliError> {
    scene.to_str().ok_or_else(|| {
        CliError::new(
            "invalid_path",
            "Project-relative scene path must be valid Unicode",
            json!({}),
        )
    })
}

/// Shared inspection envelope; discovery may omit expensive runtime composition.
/// An authored scene and its original guards travel together after source admission.
pub(crate) struct SceneInspection {
    model: engine_model::Scene,
    report: Value,
}

impl SceneInspection {
    pub(crate) fn read(store: &SceneStore, display_path: &Path) -> Result<Self, CliError> {
        let loaded = store.read_scene()?;
        let report = json!({
            "path": display_path,
            "document_id": loaded.document_id,
            "document_revision": loaded.document_revision,
            "scene_revision": loaded.model.revision(),
            "validation_catalog": catalog_revision(),
            "scene": loaded.value,
        });
        Ok(Self {
            model: loaded.model,
            report,
        })
    }

    /// Startup executes trusted game code. Call after releasing all source guards.
    pub(crate) fn finish(mut self, include_runtime: bool) -> Value {
        if include_runtime {
            match Simulation::new(self.model, 1) {
                Ok(simulation) => {
                    if let Ok(plan) = engine_runtime::schedule_telemetry::summarize_engine_schedule(
                        simulation.engine(),
                    ) {
                        self.report["schedule_plan"] = json!(plan);
                    }
                    self.report["runtime_catalog"] = simulation.catalog();
                }
                Err(error) => self.report["runtime_diagnostic"] = json!(error),
            }
        }
        self.report
    }
}

pub(super) fn inspect_scene(scene: &Path, include_runtime: bool) -> Result<Value, CliError> {
    let inspection = {
        let store = if include_runtime {
            SceneStore::open(scene)?
        } else {
            SceneStore::open_for_observation(scene)?
        };
        SceneInspection::read(&store, store.scene_path())?
    };
    Ok(inspection.finish(include_runtime))
}

pub(crate) fn read_request_bytes_for_project(
    project: &Path,
    path: &Path,
    max_bytes: u64,
) -> Result<Vec<u8>, CliError> {
    if path.is_relative()
        && path != Path::new("-")
        && !path.exists()
        && !path
            .to_str()
            .is_some_and(|s| s.trim_start().starts_with(['{', '[']))
    {
        let candidate = project.join(path);
        if candidate.is_file() {
            return read_bounded(&candidate, max_bytes);
        }
    }
    read_request_bytes(path, max_bytes)
}

pub(super) fn read_request_bytes(path: &Path, max_bytes: u64) -> Result<Vec<u8>, CliError> {
    if path == Path::new("-") {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::io::stdin()
            .take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| CliError::io(path, error))?;
        if bytes.len() as u64 > max_bytes {
            return Err(CliError::new(
                "size_limit",
                "Stdin request exceeds its maximum size",
                json!({ "path": "-", "maximum": max_bytes }),
            ));
        }
        return Ok(bytes);
    }
    if let Some(text) = path.to_str() {
        let trimmed = text.trim_start();
        if (trimmed.starts_with('{') || trimmed.starts_with('[')) && !path.exists() {
            let bytes = text.as_bytes();
            if bytes.len() as u64 > max_bytes {
                return Err(CliError::new(
                    "size_limit",
                    "Inline JSON request exceeds its maximum size",
                    json!({ "maximum": max_bytes }),
                ));
            }
            return Ok(bytes.to_vec());
        }
    }
    read_bounded(path, max_bytes)
}

pub(crate) fn request_deserialization_error(
    code: &str,
    operation: &str,
    error: impl std::fmt::Display,
) -> CliError {
    request_deserialization_error_with_tool(code, operation, None, error)
}

pub(crate) fn request_deserialization_error_with_tool(
    code: &str,
    operation: &str,
    tool: Option<&str>,
    error: impl std::fmt::Display,
) -> CliError {
    let mut details = json!({
        "operation": operation,
        "discover": {
            "operation": "get",
            "kind": "operation",
            "name": operation
        },
        "working_example": self_teach::working_example_for_operation(operation, tool)
    });
    if let Some(cli_ex) = self_teach::cli_example_for_command(operation) {
        details["cli_example"] = json!(cli_ex);
    }
    if let Some(tool) = tool {
        details["tool"] = json!(tool);
    }
    CliError::new(code, error.to_string(), details)
}
