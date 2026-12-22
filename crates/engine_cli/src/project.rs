//! Project operations shared by CLI, HTTP, and MCP transports.
pub(crate) mod package;
use crate::export::WebShell;
use crate::store::{
    ApplyRequest, LoadedSceneModel, SceneStore, atomic_write_new, catalog_revision, digest,
    json_digest, read_bounded,
};
use crate::{Cli, CliError, Command, execute, wire_value};
use engine_legacy::sample_scene;
use engine_model::Scene;
use engine_runtime::{InputFrame, Simulation};
use package::Destination;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;

pub const MAX_ASSET_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_PROJECT_FILES: usize = 10_000;
pub const MAX_EXPORT_BYTES: usize = 256 * 1024 * 1024;
const ASSET_EXTENSIONS: [&str; 14] = [
    "glb",
    "png",
    "jpg",
    "wav",
    "flac",
    "mp3",
    "aac",
    "opus",
    "audio",
    "material",
    "tile",
    "terrain",
    "instances",
    "rig",
];

fn describe_scene(path: &str, loaded: LoadedSceneModel) -> Value {
    let world_root = loaded
        .model
        .entities
        .values()
        .any(|entity| entity.components.contains_key(engine_features::WORLD));
    json!({
        "path": path,
        "valid": true,
        "world_root": world_root,
        "document_id": loaded.document_id,
        "label": loaded.model.label,
        "document_revision": loaded.document_revision,
        "scene_revision": loaded.model.revision(),
    })
}

#[derive(Clone)]
pub struct Project {
    root: PathBuf,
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
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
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

    pub fn inspect(&self, relative: &str) -> Result<Value, CliError> {
        self.inspect_with_runtime(relative, true)
    }

    pub fn inspect_filtered(
        &self,
        relative: &str,
        source_only: bool,
        summary: bool,
        entity_ids: &[String],
    ) -> Result<Value, CliError> {
        if source_only && summary {
            return self.inspect_source_summary(relative, entity_ids);
        }
        let report = if source_only {
            self.inspect_source(relative)?
        } else {
            self.inspect(relative)?
        };
        Ok(project_inspection(report, summary, entity_ids))
    }

    fn inspect_source_summary(
        &self,
        relative: &str,
        entity_ids: &[String],
    ) -> Result<Value, CliError> {
        if let Some(result) = crate::toolchain::dispatch_read_only(
            &self.root,
            "inspect_source",
            json!({"path":relative}),
        ) {
            match result {
                Err(error) if error.code == "build_not_fresh" => {
                    let loaded = {
                        let _guard = self.observation_guard()?;
                        SceneStore::open_for_observation(&self.scene_path(relative)?)?
                            .read_source_scene_model()?
                    };
                    let report = json!({
                        "path": relative,
                        "scope": "authored_source_without_startup",
                        "read_only": true,
                        "document_id": loaded.document_id,
                        "document_revision": loaded.document_revision,
                        "scene_revision": loaded.model.revision(),
                        "validation_catalog": null,
                        "registry_validation": {
                            "status": "not_performed",
                            "reason": "build_not_fresh"
                        },
                    });
                    return Ok(summarize_scene_model(report, &loaded.model, entity_ids));
                }
                result => return Ok(project_inspection(result?, true, entity_ids)),
            }
        }
        let observed = self.observe_authoring_scene(relative)?;
        let mut response = observed.response(relative, "authored_source_without_startup");
        response["registry_validation"] = json!({"status": "passed"});
        Ok(summarize_scene_model(response, &observed.model, entity_ids))
    }

    // Both modes recover pending authored work and validate the selected game's
    // components. Only full inspection needs startup and the live runtime catalog.
    pub(crate) fn inspect_with_runtime(
        &self,
        relative: &str,
        include_runtime: bool,
    ) -> Result<Value, CliError> {
        if let Some(result) = crate::toolchain::dispatch(
            &self.root,
            "inspect",
            json!({"path":relative, "include_runtime":include_runtime}),
        ) {
            return result;
        }
        let inspection = {
            let _guard = self.authored_guard()?;
            self.read_inspection(relative)?
        };
        Ok(inspection.finish(include_runtime))
    }

    /// Read once while the caller owns the project guard. Creation and inspection
    /// both return the revision they admitted, even if an edit lands during startup.
    fn read_inspection(&self, relative: &str) -> Result<crate::SceneInspection, CliError> {
        let store = SceneStore::open(&self.scene_path(relative)?)?;
        crate::SceneInspection::read(&store, Path::new(relative))
    }

    /// Original authored observation without build, recovery or game startup.
    pub fn inspect_source(&self, relative: &str) -> Result<Value, CliError> {
        if let Some(result) = crate::toolchain::dispatch_read_only(
            &self.root,
            "inspect_source",
            json!({"path":relative}),
        ) {
            match result {
                // Source discovery must remain usable before an application's
                // first build and after code changes. Never validate custom
                // components using this host's unrelated bundled registry.
                Err(error) if error.code == "build_not_fresh" => {
                    let loaded = {
                        let _guard = self.observation_guard()?;
                        SceneStore::open_for_observation(&self.scene_path(relative)?)?
                            .read_source_scene()?
                    };
                    return Ok(json!({
                        "path": relative,
                        "scope": "authored_source_without_startup",
                        "read_only": true,
                        "document_id": loaded.document_id,
                        "document_revision": loaded.document_revision,
                        "scene_revision": loaded.model.revision(),
                        "scene": loaded.value,
                        "validation_catalog": null,
                        "registry_validation": {
                            "status": "not_performed",
                            "reason": "build_not_fresh"
                        },
                    }));
                }
                result => return result,
            }
        }
        let (observed, source) = self.observe_authoring_document(relative)?;
        let mut response = observed.response(relative, "authored_source_without_startup");
        response["scene"] = source;
        response["registry_validation"] = json!({"status": "passed"});
        Ok(response)
    }

    pub fn describe(&self) -> Result<Value, CliError> {
        if let Some(result) = crate::toolchain::dispatch(&self.root, "project", json!({})) {
            return result;
        }
        let _guard = self.authored_guard()?;
        let mut files = Vec::new();
        collect_files(&self.root, &self.root, &mut files, true)?;
        let mut scenes = Vec::new();
        for path in files.into_iter().filter(|path| is_scene_path(path)) {
            if scenes.len() >= 256 {
                return Err(CliError::new(
                    "scene_limit",
                    "Project discovery is limited to 256 scenes",
                    json!({}),
                ));
            }
            let name = relative_string(&self.root, &path)?;
            // Keep the same scene validation and recovery rules as source inspection.
            // Listing only needs the document summary; it never returns a per-scene catalog.
            let observed =
                SceneStore::open_for_observation(&path).and_then(|store| store.read_scene_model());
            match observed {
                Ok(loaded) => scenes.push(describe_scene(&name, loaded)),
                Err(error) => scenes.push(json!({"path":name,"valid":false,"error":error})),
            }
        }
        let revision = json_digest(&scenes).expect("scene list JSON");
        let application = if crate::toolchain::has_manifest(&self.root) {
            Some(crate::toolchain::manifest(&self.root)?.1)
        } else {
            None
        };
        Ok(json!({
            "manifest":application,"entry_scene":application.as_ref().map(|manifest| &manifest.entry_scene),
            "build":if application.is_some(){Some(crate::toolchain::status(&self.root)?)}else{None},
            "project_id":digest(self.root.as_os_str().as_encoded_bytes()),
            "name":self.root.file_name().unwrap_or_default().to_string_lossy(),"project_revision":revision,
            "scenes":scenes,"assets":self.assets()?,"capabilities":execute(Cli{command:Command::Capabilities})?,
            "revision_scope":"digest_of_discovered_scene_observations_under_project_lock",
            "project_identity_scope":"sha256_of_canonical_root_path_bytes"
        }))
    }

