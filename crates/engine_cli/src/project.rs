//! Project operations shared by CLI, HTTP, and MCP transports.
mod assets;
mod export;
mod inspect;
pub(crate) mod package;
#[cfg(test)]
mod tests;

pub(crate) use assets::AssetValidationCache;
pub use engine_cli_authoring::asset_format::{
    MAX_ASSET_BYTES, MAX_PROJECT_FILES, asset_format, asset_kind, asset_mime, is_asset_id,
    validate_glb,
};
pub use engine_cli_core::{MAX_EXPORT_BYTES, confined_path};
pub(crate) use engine_cli_core::{is_scene_path, relative_string};
pub(crate) use export::{effective_scripted_web_dir, player_payloads};
pub(crate) use inspect::project_inspection;

use crate::store::{ApplyRequest, SceneStore, atomic_write_new};
use crate::{CliError, wire_value};
use engine_legacy::sample_scene;
use engine_model::Scene;
use engine_runtime::{InputFrame, Simulation};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Clone)]
pub struct Project {
    root: PathBuf,
    pub(crate) gameplay_watch: std::sync::Arc<crate::verification::gameplay::WatchOwner>,
}

impl Project {
    pub fn open(path: &Path) -> Result<Self, CliError> {
        let root = fs::canonicalize(path).map_err(|e| CliError::io(path, e))?;
        if !root.is_dir() {
            return Err(CliError::new(
                "invalid_project",
                "Project root must be a directory",
                json!({"path":path}),
            ));
        }
        Ok(Self {
            root,
            gameplay_watch: Default::default(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Byte identity of the manifest, including absence in a loose scene
    /// project. Pair with other source reads under the observation guard.
    pub(crate) fn manifest_revision(&self) -> Result<Option<String>, CliError> {
        if !crate::toolchain::has_manifest(self.root()) {
            return Ok(None);
        }
        let path = confined_path(self.root(), "engine.toml", false)?;
        crate::store::bounded_file_digest(&path, crate::toolchain::MAX_SOURCE_BYTES)
            .map(|(digest, _)| Some(digest))
    }

    pub fn scene_path(&self, relative: &str) -> Result<PathBuf, CliError> {
        require_scene_extension(relative)?;
        confined_path(&self.root, relative, false)
    }

    pub fn schema(&self) -> Result<Value, CliError> {
        if let Some(result) = crate::toolchain::dispatch(&self.root, "schema", json!({})) {
            return result;
        }
        crate::schema::full_schema()
    }

    pub fn apply(&self, relative: &str, request: ApplyRequest) -> Result<Value, CliError> {
        if let Some(result) = crate::toolchain::dispatch(
            &self.root,
            "apply",
            json!({"path":relative,"request":request}),
        ) {
            return result;
        }
        let _guard = self.authored_guard()?;
        SceneStore::open(&self.scene_path(relative)?)?
            .apply_with_validator(request, |scene| self.validate_assets(scene))
    }

    pub(crate) fn apply_local(
        &self,
        relative: &str,
        request: ApplyRequest,
    ) -> Result<Value, CliError> {
        let _guard = self.authored_guard()?;
        SceneStore::open_for_source_builtin(&self.scene_path(relative)?)?
            .apply_source_builtin(request, |scene| self.validate_assets_builtin(scene))
    }

    pub fn undo(
        &self,
        relative: &str,
        transaction: &str,
        request_id: String,
    ) -> Result<Value, CliError> {
        if let Some(result) = crate::toolchain::dispatch(
            &self.root,
            "undo",
            json!({"path":relative,"transaction_id":transaction,"request_id":request_id}),
        ) {
            return result;
        }
        let _guard = self.authored_guard()?;
        SceneStore::open(&self.scene_path(relative)?)?.undo(transaction, request_id)
    }

    pub fn create_scene(&self, relative: &str, template: &str) -> Result<Value, CliError> {
        if let Some(result) = crate::toolchain::dispatch(
            &self.root,
            "create",
            json!({"path":relative,"template":template}),
        ) {
            return result;
        }
        let guard = self.authored_guard()?;
        require_scene_extension(relative)?;
        let path = confined_path(&self.root, relative, true)?;
        let mut scene = match template {
            "arena" => {
                if !cfg!(feature = "bundled-arena") {
                    return Err(CliError::new("template_unavailable", "Arena templates require the bundled-arena feature; use empty or your game content", json!({"template":template})));
                }
                sample_scene()
            },
            "empty" => Scene::from_json(&json!({"schema_version":1,"id":Uuid::new_v4().to_string(),"label":"Untitled scene","entities":{}}).to_string()).map_err(|diagnostics| CliError::new("validation_failed","Empty scene is invalid",json!({"diagnostics":diagnostics})))?,
            _ => return Err(CliError::new("unknown_template","Supported templates are empty and arena",json!({"template":template}))),
        };
        scene.id = Uuid::new_v4().to_string();
        let diagnostics = scene.validate_with_registry(
            &engine_runtime::application_registry().map_err(crate::runtime_error)?,
        );
        if !diagnostics.is_empty() {
            return Err(CliError::new(
                "validation_failed",
                "Template is incompatible with the selected application",
                json!({"diagnostics":diagnostics}),
            ));
        }
        ensure_parents(&self.root, &path)?;
        atomic_write_new(
            &path,
            scene
                .to_pretty_json()
                .map_err(crate::serialization_error)?
                .as_bytes(),
        )?;
        let inspection = self.read_inspection(relative)?;
        drop(guard);
        Ok(inspection.finish(true))
    }

    /// Debug coordination runs outside the selected game's worker process.
    pub fn debug(&self, request: crate::debug::types::DebugRequest) -> Result<Value, CliError> {
        crate::debug::execute(self, request)
    }

    /// Explicit private-native authoring; never selects a paired browser build.
    pub fn native_authoring(
        &self,
        request: crate::toolchain::native_authoring::NativeAuthoringRequest,
    ) -> Result<Value, CliError> {
        crate::toolchain::native_authoring::run(self, request)
    }

    /// Native development feedback deliberately bypasses selected-build dispatch.
    pub fn feedback(
        &self,
        request: crate::toolchain::feedback::FeedbackRequest,
    ) -> Result<Value, CliError> {
        crate::toolchain::feedback::run(self, request)
    }

    /// Compile once and run a bounded batch against one pinned observation.
    pub fn feedback_batch(
        &self,
        request: crate::toolchain::feedback::FeedbackBatchRequest,
    ) -> Result<Value, CliError> {
        crate::toolchain::feedback::run_batch(self, request)
    }

    pub fn scenario(&self, request: crate::scenario::ScenarioRequest) -> Result<Value, CliError> {
        if let Some(result) = crate::toolchain::dispatch(
            &self.root,
            "scenario",
            serde_json::to_value(&request).map_err(crate::serialization_error)?,
        ) {
            return result;
        }
        crate::scenario::run(self, request)
    }

    /// Search a pinned scene and independently verify any generated regression.
    pub fn explore(
        &self,
        request: crate::scenario::explore::ExploreRequest,
    ) -> Result<Value, CliError> {
        crate::scenario::explore::validate(&request)?;
        if !engine_runtime::has_application()
            && let Some(result) = crate::toolchain::dispatch_read_only(
                &self.root,
                "explore",
                crate::wire_value(&request)?,
            )
        {
            return result;
        }
        self.explore_local(request, None)
    }

    pub(crate) fn explore_local(
        &self,
        mut request: crate::scenario::explore::ExploreRequest,
        build: Option<&Value>,
    ) -> Result<Value, CliError> {
        let path = request.scenario.path.clone();
        crate::playtest::with_observed_scene(self, Some(&path), build, |resolved, loaded| {
            request.scenario.path = resolved.to_owned();
            let prepared = crate::scenario::PreparedScenario::from_observed_scene(
                self,
                request.scenario.clone(),
                loaded,
            )?;
            let mut report = crate::scenario::explore::run_prepared(prepared.clone(), request)?;
            crate::verification::gameplay::visual::exploration(
                self,
                build,
                &prepared,
                &mut report,
            )?;
            Ok(report)
        })
    }

    pub fn profile(&self, request: crate::profile::ProfileRequest) -> Result<Value, CliError> {
        request.validate()?;
        if let Some(result) = crate::toolchain::dispatch_read_only(
            &self.root,
            "profile",
            serde_json::to_value(&request).map_err(crate::serialization_error)?,
        ) {
            return result;
        }
        crate::profile::run(self, request)
    }

    pub fn simulate(
        &self,
        relative: &str,
        ticks: u32,
        seed: u64,
        inputs: Vec<InputFrame>,
    ) -> Result<Value, CliError> {
        self.simulate_with_options(relative, ticks, seed, inputs, &[], false)
    }

    pub fn simulate_with_options(
        &self,
        relative: &str,
        ticks: u32,
        seed: u64,
        inputs: Vec<InputFrame>,
        paths: &[String],
        no_checkpoint: bool,
    ) -> Result<Value, CliError> {
        if !paths.is_empty() {
            crate::scenario::ScenarioResponse::Compact {
                paths: paths.to_vec(),
            }
            .validate()?;
        }
        let mut dispatch_args = json!({"path":relative,"ticks":ticks,"seed":seed,"inputs":inputs});
        if !paths.is_empty() {
            dispatch_args["paths"] = json!(paths);
        }
        if no_checkpoint {
            dispatch_args["no_checkpoint"] = json!(true);
        }
        if let Some(result) = crate::toolchain::dispatch(&self.root, "simulate", dispatch_args) {
            return result;
        }
        if ticks > 100_000 || inputs.len() > ticks as usize {
            return Err(CliError::new(
                "tick_limit",
                "Simulation permits at most 100000 ticks and no extra input frames",
                json!({"ticks":ticks,"inputs":inputs.len()}),
            ));
        }
        let guard = self.authored_guard()?;
        let store = SceneStore::open(&self.scene_path(relative)?)?;
        let mut loaded = store.read_scene_model()?;
        let scene_revision = loaded.model.revision();
        drop(store);
        drop(guard);
        self.hydrate_scene_rigs(&mut loaded.model)?;
        let mut simulation = Simulation::new(loaded.model, seed).map_err(crate::runtime_error)?;
        let mut inputs = inputs.into_iter();
        for _ in 0..ticks {
            simulation
                .step(inputs.next().unwrap_or_default())
                .map_err(crate::runtime_error)?;
        }
        let mut result = build_simulate_output(
            &simulation,
            loaded.document_revision,
            scene_revision,
            ticks,
            seed,
            paths,
            no_checkpoint,
        )?;
        result["path"] = json!(relative);
        result["runtime_catalog"] = simulation.catalog();
        Ok(result)
    }
}

/// Shared output builder for CLI (`engine simulate`), project, and MCP simulation.
/// When `paths` is non-empty, reads targeted pointers + streaming `state_hash()` instead
/// of materializing the full snapshot DOM; when `no_checkpoint` is true, omits `checkpoint`.
pub(crate) fn build_simulate_output(
    simulation: &Simulation,
    document_revision: String,
    scene_revision: String,
    ticks: u32,
    seed: u64,
    paths: &[String],
    no_checkpoint: bool,
) -> Result<Value, CliError> {
    let mut result = json!({
        "document_revision": document_revision,
        "scene_revision": scene_revision,
        "ticks": ticks,
        "seed": seed,
    });
    if paths.is_empty() {
        // Preserve the typed serializer's shortest round-trip f32 numbers.
        // Direct conversion into Value widens them to f64 before formatting,
        // producing a different wire representation from the Wasm bridge.
        result["snapshot"] = wire_value(&simulation.try_snapshot().map_err(crate::runtime_error)?)?;
    } else {
        let state_hash = simulation
            .engine()
            .state_hash()
            .map_err(crate::runtime_error)?;
        let mut cached_hash = Some(state_hash.clone());
        let mut targeted_fields = Vec::with_capacity(paths.len());
        let mut all_targeted = true;
        for path in paths {
            match crate::scenario::read_engine_pointer(simulation.engine(), &mut cached_hash, path)
                .map_err(crate::runtime_error)?
            {
                Some(val) => targeted_fields.push(json!({
                    "path": path,
                    "exists": val.is_some(),
                    "value": val,
                })),
                None => {
                    all_targeted = false;
                    break;
                }
            }
        }
        let fields = if all_targeted {
            targeted_fields
        } else {
            let snapshot = wire_value(
                &simulation
                    .engine()
                    .snapshot()
                    .map_err(crate::runtime_error)?,
            )?;
            paths
                .iter()
                .map(|path| {
                    let val = snapshot.pointer(path);
                    json!({
                        "path": path,
                        "exists": val.is_some(),
                        "value": val,
                    })
                })
                .collect()
        };
        result["state_hash"] = Value::String(state_hash);
        result["fields"] = Value::Array(fields);
    }
    if !no_checkpoint {
        result["checkpoint"] =
            wire_value(&simulation.try_checkpoint().map_err(crate::runtime_error)?)?;
    }
    Ok(result)
}

fn ensure_parents(root: &Path, path: &Path) -> Result<(), CliError> {
    let parent = path
        .parent()
        .ok_or_else(|| CliError::new("invalid_path", "Path has no parent", json!({})))?;
    let relative = parent.strip_prefix(root).map_err(|_| {
        CliError::new(
            "path_outside_project",
            "Parent is outside project",
            json!({}),
        )
    })?;
    let mut current = root.to_path_buf();
    for part in relative.components() {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.is_dir() => (),
            Ok(_) => {
                return Err(CliError::new(
                    "invalid_path",
                    "Parent must be a real directory",
                    json!({"path":current}),
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(|e| CliError::io(&current, e))?
            }
            Err(e) => return Err(CliError::io(&current, e)),
        }
    }
    Ok(())
}

fn require_scene_extension(relative: &str) -> Result<(), CliError> {
    if is_scene_path(Path::new(relative)) {
        Ok(())
    } else {
        Err(CliError::new(
            "invalid_scene_path",
            "Scene paths must end in .scene.json or be named scene.json",
            json!({"path":relative}),
        ))
    }
}

pub(crate) fn collect_files(
    root: &Path,
    directory: &Path,
    files: &mut Vec<PathBuf>,
    project: bool,
) -> Result<(), CliError> {
    let mut entries = fs::read_dir(directory)
        .map_err(|e| CliError::io(directory, e))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| CliError::io(directory, e))?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.')
            || matches!(
                name.as_str(),
                "target" | "node_modules" | "dist" | "exports" | "test-results"
            )
        {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|e| CliError::io(&entry.path(), e))?;
        if kind.is_symlink() {
            if !project {
                return Err(CliError::new(
                    "web_symlink",
                    "Export web bundle cannot contain symlinks",
                    json!({"path":entry.path()}),
                ));
            }
            continue;
        }
        if kind.is_dir() {
            // Published copies preserve scene UUIDs; do not present them as source documents.
            if project
                && fs::symlink_metadata(entry.path().join("export-manifest.json"))
                    .is_ok_and(|metadata| metadata.is_file())
            {
                continue;
            }
            if entry
                .path()
                .strip_prefix(root)
                .unwrap()
                .components()
                .count()
                > 32
            {
                return Err(CliError::new(
                    "depth_limit",
                    "Project nesting exceeds 32 levels",
                    json!({}),
                ));
            }
            collect_files(root, &entry.path(), files, project)?;
        } else if kind.is_file() {
            files.push(entry.path());
            if files.len() > MAX_PROJECT_FILES {
                return Err(CliError::new(
                    "file_limit",
                    "Project scan exceeds 10000 files",
                    json!({}),
                ));
            }
        }
    }
    Ok(())
}