    /// Compact, strictly read-only project bootstrap summary: never compiles Cargo,
    /// never runs startup, omits the static 60+ KiB capabilities schema dump, and
    /// bundles build status, scenes (with entity counts), test suite, and counts.
    pub fn describe_summary(&self) -> Result<Value, CliError> {
        let _guard = self.observation_guard()?;
        let mut files = Vec::new();
        collect_files(&self.root, &self.root, &mut files, true)?;
        let mut scenes = Vec::new();
        let mut prefab_count = 0usize;
        for path in files {
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".prefab.json"))
            {
                prefab_count += 1;
                continue;
            }
            if !is_scene_path(&path) {
                continue;
            }
            if scenes.len() >= 256 {
                return Err(CliError::new(
                    "scene_limit",
                    "Project discovery is limited to 256 scenes",
                    json!({}),
                ));
            }
            let name = relative_string(&self.root, &path)?;
            let observed = SceneStore::open_for_observation(&path)
                .and_then(|store| store.read_source_scene_model());
            match observed {
                Ok(loaded) => {
                    let entity_count = loaded.model.entities.len();
                    let mut scene = describe_scene(&name, loaded);
                    scene["entity_count"] = json!(entity_count);
                    scenes.push(scene);
                }
                Err(error) => scenes.push(json!({"path": name, "valid": false, "error": error})),
            }
        }
        let revision = json_digest(&scenes).expect("scene list JSON");
        let has_manifest = crate::toolchain::has_manifest(&self.root);
        let application = if has_manifest {
            Some(crate::toolchain::manifest(&self.root)?.1)
        } else {
            None
        };
        let build = if has_manifest {
            Some(crate::toolchain::status(&self.root)?)
        } else {
            None
        };
        let test_suite = if has_manifest {
            Some(match self.verification_suite() {
                Ok(suite) => {
                    let cases: Vec<Value> = suite["cases"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|case| {
                            json!({
                                "name": case["name"],
                                "path": case["path"],
                            })
                        })
                        .collect();
                    json!({
                        "suite_id": suite["suite_id"],
                        "case_count": suite["case_count"],
                        "cases": cases,
                    })
                }
                Err(error) => json!({"error": error}),
            })
        } else {
            None
        };
        let asset_count = self.asset_count()?;
        Ok(json!({
            "summary": true,
            "read_only": true,
            "manifest": application,
            "entry_scene": application.as_ref().map(|manifest| &manifest.entry_scene),
            "build": build,
            "project_id": digest(self.root.as_os_str().as_encoded_bytes()),
            "name": self.root.file_name().unwrap_or_default().to_string_lossy(),
            "project_revision": revision,
            "scenes": scenes,
            "test_suite": test_suite,
            "asset_count": asset_count,
            "prefab_count": prefab_count,
        }))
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

    /// Import the same confined, project-local source used by CLI and MCP.
    /// Content addressing makes repeated imports of identical bytes idempotent.
    pub fn import_asset_path(&self, relative: &str) -> Result<Value, CliError> {
        let path = confined_path(&self.root, relative, false)?;
        self.import_asset(&read_bounded(&path, MAX_ASSET_BYTES)?)
    }

    pub fn import_asset(&self, bytes: &[u8]) -> Result<Value, CliError> {
        let _guard = self.authored_guard()?;
        let (extension, mime) = asset_format(bytes)?;
        if extension == "material" {
            let program = crate::material::parse_program(bytes)?;
            crate::material::texture_dependencies(&program, |id| self.asset_bytes(id))?;
        }
        if extension == "audio" {
            crate::audio_assets::dependencies(bytes, |id| self.asset_bytes(id))?;
        }
        let asset_id = digest(bytes);
        let relative = format!("assets/{asset_id}.{extension}");
        let path = confined_path(&self.root, &relative, true)?;
        ensure_parents(&self.root, &path)?;
        match atomic_write_new(&path, bytes) {
            Ok(()) => (),
            Err(error) if error.code == "output_exists" => {
                let existing = read_bounded(
                    &confined_path(&self.root, &relative, false)?,
                    MAX_ASSET_BYTES,
                )?;
                if digest(&existing) != asset_id {
                    return Err(CliError::new(
                        "asset_corrupt",
                        "Existing asset bytes do not match their content ID",
                        json!({"asset_id":asset_id}),
                    ));
                }
            }
            Err(error) => return Err(error),
        }
        Ok(
            json!({"asset_id":asset_id,"path":relative,"url":format!("/assets/{asset_id}.{extension}"),"content_url":format!("/assets/{asset_id}"),"mime":mime,"kind":asset_kind(extension),"extension":extension,"bytes":bytes.len()}),
        )
    }

    pub fn assets(&self) -> Result<Vec<Value>, CliError> {
        let _guard = self.authored_guard()?;
        let path = self.root.join("assets");
        if !path.exists() {
            return Ok(Vec::new());
        }
        let path = confined_path(&self.root, "assets", false)?;
        let mut assets = Vec::new();
        for entry in fs::read_dir(&path).map_err(|e| CliError::io(&path, e))? {
            let entry = entry.map_err(|e| CliError::io(&path, e))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some((id, extension)) = name
                .rsplit_once('.')
                .filter(|(id, extension)| is_asset_id(id) && ASSET_EXTENSIONS.contains(extension))
            {
                let metadata = fs::symlink_metadata(entry.path())
                    .map_err(|e| CliError::io(&entry.path(), e))?;
                if !metadata.is_file() {
                    continue;
                }
                assets.push(json!({"asset_id":id,"path":format!("assets/{name}"),"url":format!("/assets/{name}"),"content_url":format!("/assets/{id}"),"extension":extension,"mime":asset_mime(extension),"kind":asset_kind(extension),"bytes":metadata.len()}));
                if assets.len() > 2048 {
                    return Err(CliError::new(
                        "asset_limit",
                        "Asset listing is limited to 2048 entries",
                        json!({}),
                    ));
                }
            }
        }
        assets.sort_by(|a, b| a["asset_id"].as_str().cmp(&b["asset_id"].as_str()));
        Ok(assets)
    }

    /// Count valid content-addressed assets without allocating per-asset JSON objects.
    fn asset_count(&self) -> Result<usize, CliError> {
        let _guard = self.observation_guard()?;
        let path = self.root.join("assets");
        if !path.exists() {
            return Ok(0);
        }
        let path = confined_path(&self.root, "assets", false)?;
        let mut count = 0usize;
        for entry in fs::read_dir(&path).map_err(|e| CliError::io(&path, e))? {
            let entry = entry.map_err(|e| CliError::io(&path, e))?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.rsplit_once('.').is_some_and(|(id, extension)| {
                is_asset_id(id) && ASSET_EXTENSIONS.contains(&extension)
            }) {
                let file_type = entry
                    .file_type()
                    .map_err(|e| CliError::io(&entry.path(), e))?;
                if !file_type.is_file() {
                    continue;
                }
                count += 1;
                if count > 2048 {
                    return Err(CliError::new(
                        "asset_limit",
                        "Asset listing is limited to 2048 entries",
                        json!({}),
                    ));
                }
            }
        }
        Ok(count)
    }

    pub fn asset_bytes(&self, id: &str) -> Result<Vec<u8>, CliError> {
        let _guard = self.authored_guard()?;
        Ok(self.read_verified_asset_locked(id)?.0)
    }

    /// Return verified asset bytes together with its validated extension and MIME
    /// type so HTTP/play adapters avoid running `asset_format` (including full
    /// GLB/JSON parsing) a second time on the same bytes.
    pub(crate) fn asset_bytes_with_format(
        &self,
        id: &str,
    ) -> Result<(Vec<u8>, &'static str, &'static str), CliError> {
        let _guard = self.authored_guard()?;
        self.read_verified_asset_locked(id)
    }

    fn find_asset_relative(&self, id: &str) -> Result<String, CliError> {
        let mut relative = String::with_capacity(7 + id.len() + 10);
        relative.push_str("assets/");
        relative.push_str(id);
        relative.push('.');
        let prefix_len = relative.len();
        let mut disk_path = self.root.join("assets");
        let mut file_name = String::with_capacity(id.len() + 10);
        file_name.push_str(id);
        file_name.push('.');
        let name_prefix_len = file_name.len();
        for extension in ASSET_EXTENSIONS {
            file_name.truncate(name_prefix_len);
            file_name.push_str(extension);
            disk_path.push(&file_name);
            let exists = disk_path.exists();
            disk_path.pop();
            if exists {
                relative.truncate(prefix_len);
                relative.push_str(extension);
                return Ok(relative);
            }
        }
        Err(CliError::new(
            "asset_not_found",
            "Referenced content asset is missing",
            json!({"asset_id":id}),
        ))
    }

    /// Verify via streaming SHA-256 that a previously validated content-addressed
    /// asset on disk still exists, is confined, fits within `MAX_ASSET_BYTES`, and
    /// matches its content ID without retaining a full file buffer or reparsing.
    pub(crate) fn verify_asset_unchanged(&self, id: &str) -> Result<(), CliError> {
        let _guard = self.observation_guard()?;
        if !is_asset_id(id) {
            return Err(CliError::new(
                "invalid_asset_id",
                "Asset ID must be 64 lowercase hexadecimal characters",
                json!({}),
            ));
        }
        let relative = self.find_asset_relative(id)?;
        let path = confined_path(&self.root, &relative, false)?;
        let (actual, _) = crate::store::bounded_file_digest(&path, MAX_ASSET_BYTES)?;
        if actual != id {
            return Err(CliError::new(
                "asset_corrupt",
                "Asset bytes differ from their content ID",
                json!({"asset_id":id}),
            ));
        }
        Ok(())
    }

    fn read_verified_asset_locked(
        &self,
        id: &str,
    ) -> Result<(Vec<u8>, &'static str, &'static str), CliError> {
        if !is_asset_id(id) {
            return Err(CliError::new(
                "invalid_asset_id",
                "Asset ID must be 64 lowercase hexadecimal characters",
                json!({}),
            ));
        }
        let relative = self.find_asset_relative(id)?;
        let bytes = read_bounded(
            &confined_path(&self.root, &relative, false)?,
            MAX_ASSET_BYTES,
        )?;
        if digest(&bytes) != id {
            return Err(CliError::new(
                "asset_corrupt",
                "Asset bytes differ from their content ID",
                json!({"asset_id":id}),
            ));
        }
        let (extension, mime) = asset_format(&bytes)?;
        Ok((bytes, extension, mime))
    }

    pub fn validate_assets(&self, scene: &Scene) -> Result<(), CliError> {
        let _guard = self.authored_guard()?;
        let mut cache = AssetValidationCache::new();
        self.validate_assets_cached(scene, &mut cache)
    }

    fn validate_assets_builtin(&self, scene: &Scene) -> Result<(), CliError> {
        let registry = crate::asset_references::application_registry()?;
        let mut filtered = scene.clone();
        for entity in filtered.entities.values_mut() {
            entity.components.retain(|kind, _| registry.contains(kind));
        }
        let mut cache = AssetValidationCache::new();
        let _ = self.validate_assets_cached_with_registry(&registry, &filtered, &mut cache)?;
        Ok(())
    }

    /// Validate scene assets using an operation-local verified cache while the
    /// caller already holds a project guard, avoiding repeated disk reads,
    /// SHA-256 digests, and GLB/JSON asset parses for shared content IDs.
    pub(crate) fn validate_assets_cached(
        &self,
        scene: &Scene,
        cache: &mut AssetValidationCache,
    ) -> Result<(), CliError> {
        let registry = crate::asset_references::application_registry()?;
        let _ = self.validate_assets_cached_with_registry(&registry, scene, cache)?;
        Ok(())
    }

    fn validate_assets_cached_with_registry(
        &self,
        registry: &engine_model::ComponentRegistry,
        scene: &Scene,
        cache: &mut AssetValidationCache,
    ) -> Result<BTreeSet<String>, CliError> {
        let references = crate::asset_references::scene_references(registry, scene)?;
        let cache = std::cell::RefCell::new(cache);
        let read_asset = |id: &str| cache.borrow_mut().read_bytes(self, id);
        let mut kinds = BTreeMap::new();
        for resolved in &references {
            let reference = &resolved.reference;
            if !kinds.contains_key(&reference.asset_id) {
                let (bytes, format) = cache
                    .borrow_mut()
                    .read_bytes_arc_and_format(self, &reference.asset_id)
                    .map_err(|mut error| {
                        error.details = json!({"cause":error.details,
                            "reference":crate::asset_references::reference_details(resolved)});
                        error
                    })?;
                if format == "material" {
                    let program = crate::material::parse_program(&bytes)?;
                    crate::material::texture_dependencies(&program, read_asset).map_err(
                        |mut error| {
                            error.details = json!({"cause":error.details,
                            "reference":crate::asset_references::reference_details(resolved)});
                            error
                        },
                    )?;
                }
                if format == "audio" {
                    crate::audio_assets::dependencies(&bytes, read_asset)?;
                }
                kinds.insert(reference.asset_id.clone(), asset_kind(format));
            }
            if kinds[&reference.asset_id] != reference.kind.as_str() {
                let mut details = crate::asset_references::reference_details(resolved);
                details["actual"] = json!(kinds[&reference.asset_id]);
                return Err(CliError::new(
                    "asset_kind_mismatch",
                    "Referenced content has the wrong kind for this declared field",
                    details,
                ));
            }
        }
        crate::audio_assets::validate_impulses(scene, read_asset)?;
        crate::character::validate_bindings_with(scene, read_asset)?;
        crate::material::validate_bindings_with(scene, read_asset)?;
        crate::tile_assets::validate(scene, read_asset)?;
        crate::terrain_assets::validate(scene, read_asset)?;
        crate::mesh_lod::validate(scene, &read_asset)?;
        crate::instance_assets::validate(scene, &read_asset)?;
        validate_rig_clips_bindings(scene, &read_asset)?;
        Ok(kinds.into_keys().collect())
    }

    pub(crate) fn validate_assets_with(
        &self,
        scene: &Scene,
        read_asset: impl Fn(&str) -> Result<Vec<u8>, CliError>,
    ) -> Result<(), CliError> {
        let registry = crate::asset_references::application_registry()?;
        let references = crate::asset_references::scene_references(&registry, scene)?;
        let mut kinds = BTreeMap::new();
        for resolved in &references {
            let reference = &resolved.reference;
            if !kinds.contains_key(&reference.asset_id) {
                let bytes = read_asset(&reference.asset_id).map_err(|mut error| {
                    error.details = json!({"cause":error.details,
                        "reference":crate::asset_references::reference_details(resolved)});
                    error
                })?;
                let (format, _) = asset_format(&bytes).map_err(|mut error| {
                    error.details = json!({"cause":error.details,
                        "reference":crate::asset_references::reference_details(resolved)});
                    error
                })?;
                if format == "material" {
                    let program = crate::material::parse_program(&bytes)?;
                    crate::material::texture_dependencies(&program, &read_asset).map_err(
                        |mut error| {
                            error.details = json!({"cause":error.details,
                            "reference":crate::asset_references::reference_details(resolved)});
                            error
                        },
                    )?;
                }
                if format == "audio" {
                    crate::audio_assets::dependencies(&bytes, &read_asset)?;
                }
                kinds.insert(reference.asset_id.clone(), asset_kind(format));
            }
            if kinds[&reference.asset_id] != reference.kind.as_str() {
                let mut details = crate::asset_references::reference_details(resolved);
                details["actual"] = json!(kinds[&reference.asset_id]);
                return Err(CliError::new(
                    "asset_kind_mismatch",
                    "Referenced content has the wrong kind for this declared field",
                    details,
                ));
            }
        }
        crate::audio_assets::validate_impulses(scene, &read_asset)?;
        crate::character::validate_bindings_with(scene, &read_asset)?;
        crate::material::validate_bindings_with(scene, &read_asset)?;
        crate::tile_assets::validate(scene, &read_asset)?;
        crate::terrain_assets::validate(scene, &read_asset)?;
        crate::mesh_lod::validate(scene, &read_asset)?;
        crate::instance_assets::validate(scene, &read_asset)?;
        validate_rig_clips_bindings(scene, &read_asset)?;
        Ok(())
    }

    pub(crate) fn hydrate_scene_rigs(&self, scene: &mut Scene) -> Result<(), CliError> {
        engine_features::rig::hydrate_scene_rig_clips(scene, |id| {
            self.asset_bytes(id).map_err(|e| e.message)
        })
        .map_err(|message| CliError::new("rig_clips", message, json!({})))?;
        Ok(())
    }

    pub(crate) fn hydrate_world_rigs(
        &self,
        bundle: &mut engine_runtime::session::WorldBundle,
    ) -> Result<(), CliError> {
        for scene in bundle.scenes.values_mut() {
            self.hydrate_scene_rigs(scene)?;
        }
        Ok(())
    }
}

fn validate_rig_clips_bindings(
    scene: &Scene,
    read_asset: &impl Fn(&str) -> Result<Vec<u8>, CliError>,
) -> Result<(), CliError> {
    let needs_hydration = scene.entities.values().any(|entity| {
        entity
            .components
            .get(engine_features::RIG)
            .and_then(Value::as_object)
            .is_some_and(|rig| {
                rig.get("clips").is_none_or(Value::is_null)
                    && rig.get("clips_asset").and_then(Value::as_str).is_some()
            })
    });
    if !needs_hydration {
        return Ok(());
    }
    let mut hydrated = scene.clone();
    engine_features::rig::hydrate_scene_rig_clips(&mut hydrated, |id| {
        read_asset(id).map_err(|e| e.message)
    })
    .map_err(|message| CliError::new("rig_clips", message, json!({})))?;
    let registry = crate::asset_references::application_registry()?;
    let diagnostics = hydrated.validate_with_registry(&registry);
    if !diagnostics.is_empty() {
        return Err(CliError::new(
            "rig_clips_validation",
            "Hydrated rig clips failed scene validation",
            json!({"diagnostics": diagnostics}),
        ));
    }
    Ok(())
}

impl Project {
    /// Compatibility entrypoint for the original standalone web package.
    pub fn export(&self, relative: &str, web: &Path, output: &Path) -> Result<Value, CliError> {
        self.export_with_options(
            relative,
            web,
            output,
            crate::export::ExportOptions::default(),
        )
    }

    /// Prepare the existing web payload. Desktop packaging uses this same path,
    /// preserving scene admission, complete worlds and every dormant asset.
    pub(crate) fn export_web_payload(
        &self,
        relative: &str,
        web: &Path,
        output: &Path,
    ) -> Result<Value, CliError> {
        self.export_web_shell(relative, web, output, WebShell::Dev)
    }

    /// The same payload for a chosen web player shell. Only `--target web` selects
    /// `Ship`; packaged targets embed the dev player.
    pub(crate) fn export_web_shell(
        &self,
        relative: &str,
        web: &Path,
        output: &Path,
        shell: WebShell,
    ) -> Result<Value, CliError> {
        let is_scripted = crate::scripted_runtime::is_scripted_project(&self.root);
        let application_build = if crate::toolchain::has_manifest(&self.root) && !is_scripted {
            Some(crate::toolchain::production_build(&self.root)?)
        } else {
            None
        };
        let resolved_web = if is_scripted {
            Some(effective_scripted_web_dir(&self.root, web))
        } else {
            None
        };
        let web = application_build
            .as_ref()
            .and_then(|b| b["web"].as_str())
            .map(Path::new)
            .or(resolved_web.as_deref())
            .unwrap_or(web);
        self.stage_web_build(
            relative,
            web,
            Destination::Directory(output),
            shell,
            application_build.as_ref(),
        )
    }

    pub(crate) fn stage_web_build(
        &self,
        relative: &str,
        web: &Path,
        output: Destination<'_>,
        shell: WebShell,
        application_build: Option<&Value>,
    ) -> Result<Value, CliError> {
        let metadata = application_build.map(export_build_metadata);
        self.stage_export(
            relative,
            output,
            application_build,
            metadata,
            ExportRuntime::Web { web, shell },
        )
    }

    /// Native play's content: the admission and bounds of `export_web_shell`
    /// against `application_build`, without the browser runtime. The running
    /// worker is that build's own artifact; nothing is selected or published.
    pub(crate) fn export_native_content(
        &self,
        relative: &str,
        output: &Path,
        application_build: &Value,
    ) -> Result<Value, CliError> {
        self.stage_export(
            relative,
            Destination::Directory(output),
            Some(application_build),
            Some(application_build.clone()),
            ExportRuntime::Native,
        )
    }

    /// Native content of the bundled application: the same admission and bounds as
    /// its web payload, without reading a web directory.
    pub(crate) fn export_bundled_native_content(
        &self,
        relative: &str,
        output: &Path,
    ) -> Result<Value, CliError> {
        self.stage_export(
            relative,
            Destination::Directory(output),
            None,
            None,
            ExportRuntime::Native,
        )
    }

    /// Shared admission and staging. `build` is the application the running
    /// worker must match; `metadata` is what the manifest records about it.
    fn stage_export(
        &self,
        relative: &str,
        output: Destination<'_>,
        application_build: Option<&Value>,
        build_metadata: Option<Value>,
        runtime: ExportRuntime<'_>,
    ) -> Result<Value, CliError> {
        // Callers compile and dispatch; that must never run under the authored lock.
        let _guard = self.authored_guard()?;
        let store = SceneStore::open(&self.scene_path(relative)?)?;
        let initial = store.read_scene_bytes()?;
        drop(store);
        let world = if crate::world::has_world(&initial.model) {
            Some(self.resolve_world(relative)?)
        } else {
            None
        };
        let loaded = world.as_ref().map_or(&initial, |world| &world.root);
        let scenes: Vec<&Scene> = match &world {
            Some(world) => world.bundle.scenes.values().collect(),
            None => vec![&loaded.model],
        };
        let runtime_catalog = if let Some(world) = &world {
            let mut hydrated = world.bundle.clone();
            self.hydrate_world_rigs(&mut hydrated)?;
            engine_runtime::session::WorldSession::new(hydrated, 1)
                .map_err(|error| CliError::new(&error.code, error.message, error.details))?
                .active()
                .catalog()
        } else {
            let mut hydrated = loaded.model.clone();
            self.hydrate_scene_rigs(&mut hydrated)?;
            Simulation::new(hydrated, 1)
                .map_err(crate::runtime_error)?
                .catalog()
        };
        let authoring_catalog =
            engine_runtime::application_authoring_catalog_shared().map_err(crate::runtime_error)?;
        validate_export_runtime(application_build, &runtime_catalog, &authoring_catalog)?;
        let mut files = match runtime {
            ExportRuntime::Web { web, shell } => {
                let web = fs::canonicalize(web).map_err(|e| CliError::io(web, e))?;
                // Export a positive allowlist. Studio source and service adapters never
                // enter the production package, even if the supplied web root grows.
                player_payloads(&web, shell)?
            }
            ExportRuntime::Native => Vec::new(),
        };
        // A single explicit attribution file is part of the runtime allowlist.
        // Do not recursively copy authoring folders or arbitrary project documents.
        if self
            .root
            .join("CREDITS.md")
            .try_exists()
            .map_err(|e| CliError::io(&self.root, e))?
        {
            let credits = confined_path(&self.root, "CREDITS.md", false)?;
            files.push(("CREDITS.md".into(), credits));
        }
        if let Destination::Directory(output) = output
            && fs::symlink_metadata(output).is_ok()
        {
            return Err(CliError::new(
                "output_exists",
                "Export directory already exists",
                json!({"path":output}),
            ));
        }
        let mut asset_cache = AssetValidationCache::for_export();
        let registry = crate::asset_references::application_registry()?;
        let mut ids = BTreeSet::new();
        for scene in &scenes {
            let direct =
                self.validate_assets_cached_with_registry(&registry, scene, &mut asset_cache)?;
            let cache_cell = std::cell::RefCell::new(&mut asset_cache);
            ids.extend(crate::material::dependency_closure(direct, |id| {
                cache_cell.borrow_mut().read_bytes(self, id)
            })?);
        }
        let world_bytes = world
            .as_ref()
            .map(|world| serde_json::to_vec(&world.bundle))
            .transpose()
            .map_err(crate::serialization_error)?;
        // Only the shipping browser shell consumes platform settings; the dev
        // player and native play read none.
        let platform = match runtime {
            ExportRuntime::Web {
                shell: WebShell::Ship,
                ..
            } => crate::export::web_platform::payload(
                &self.root,
                &runtime_catalog,
                application_build,
            )?,
            ExportRuntime::Web {
                shell: WebShell::Dev,
                ..
            }
            | ExportRuntime::Native => None,
        };
        let mut export_bytes = loaded.bytes.len();
        let mut scene_bytes = loaded.bytes.len();
        if let Some(bytes) = &world_bytes {
            account_export_bytes(&mut export_bytes, bytes.len())?;
            scene_bytes = scene_bytes.saturating_add(bytes.len());
        }
        let mut assets = Vec::with_capacity(ids.len());
        let mut asset_bytes = 0usize;
        for id in &ids {
            let (bytes, extension, mime) = asset_cache.take_asset(self, id)?;
            asset_bytes = asset_bytes.saturating_add(bytes.len());
            account_export_bytes(&mut export_bytes, bytes.len().saturating_mul(2))?;
            assets.push((id.clone(), bytes, extension, mime));
        }
        drop(asset_cache);
        let mut writer = output.begin()?;
        let mut payloads = Vec::new();
        let mut wasm_raw_bytes: Option<usize> = None;
        let mut web_payload_bytes = 0usize;
        let mut platform_bytes = 0usize;
        if let Some(bytes) = platform {
            platform_bytes = bytes.len();
            account_export_bytes(&mut export_bytes, bytes.len())?;
            writer.document("platform.json", &bytes)?;
            payloads
                .push(json!({"path":"platform.json","sha256":digest(&bytes),"bytes":bytes.len()}));
        }
        for (name, file) in &files {
            let bytes = read_bounded(
                file,
                if name == "CREDITS.md" {
                    64 * 1024
                } else {
                    128 * 1024 * 1024
                },
            )?;
            if name == "CREDITS.md" {
                std::str::from_utf8(&bytes).map_err(|e| {
                    CliError::new("invalid_credits", e.to_string(), json!({"path":name}))
                })?;
            }
            account_export_bytes(&mut export_bytes, bytes.len())?;
            web_payload_bytes = web_payload_bytes.saturating_add(bytes.len());
            if name == "pkg/engine_web_bg.wasm" {
                wasm_raw_bytes = Some(bytes.len());
            }
            let hash = digest(&bytes);
            if name == "CREDITS.md" {
                writer.document(name, &bytes)?;
            } else {
                writer.web_file(name, &bytes, &hash)?;
            }
            payloads.push(json!({"path":name,"sha256":hash,"bytes":bytes.len()}));
        }
        writer.document("scene.json", &loaded.bytes)?;
        if let Some(bytes) = &world_bytes {
            writer.document("world.json", bytes)?;
            payloads.push(json!({
                "path": "world.json",
                "sha256": digest(bytes),
                "bytes": bytes.len()
            }));
        }
        let mut asset_index = Vec::with_capacity(assets.len());
        for (id, bytes, extension, mime) in &assets {
            writer.asset(id, extension, bytes)?;
            asset_index.push(json!({
                "asset_id": id,
                "extension": extension,
                "mime": mime,
                "kind": asset_kind(extension),
                "path": format!("assets/{id}.{extension}"),
                "url": format!("./assets/{id}.{extension}"),
                "content_url": format!("./assets/{id}"),
                "bytes": bytes.len()
            }));
        }
        writer.document(
            "assets.index.json",
            &serde_json::to_vec_pretty(&asset_index).unwrap(),
        )?;
        let component_types: BTreeSet<_> = scenes
            .iter()
            .flat_map(|scene| scene.entities.values())
            .flat_map(|e| e.components.keys().cloned())
            .collect();
        let payload_count = payloads.len();
        let asset_count = assets.len();
        let mut manifest = json!({
            "format_version": 1,
            "engine_version": env!("CARGO_PKG_VERSION"),
            "entry_scene": "scene.json",
            "source_scene": relative,
            "entry_kind": if world.is_some() { "world" } else { "scene" },
            "entrypoint": "index.html",
            "package_kind": "standalone_player",
            "studio_included": false,
            "service_routes": [],
            "document_revision": loaded.document_revision,
            "scene_revision": loaded.model.revision(),
            "validation_catalog": catalog_revision(),
            "game_module_bindings": {
                "runtime": "engine_runtime",
                "component_types": component_types,
                "catalog": runtime_catalog,
                "catalog_revision": json_digest(&runtime_catalog).expect("catalog JSON")
            },
            "payloads": payloads,
            "assets": ids,
            "development_service_required": false,
            "application_build": build_metadata
        });
        if let Some(wasm_bytes) = wasm_raw_bytes {
            let logical_bytes = scene_bytes
                .saturating_add(web_payload_bytes)
                .saturating_add(asset_bytes)
                .saturating_add(platform_bytes);
            let wasm_share_percent = if logical_bytes > 0 {
                ((wasm_bytes as f64 / logical_bytes as f64) * 1000.0).round() / 10.0
            } else {
                0.0
            };
            manifest["size_summary"] = json!({
                "total_bytes": export_bytes,
                "logical_bytes": logical_bytes,
                "wasm_raw_bytes": wasm_bytes,
                "wasm_share_percent": wasm_share_percent,
                "web_payload_bytes": web_payload_bytes,
                "asset_bytes": asset_bytes,
                "scene_bytes": scene_bytes,
                "payload_count": payload_count,
                "asset_count": asset_count,
            });
        }
        match runtime {
            ExportRuntime::Web {
                shell: WebShell::Ship,
                ..
            } => manifest["shell"] = json!("ship"),
            ExportRuntime::Web { .. } => {}
            ExportRuntime::Native => {
                // Content only: the player is the native executable.
                manifest["package_kind"] = json!("native_content");
                manifest
                    .as_object_mut()
                    .expect("manifest object")
                    .remove("entrypoint");
            }
        }
        if let Some(world) = &world {
            manifest["entry_world"] = json!("world.json");
            manifest["world_id"] = json!(world.bundle.root_scene);
            manifest["world_revision"] = json!(world.world_revision);
            manifest["world_scenes"] = wire_value(&world.observations)?;
        }
        writer.document(
            "export-manifest.json",
            &serde_json::to_vec_pretty(&manifest).map_err(crate::serialization_error)?,
        )?;
        writer.finish(manifest)
    }
}

/// Operation-local verified asset cache scoped strictly to a single locked
/// validation or export pass; never shared across operations.
pub(crate) struct AssetValidationCache {
    entries: BTreeMap<String, (std::sync::Arc<Vec<u8>>, &'static str, &'static str)>,
    cached_bytes: usize,
    max_bytes: usize,
}

impl AssetValidationCache {
    const DEFAULT_MAX_BYTES: usize = 64 * 1024 * 1024;

    pub(crate) fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            cached_bytes: 0,
            max_bytes: Self::DEFAULT_MAX_BYTES,
        }
    }

    fn for_export() -> Self {
        Self {
            entries: BTreeMap::new(),
            cached_bytes: 0,
            max_bytes: MAX_EXPORT_BYTES,
        }
    }

    fn read_bytes_arc_and_format(
        &mut self,
        project: &Project,
        id: &str,
    ) -> Result<(std::sync::Arc<Vec<u8>>, &'static str), CliError> {
        if let Some((bytes, format, _)) = self.entries.get(id) {
            return Ok((std::sync::Arc::clone(bytes), *format));
        }
        let (bytes, format, mime) = project.read_verified_asset_locked(id)?;
        let len = bytes.len();
        let bytes = std::sync::Arc::new(bytes);
        if self.cached_bytes.saturating_add(len) <= self.max_bytes {
            self.cached_bytes += len;
            self.entries
                .insert(id.to_owned(), (std::sync::Arc::clone(&bytes), format, mime));
        }
        Ok((bytes, format))
    }

    fn read_bytes(&mut self, project: &Project, id: &str) -> Result<Vec<u8>, CliError> {
        let (bytes, _) = self.read_bytes_arc_and_format(project, id)?;
        Ok(std::sync::Arc::try_unwrap(bytes).unwrap_or_else(|shared| (*shared).clone()))
    }

    fn take_asset(
        &mut self,
        project: &Project,
        id: &str,
    ) -> Result<(Vec<u8>, &'static str, &'static str), CliError> {
        if let Some((bytes, format, mime)) = self.entries.remove(id) {
            self.cached_bytes = self.cached_bytes.saturating_sub(bytes.len());
            let owned =
                std::sync::Arc::try_unwrap(bytes).unwrap_or_else(|shared| (*shared).clone());
            return Ok((owned, format, mime));
        }
        project.read_verified_asset_locked(id)
    }
}

/// What a staged export delivers beside the admitted content.
#[derive(Clone, Copy)]
enum ExportRuntime<'a> {
    /// The browser player (`web` is the supplied or selected runtime directory).
    Web { web: &'a Path, shell: WebShell },
    /// Native play: content only, the executable carries the runtime.
    Native,
}

/// A source edit may publish a new release between worker dispatch and export.
/// An older worker must never pair its registry/catalog with that newer Wasm.
fn validate_export_runtime(
    build: Option<&Value>,
    catalog: &Value,
    authoring_catalog: &Value,
) -> Result<(), CliError> {
    if let Some(build) = build {
        let expected = build
            .pointer("/identities/simulation")
            .unwrap_or(&build["source_hash"])
            .as_str();
        let actual = catalog["application_identity"].as_str();
        if expected.is_none() || actual != expected {
            return Err(CliError::new(
                "build_inputs_changed",
                "Export worker differs from the packaged build; retry export",
                json!({"expected_application_identity": expected, "actual_application_identity": actual, "build_id": build["build_id"]}),
            ));
        }
        // Authoring-only edits can replace the native exporter while leaving
        // simulation and Wasm unchanged. Its validation provenance must still
        // match the selected publication before any payload is published.
        if let Some(expected) = build.pointer("/identities/authoring") {
            let actual = authoring_catalog["authoring_identity"].as_str();
            if expected.as_str().is_none() || actual != expected.as_str() {
                return Err(CliError::new(
                    "build_inputs_changed",
                    "Export worker authoring identity differs from the packaged build; retry export",
                    json!({"expected_authoring_identity":expected,"actual_authoring_identity":actual,"build_id":build["build_id"]}),
                ));
            }
        }
    }
    Ok(())
}

fn export_build_metadata(build: &Value) -> Value {
    let mut metadata = json!({
        "build_id": build["build_id"],
        "source_hash": build["source_hash"],
        "provenance": build["provenance"],
    });
    if let Some(identities) = build.get("identities") {
        metadata["identities"] = identities.clone();
    }
    metadata
}

fn account_export_bytes(total: &mut usize, bytes: usize) -> Result<(), CliError> {
    *total = total.saturating_add(bytes);
    if *total > MAX_EXPORT_BYTES {
        return Err(CliError::new(
            "size_limit",
            "Export content is limited to 256 MiB",
            json!({"maximum":MAX_EXPORT_BYTES}),
        ));
    }
    Ok(())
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

pub fn is_asset_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Development panels the ship shell never exports. Their absence is the contract:
/// a shipped build has no playtest or progress UI to find, only the recorder that
/// every tick passes through.
const DEV_ONLY_PAYLOADS: [&str; 5] = [
    "playtest-panel.js",
    "playtest.css",
    "progress-panel.js",
    "progress-cloud.js",
    "progress-cloud-panel.js",
];

/// Resolve the web player directory for a `runtime = "scripted"` project.
/// Preserves an existing explicit `web` directory and otherwise falls back to
/// the SDK checkout's bundled `web/` directory.
pub(crate) fn effective_scripted_web_dir(project_root: &Path, web: &Path) -> PathBuf {
    if !crate::scripted_runtime::is_scripted_project(project_root) || web.is_dir() {
        return web.to_path_buf();
    }
    if let Ok((_, manifest)) = crate::toolchain::manifest(project_root)
        && !manifest.engine_path.as_os_str().is_empty()
    {
        let candidate = manifest.engine_path.join("web");
        if candidate.is_dir() {
            return candidate;
        }
    }
    let fallback = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web");
    if fallback.is_dir() {
        return fallback;
    }
    web.to_path_buf()
}

pub(crate) fn player_payloads(
    web: &Path,
    shell: WebShell,
) -> Result<Vec<(String, PathBuf)>, CliError> {
    let entry = match shell {
        WebShell::Dev => "player.html",
        WebShell::Ship => "ship/index.html",
    };
    let ship_chrome = match shell {
        WebShell::Dev => Vec::new(),
        WebShell::Ship => vec![
            ("ship/ship.js", "ship/ship.js"),
            ("ship/ship.css", "ship/ship.css"),
            ("ship/persistence.js", "ship/persistence.js"),
            ("ship/platform-slice.js", "ship/platform-slice.js"),
            ("ship/analytics-uploader.js", "ship/analytics-uploader.js"),
        ],
    };
    [
        ("index.html", entry),
        ("player.js", "player.js"),
        ("player.css", "player.css"),
        ("player-runtime.js", "player-runtime.js"),
        ("renderer-recovery.js", "renderer-recovery.js"),
        ("playtest-recorder.js", "playtest-recorder.js"),
        ("playtest-panel.js", "playtest-panel.js"),
        ("playtest.css", "playtest.css"),
        ("game-host.js", "game-host.js"),
        ("controller-device.js", "controller-device.js"),
        ("game-host-audio.js", "game-host-audio.js"),
        ("audio-reverb.js", "audio-reverb.js"),
        ("audio-stretch.js", "audio-stretch.js"),
        ("game-host-ui.js", "game-host-ui.js"),
        ("game-host-ui-masks.js", "game-host-ui-masks.js"),
        ("game-host-ui-stylized.js", "game-host-ui-stylized.js"),
        ("game-host-ui-images.js", "game-host-ui-images.js"),
        ("game-host-widgets.js", "game-host-widgets.js"),
        ("desktop-storage.js", "desktop-storage.js"),
        ("progress-storage.js", "progress-storage.js"),
        ("progress-panel.js", "progress-panel.js"),
        ("progress-cloud.js", "progress-cloud.js"),
        ("progress-cloud-panel.js", "progress-cloud-panel.js"),
        ("package.json", "package.json"),
        ("pkg/engine_web.js", "pkg/engine_web.js"),
        ("pkg/engine_web_bg.wasm", "pkg/engine_web_bg.wasm"),
    ]
    .into_iter()
    .filter(|(destination, _)| shell == WebShell::Dev || !DEV_ONLY_PAYLOADS.contains(destination))
    .chain(ship_chrome)
    .chain(
        web.join("network-host.js")
            .exists()
            .then_some([
                ("network-host.js", "network-host.js"),
                ("network-view-runtime.js", "network-view-runtime.js"),
            ])
            .into_iter()
            .flatten(),
    )
    .map(|(destination, source)| {
        let file = confined_path(web, source, false).map_err(|error| {
            let mut details = json!({"file":source,"cause":error});
            if source.starts_with("pkg/") {
                details["hint"] = json!(
                    "Run scripts/build-web.sh inside the Kiln SDK checkout to build web/pkg, or pass --web <dir> pointing at a prebuilt web player directory."
                );
            }
            CliError::new(
                "web_build_missing",
                "Export requires the standalone player sources and compiled Wasm bindings",
                details,
            )
        })?;
        if !file.is_file() {
            return Err(CliError::new(
                "web_build_missing",
                "Player payload is not a regular file",
                json!({"file":source}),
            ));
        }
        Ok((destination.into(), file))
    })
    .collect()
}

pub fn asset_kind(extension: &str) -> &'static str {
    match extension {
        "glb" => "mesh",
        "png" | "jpg" => "texture",
        "wav" | "flac" | "mp3" | "aac" | "opus" | "audio" => "audio",
        "material" => "material_program",
        "tile" => "tile_chunk",
        "terrain" => "terrain_page",
        "instances" => "instance_table",
        "rig" => "rig_clips",
        _ => "unknown",
    }
}

pub fn asset_mime(extension: &str) -> &'static str {
    match extension {
        "glb" => "model/gltf-binary",
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "mp3" => "audio/mpeg",
        "aac" => "audio/aac",
        "opus" => "audio/ogg",
        "audio" => "application/json",
        "material" | "tile" | "terrain" | "rig" => "application/json",
        _ => "application/octet-stream",
    }
}
pub fn asset_format(bytes: &[u8]) -> Result<(&'static str, &'static str), CliError> {
    if bytes.len() as u64 > MAX_ASSET_BYTES {
        return Err(CliError::new(
            "size_limit",
            "Assets are limited to 32 MiB",
            json!({}),
        ));
    }
    if bytes.starts_with(b"EINS") {
        engine_model::instances::InstanceTable::decode(bytes)
            .map_err(|e| CliError::new("instance_table", e, json!({})))?;
        return Ok(("instances", asset_mime("instances")));
    }
    if bytes
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace())
        == Some(b'{')
    {
        #[derive(serde::Deserialize)]
        struct FormatProbe<'a> {
            #[serde(default, borrow)]
            format: Option<std::borrow::Cow<'a, str>>,
        }
        let format = serde_json::from_slice::<FormatProbe<'_>>(bytes)
            .ok()
            .and_then(|probe| probe.format);
        match format.as_deref() {
            Some("engine-audio-stream") => {
                crate::audio_assets::parse_stream(bytes)?;
                return Ok(("audio", asset_mime("audio")));
            }
            Some("engine-tile-chunk") => {
                crate::tile_assets::parse(bytes)?;
                return Ok(("tile", asset_mime("tile")));
            }
            Some("engine-terrain-page") => {
                engine_features::terrain::stream::parse_terrain_page(bytes)
                    .map_err(|e| CliError::new("terrain_page", e, json!({})))?;
                return Ok(("terrain", asset_mime("terrain")));
            }
            Some("engine-rig-clips") => {
                engine_features::rig::parse_rig_clips_asset(bytes)
                    .map_err(|e| CliError::new("rig_clips", e, json!({})))?;
                return Ok(("rig", asset_mime("rig")));
            }
            _ => {
                crate::material::parse_program(bytes)?;
                return Ok(("material", asset_mime("material")));
            }
        }
    }
    if bytes.starts_with(b"glTF") {
        validate_glb(bytes)?;
        // Successful import promises runtime-decodable content, not merely a
        // well-formed container. Use the same bounded decoder as inspection.
        engine_assets::CharacterAsset::parse(bytes).map_err(|diagnostics| {
            CliError::new(
                "unsupported_glb",
                "GLB cannot be decoded by this engine; inspect diagnostics before re-exporting",
                json!({"diagnostics": diagnostics}),
            )
        })?;
        return Ok(("glb", asset_mime("glb")));
    }
    let dimension = |value: u32| value > 0 && value <= 4096;
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        && bytes.len() >= 33
        && &bytes[12..16] == b"IHDR"
        && dimension(u32::from_be_bytes(bytes[16..20].try_into().unwrap()))
        && dimension(u32::from_be_bytes(bytes[20..24].try_into().unwrap()))
    {
        return Ok(("png", asset_mime("png")));
    }
    if bytes.starts_with(&[0xff, 0xd8]) && bytes.ends_with(&[0xff, 0xd9]) {
        let mut offset = 2;
        while offset + 4 <= bytes.len() {
            if bytes[offset] != 0xff {
                break;
            }
            let marker = bytes[offset + 1];
            offset += 2;
            if marker == 0xff {
                offset -= 1;
                continue;
            }
            let size = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]) as usize;
            if size < 2 || size > bytes.len() - offset {
                break;
            }
            if [0xc0, 0xc1, 0xc2].contains(&marker)
                && size >= 8
                && dimension(u16::from_be_bytes([bytes[offset + 3], bytes[offset + 4]]) as u32)
                && dimension(u16::from_be_bytes([bytes[offset + 5], bytes[offset + 6]]) as u32)
            {
                return Ok(("jpg", asset_mime("jpg")));
            }
            offset += size;
        }
    }
    if bytes.starts_with(b"RIFF")
        || bytes.starts_with(b"fLaC")
        || engine_assets::audio::is_compressed_audio(bytes)
    {
        let metadata =
            engine_assets::audio::inspect_audio(bytes).map_err(crate::audio_assets::error)?;
        let extension = match metadata.codec.as_str() {
            "flac" => "flac",
            "mp3" => "mp3",
            "aac" => "aac",
            "opus" => "opus",
            _ => "wav",
        };
        return Ok((extension, asset_mime(extension)));
    }
    Err(CliError::new(
        "invalid_asset",
        "Supported assets are embedded GLB 2.0, PNG/JPEG up to 4096 pixels per dimension, PCM/float WAV, FLAC, MP3, AAC-LC ADTS, Ogg Opus, and validated engine audio-stream/material-program JSON",
        json!({}),
    ))
}

pub fn validate_glb(bytes: &[u8]) -> Result<(), CliError> {
    let invalid = || {
        CliError::new(
            "invalid_glb",
            "Expected a bounded GLB 2.0 file with a valid JSON first chunk and exact declared length",
            json!({"bytes":bytes.len()}),
        )
    };
    if bytes.len() as u64 > MAX_ASSET_BYTES {
        return Err(CliError::new(
            "size_limit",
            "GLB files are limited to 32 MiB",
            json!({"maximum":MAX_ASSET_BYTES}),
        ));
    }
    if bytes.len() < 20
        || &bytes[..4] != b"glTF"
        || u32::from_le_bytes(bytes[4..8].try_into().unwrap()) != 2
        || u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize != bytes.len()
    {
        return Err(invalid());
    }
    let mut offset = 12;
    let mut first = true;
    while offset < bytes.len() {
        if offset + 8 > bytes.len() {
            return Err(invalid());
        }
        let length = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        let kind = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap());
        offset += 8;
        if !length.is_multiple_of(4) || length > bytes.len() - offset {
            return Err(invalid());
        }
        if first {
            if kind != 0x4e4f534a {
                return Err(invalid());
            }
            let value: Value =
                serde_json::from_slice(&bytes[offset..offset + length]).map_err(|_| invalid())?;
            if value.pointer("/asset/version").and_then(Value::as_str) != Some("2.0") {
                return Err(invalid());
            }
            for key in ["buffers", "images"] {
                if value
                    .get(key)
                    .and_then(Value::as_array)
                    .is_some_and(|items| items.iter().any(|item| item.get("uri").is_some()))
                {
                    return Err(CliError::new(
                        "external_asset_uri",
                        "GLB imports must embed buffers and images; external and data URI resources are unsupported",
                        json!({"field":key}),
                    ));
                }
            }
            first = false;
        }
        offset += length;
    }
    if first {
        return Err(invalid());
    }
    Ok(())
}

pub fn confined_path(
    root: &Path,
    relative: &str,
    allow_missing: bool,
) -> Result<PathBuf, CliError> {
    let path = Path::new(relative);
    if relative.is_empty()
        || relative.contains('\\')
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(CliError::new(
            "path_outside_project",
            "Use a relative path without dot, parent, or absolute components",
            json!({"path":relative}),
        ));
    }
    let mut full = root.to_path_buf();
    for part in path.components() {
        let Component::Normal(name) = part else {
            unreachable!()
        };
        if name.to_string_lossy().starts_with('.') {
            return Err(CliError::new(
                "reserved_path",
                "Hidden project paths are not exposed",
                json!({"path":relative}),
            ));
        }
        full.push(name);
        match fs::symlink_metadata(&full) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(CliError::new(
                    "path_outside_project",
                    "Symlink paths are not exposed by project services",
                    json!({"path":relative}),
                ));
            }
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && allow_missing => (),
            Err(e) => return Err(CliError::io(&full, e)),
        }
    }
    if !allow_missing {
        let canonical = fs::canonicalize(&full).map_err(|e| CliError::io(&full, e))?;
        if !canonical.starts_with(root) {
            return Err(CliError::new(
                "path_outside_project",
                "Resolved path escapes its root",
                json!({"path":relative}),
            ));
        }
        return Ok(canonical);
    }
    Ok(full)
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

pub(crate) fn is_scene_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "scene.json" || n.ends_with(".scene.json"))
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
pub(crate) fn relative_string(root: &Path, path: &Path) -> Result<String, CliError> {
    path.strip_prefix(root)
        .ok()
        .and_then(|p| p.to_str())
        .map(|s| s.replace('\\', "/"))
        .ok_or_else(|| {
            CliError::new(
                "invalid_path",
                "Project path must be Unicode and inside its root",
                json!({"path":path}),
            )
        })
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

#[cfg(test)]
mod build_profile_tests {
    use super::*;

    #[test]
    fn export_rejects_a_new_bundle_published_after_worker_dispatch() {
        let old_catalog = json!({"application_identity": "a".repeat(64)});
        let old_build = json!({"source_hash": "a".repeat(64), "build_id":"old"});
        let new_build = json!({"source_hash": "b".repeat(64), "build_id":"new"});
        validate_export_runtime(Some(&old_build), &old_catalog, &json!({})).unwrap();
        let error =
            validate_export_runtime(Some(&new_build), &old_catalog, &json!({})).unwrap_err();
        assert_eq!(error.code, "build_inputs_changed");
        assert_eq!(error.details["build_id"], "new");
        assert_eq!(error.details["actual_application_identity"], "a".repeat(64));
        assert!(validate_export_runtime(Some(&old_build), &json!({}), &json!({})).is_err());
        // Legacy non-manifest exports have no application identity contract.
        validate_export_runtime(None, &json!({}), &json!({})).unwrap();
    }

    #[test]
    fn export_rejects_same_simulation_workers_with_stale_authoring_identity() {
        let catalog = json!({"application_identity":"a".repeat(64)});
        let authoring = json!({"authoring_identity":"b".repeat(64)});
        let mut build = json!({"source_hash":"c".repeat(64),"build_id":"original",
            "identities":{"simulation":"a".repeat(64),"authoring":"b".repeat(64)}});
        validate_export_runtime(Some(&build), &catalog, &authoring).unwrap();
        assert!(validate_export_runtime(Some(&build), &catalog, &json!({})).is_err());

        build["build_id"] = json!("changed-authoring");
        build["identities"]["authoring"] = json!("d".repeat(64));
        let error = validate_export_runtime(Some(&build), &catalog, &authoring).unwrap_err();
        assert_eq!(error.code, "build_inputs_changed");
        assert_eq!(error.details["actual_authoring_identity"], "b".repeat(64));
        assert_eq!(error.details["expected_authoring_identity"], "d".repeat(64));
        assert_eq!(error.details["build_id"], "changed-authoring");
    }

    #[test]
    fn export_retains_source_and_artifact_provenance_alongside_dependency_identities() {
        let legacy = json!({"build_id":"publication","source_hash":"a".repeat(64),
            "provenance":{"payloads":{"native":"b".repeat(64)}}});
        assert_eq!(export_build_metadata(&legacy), legacy);
        let mut split = legacy.clone();
        split["identities"] = json!({"simulation":"c".repeat(64),"authoring":"d".repeat(64),
            "presentation":"e".repeat(64),"editor":"f".repeat(64)});
        assert_eq!(export_build_metadata(&split), split);
    }
}

#[cfg(test)]
mod payload_tests {
    use super::*;

    const DEV: [&str; 28] = [
        "index.html",
        "player.js",
        "player.css",
        "player-runtime.js",
        "renderer-recovery.js",
        "playtest-recorder.js",
        "playtest-panel.js",
        "playtest.css",
        "game-host.js",
        "controller-device.js",
        "game-host-audio.js",
        "audio-reverb.js",
        "audio-stretch.js",
        "game-host-ui.js",
        "game-host-ui-masks.js",
        "game-host-ui-stylized.js",
        "game-host-ui-images.js",
        "game-host-widgets.js",
        "desktop-storage.js",
        "progress-storage.js",
        "progress-panel.js",
        "progress-cloud.js",
        "progress-cloud-panel.js",
        "package.json",
        "pkg/engine_web.js",
        "pkg/engine_web_bg.wasm",
        "network-host.js",
        "network-view-runtime.js",
    ];

    fn destinations(web: &Path, shell: WebShell) -> Vec<String> {
        player_payloads(web, shell)
            .unwrap()
            .into_iter()
            .map(|(destination, _)| destination)
            .collect()
    }

    #[test]
    fn export_payload_sets_list_the_dev_and_ship_players() {
        let directory = tempfile::tempdir().unwrap();
        // Export canonicalizes the web root before it lists payloads.
        let web = fs::canonicalize(directory.path()).unwrap();
        let web = web.as_path();
        // Each source file holds its own name so the entry mapping is visible.
        let sources = DEV.iter().filter(|name| **name != "index.html").chain(&[
            "player.html",
            "ship/index.html",
            "ship/ship.js",
            "ship/ship.css",
            "ship/persistence.js",
            "ship/platform-slice.js",
            "ship/analytics-uploader.js",
        ]);
        for file in sources {
            let path = web.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, file).unwrap();
        }

        // The dev set is the pre-shell list in its original order; dev manifests
        // list payloads in this order, so it must not change.
        let mut expected_dev: Vec<&str> = DEV.to_vec();
        assert_eq!(destinations(web, WebShell::Dev), expected_dev);

        // The ship set drops the dev panels, adds the ship chrome and its persistence
        // before the optional network modules, and keeps the recorder every tick passes
        // through.
        expected_dev.retain(|name| !DEV_ONLY_PAYLOADS.contains(name));
        let network = expected_dev.split_off(expected_dev.len() - 2);
        expected_dev.extend([
            "ship/ship.js",
            "ship/ship.css",
            "ship/persistence.js",
            "ship/platform-slice.js",
            "ship/analytics-uploader.js",
        ]);
        expected_dev.extend(network);
        assert_eq!(destinations(web, WebShell::Ship), expected_dev);

        let entry = |shell| {
            let payloads = player_payloads(web, shell).unwrap();
            let (_, source) = payloads
                .iter()
                .find(|(name, _)| name == "index.html")
                .unwrap();
            fs::read_to_string(source).unwrap()
        };
        assert_eq!(entry(WebShell::Dev), "player.html");
        assert_eq!(entry(WebShell::Ship), "ship/index.html");
    }
}

fn summarize_scene_model(mut report: Value, model: &Scene, entity_ids: &[String]) -> Value {
    let filter: Option<BTreeSet<&str>> =
        (!entity_ids.is_empty()).then(|| entity_ids.iter().map(String::as_str).collect());
    let total_entities = model.entities.len();
    let missing_entity_ids: Vec<String> = filter
        .as_ref()
        .map(|wanted| {
            wanted
                .iter()
                .filter(|id| !model.entities.contains_key(**id))
                .map(|id| (*id).to_owned())
                .collect()
        })
        .unwrap_or_default();
    let mut summaries = Vec::with_capacity(
        filter
            .as_ref()
            .map_or(total_entities, |wanted| wanted.len().min(total_entities)),
    );
    for (id, entity) in &model.entities {
        if let Some(wanted) = &filter
            && !wanted.contains(id.as_str())
        {
            continue;
        }
        let components: Vec<&str> = entity.components.keys().map(String::as_str).collect();
        summaries.push(json!({
            "id": id,
            "label": entity.label,
            "parent": entity.parent,
            "components": components,
        }));
    }
    if let Some(map) = report.as_object_mut() {
        map.remove("scene");
        map.insert("summary".into(), json!(true));
        map.insert("entity_count".into(), json!(total_entities));
        map.insert("matched_entity_count".into(), json!(summaries.len()));
        map.insert("entities".into(), Value::Array(summaries));
        if filter.is_some() {
            map.insert("missing_entity_ids".into(), json!(missing_entity_ids));
        }
    }
    report
}

pub(crate) fn project_inspection(mut report: Value, summary: bool, entity_ids: &[String]) -> Value {
    if !summary && entity_ids.is_empty() {
        return report;
    }
    let filter: Option<BTreeSet<&str>> =
        (!entity_ids.is_empty()).then(|| entity_ids.iter().map(String::as_str).collect());
    let total_entities = report["scene"]["entities"]
        .as_object()
        .map_or(0, serde_json::Map::len);
    let missing_entity_ids: Vec<String> = filter
        .as_ref()
        .map(|wanted| {
            let existing = report["scene"]["entities"].as_object();
            wanted
                .iter()
                .filter(|id| existing.is_none_or(|map| !map.contains_key(**id)))
                .map(|id| (*id).to_owned())
                .collect()
        })
        .unwrap_or_default();
    if summary {
        let mut summaries = Vec::new();
        if let Some(entities) = report["scene"]["entities"].as_object() {
            let mut ids: Vec<&String> = entities.keys().collect();
            ids.sort();
            for id in ids {
                if let Some(wanted) = &filter
                    && !wanted.contains(id.as_str())
                {
                    continue;
                }
                let entity = &entities[id];
                let mut components: Vec<&str> = entity["components"]
                    .as_object()
                    .map(|map| map.keys().map(String::as_str).collect())
                    .unwrap_or_default();
                components.sort_unstable();
                summaries.push(json!({
                    "id": id,
                    "label": entity["label"],
                    "parent": entity["parent"],
                    "components": components,
                }));
            }
        }
        if let Some(map) = report.as_object_mut() {
            map.remove("scene");
            map.insert("summary".into(), json!(true));
            map.insert("entity_count".into(), json!(total_entities));
            map.insert("matched_entity_count".into(), json!(summaries.len()));
            map.insert("entities".into(), Value::Array(summaries));
            if filter.is_some() {
                map.insert("missing_entity_ids".into(), json!(missing_entity_ids));
            }
        }
        return report;
    }
    if let Some(wanted) = &filter
        && let Some(entities) = report["scene"]["entities"].as_object_mut()
    {
        entities.retain(|id, _| wanted.contains(id.as_str()));
    }
    if let Some(map) = report.as_object_mut() {
        let matched = map["scene"]["entities"]
            .as_object()
            .map_or(0, serde_json::Map::len);
        map.insert("entity_count".into(), json!(total_entities));
        map.insert("matched_entity_count".into(), json!(matched));
        map.insert("missing_entity_ids".into(), json!(missing_entity_ids));
    }
    report
}

#[cfg(test)]
mod collect_files_tests {
    use super::*;

    fn write_many(dir: &Path, count: usize) {
        fs::create_dir_all(dir).unwrap();
        for i in 0..=count {
            fs::write(dir.join(format!("s{i}.json")), "{}").unwrap();
        }
    }

    #[test]
    fn test_results_is_tool_output() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        fs::write(root.join("main.scene.json"), "{}").unwrap();
        fs::create_dir_all(root.join("test-results/x")).unwrap();
        fs::write(root.join("test-results/x/copied.scene.json"), "{}").unwrap();
        write_many(&root.join("test-results/kstages"), MAX_PROJECT_FILES);
        let mut files = Vec::new();
        collect_files(root, root, &mut files, true).unwrap();
        assert_eq!(files, vec![root.join("main.scene.json")]);
    }

    #[test]
    fn authored_files_keep_the_limit() {
        let root = tempfile::tempdir().unwrap();
        write_many(&root.path().join("kstages"), MAX_PROJECT_FILES);
        let error = collect_files(root.path(), root.path(), &mut Vec::new(), true).unwrap_err();
        assert_eq!(error.code, "file_limit");
    }

    #[test]
    fn simulate_with_paths_and_no_checkpoint_uses_targeted_reads() {
        let dir = tempfile::tempdir().unwrap();
        let entity_id = uuid::Uuid::new_v4().to_string();
        let scene = json!({
            "schema_version": 1,
            "id": uuid::Uuid::new_v4().to_string(),
            "label": "Simulate Targeted",
            "entities": {
                &entity_id: {
                    "label": "Box",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [2.0, 3.0, 4.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        }
                    }
                }
            }
        });
        fs::write(
            dir.path().join("main.scene.json"),
            serde_json::to_vec(&scene).unwrap(),
        )
        .unwrap();
        let project = Project::open(dir.path()).unwrap();
        let full = project.simulate("main.scene.json", 3, 9, vec![]).unwrap();
        let paths = vec![
            "/tick".to_string(),
            format!("/scene/entities/{entity_id}/components/engine.transform3d@1/translation/1"),
            "/resources/missing@1".to_string(),
        ];
        let targeted = project
            .simulate_with_options("main.scene.json", 3, 9, vec![], &paths, true)
            .unwrap();
        assert!(targeted.get("snapshot").is_none());
        assert!(targeted.get("checkpoint").is_none());
        assert_eq!(targeted["state_hash"], full["snapshot"]["state_hash"]);
        assert_eq!(targeted["fields"][0]["value"], 3);
        assert_eq!(targeted["fields"][1]["value"], 3.0);
        assert_eq!(targeted["fields"][2]["exists"], false);

        // Broad pointer falls back transparently to snapshot extraction.
        let broad = project
            .simulate_with_options(
                "main.scene.json",
                3,
                9,
                vec![],
                &["/scene/label".to_string(), "/missing/path".to_string()],
                false,
            )
            .unwrap();
        assert!(broad.get("snapshot").is_none());
        assert!(broad.get("checkpoint").is_some());
        assert_eq!(broad["fields"][0]["value"], "Simulate Targeted");
        assert_eq!(broad["fields"][1]["exists"], false);
    }

    #[test]
    fn cli_parses_simulate_paths_and_test_suite_with_build() {
        use clap::Parser;
        let sim_cli = Cli::try_parse_from([
            "engine",
            "simulate",
            "main.scene.json",
            "--ticks",
            "5",
            "--paths",
            "/tick,/seed",
            "--no-checkpoint",
        ])
        .unwrap();
        match sim_cli.command {
            Command::Simulate {
                ticks,
                paths,
                no_checkpoint,
                ..
            } => {
                assert_eq!(ticks, 5);
                assert_eq!(paths, vec!["/tick", "/seed"]);
                assert!(no_checkpoint);
            }
            other => panic!("unexpected command: {other:?}"),
        }
        let suite_cli =
            Cli::try_parse_from(["engine", "test-suite", "--project", ".", "--with-build"])
                .unwrap();
        assert!(matches!(
            suite_cli.command,
            Command::TestSuite {
                with_build: true,
                ..
            }
        ));
    }

    #[test]
    fn inspect_source_summary_matches_project_inspection_bit_for_bit() {
        let dir = tempfile::tempdir().unwrap();
        let e1 = Uuid::new_v4().to_string();
        let e2 = Uuid::new_v4().to_string();
        let missing = Uuid::new_v4().to_string();
        let scene = json!({
            "schema_version": 1,
            "id": Uuid::new_v4().to_string(),
            "label": "Summary Parity",
            "entities": {
                e1.clone(): {
                    "label": "Hero",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 1.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        }
                    }
                },
                e2.clone(): {
                    "label": "Child",
                    "parent": e1.clone(),
                    "components": {}
                }
            }
        });
        fs::write(dir.path().join("main.scene.json"), scene.to_string()).unwrap();
        let project = Project::open(dir.path()).unwrap();

        let full = project.inspect_source("main.scene.json").unwrap();
        let expected_all = project_inspection(full.clone(), true, &[]);
        let fast_all = project
            .inspect_filtered("main.scene.json", true, true, &[])
            .unwrap();
        assert_eq!(fast_all, expected_all);

        let filter = vec![e2, missing];
        let expected_filtered = project_inspection(full, true, &filter);
        let fast_filtered = project
            .inspect_filtered("main.scene.json", true, true, &filter)
            .unwrap();
        assert_eq!(fast_filtered, expected_filtered);

        assert_eq!(
            project.asset_count().unwrap(),
            project.assets().unwrap().len()
        );
        let (stream_sha, stream_len) = crate::store::json_digest_and_len(&fast_all).unwrap();
        let vec_bytes = serde_json::to_vec(&fast_all).unwrap();
        assert_eq!(stream_len, vec_bytes.len());
        assert_eq!(stream_sha, digest(&vec_bytes));
    }
}
