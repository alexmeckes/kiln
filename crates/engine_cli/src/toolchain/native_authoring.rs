//! Native-only authoring feedback never selects a publication or refreshes edit guards.
use super::{
    identity::{BuildInputs, NativeObservation},
    manifest,
    native_build::verify_build_boundary,
};
use crate::{
    CliError,
    discovery::DiscoveryRequest,
    project::Project,
    store::{ApplyRequest, SceneStore, digest, file_digest},
    ui::UiBatchRequest,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    time::Instant,
};

pub const MAX_REQUEST_BYTES: usize = 32 * 1024 * 1024;
fn default_timeout() -> u64 {
    10_000
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NativeAuthoringContext {
    pub project_id: String,
    pub source_hash: String,
    pub identities: Value,
    pub native_sha256: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum NativeAuthoringRequest {
    Discover {
        request: DiscoveryRequest,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    Inspect {
        path: String,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    Apply {
        path: String,
        context: NativeAuthoringContext,
        request: ApplyRequest,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
    UiLayoutBatch {
        context: NativeAuthoringContext,
        request: UiBatchRequest,
        #[serde(default = "default_timeout")]
        timeout_ms: u64,
    },
}

impl NativeAuthoringRequest {
    pub fn from_json(bytes: &[u8]) -> Result<Self, CliError> {
        let text = std::str::from_utf8(bytes)
            .map_err(|error| CliError::new("invalid_request", error.to_string(), json!({})))?;
        let value = engine_model::parse_unique_json(text, MAX_REQUEST_BYTES)
            .map_err(|error| CliError::new("invalid_request", error, json!({})))?;
        let request: Self = serde_json::from_value(value).map_err(crate::serialization_error)?;
        request.validate()?;
        Ok(request)
    }

    pub(crate) fn from_value(value: Value) -> Result<Self, CliError> {
        if crate::store::json_byte_len(&value)? > MAX_REQUEST_BYTES {
            return Err(CliError::new(
                "invalid_request",
                "JSON document exceeds maximum allowed size",
                json!({}),
            ));
        }
        let request: Self = serde_json::from_value(value).map_err(crate::serialization_error)?;
        request.validate()?;
        Ok(request)
    }

    pub fn timeout_ms(&self) -> u64 {
        match self {
            Self::Discover { timeout_ms, .. }
            | Self::Inspect { timeout_ms, .. }
            | Self::Apply { timeout_ms, .. }
            | Self::UiLayoutBatch { timeout_ms, .. } => *timeout_ms,
        }
    }

    pub fn validate(&self) -> Result<(), CliError> {
        if !(100..=120_000).contains(&self.timeout_ms()) {
            return Err(CliError::new(
                "invalid_timeout",
                "Native authoring timeout must be 100–120000 milliseconds",
                json!({}),
            ));
        }
        if crate::store::json_byte_len(self)? > MAX_REQUEST_BYTES {
            return Err(CliError::new(
                "size_limit",
                "Native authoring request exceeds its byte limit",
                json!({"maximum_bytes":MAX_REQUEST_BYTES}),
            ));
        }
        match self {
            Self::Discover { request, .. } => request.validate()?,
            Self::UiLayoutBatch { request, .. } => {
                request.validate()?;
                if request
                    .validation_catalog
                    .as_ref()
                    .is_none_or(|value| !is_hash(value))
                {
                    return Err(CliError::new(
                        "invalid_request",
                        "Native UI batches require the original validation_catalog",
                        json!({}),
                    ));
                }
                for (index, item) in request.queries.iter().enumerate() {
                    if item
                        .document_revision
                        .as_ref()
                        .is_none_or(|value| !is_hash(value))
                    {
                        return Err(CliError::new(
                            "invalid_request",
                            "Native UI batches require every original document_revision",
                            json!({"index":index,"scene":item.query.scene}),
                        ));
                    }
                }
            }
            Self::Inspect { path, .. } | Self::Apply { path, .. } => {
                if path.is_empty() {
                    return Err(CliError::new(
                        "invalid_request",
                        "Provide a scene path",
                        json!({}),
                    ));
                }
            }
        }
        if let Self::Apply { context, .. } | Self::UiLayoutBatch { context, .. } = self {
            if !context.identities.is_object() {
                return Err(CliError::new(
                    "invalid_request",
                    "Native context identities must be an object",
                    json!({}),
                ));
            }
            for hash in [
                &context.project_id,
                &context.source_hash,
                &context.native_sha256,
            ] {
                if !is_hash(hash) {
                    return Err(CliError::new(
                        "invalid_request",
                        "Native context hashes must be lowercase SHA256",
                        json!({}),
                    ));
                }
            }
        }
        if let Self::Apply { request, .. } = self
            && request
                .params
                .validation_catalog
                .as_ref()
                .is_none_or(|catalog| !is_hash(catalog))
        {
            return Err(CliError::new(
                "invalid_request",
                "Native authoring apply requires the original validation_catalog",
                json!({}),
            ));
        }
        Ok(())
    }
}

fn is_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub fn request_schema() -> Value {
    let timeout = json!({"type":"integer","minimum":100,"maximum":120000,"default":10000});
    let hash = json!({"type":"string","pattern":"^[0-9a-f]{64}$"});
    let mut apply = crate::store::apply_request_schema();
    apply["properties"]["params"]["required"]
        .as_array_mut()
        .expect("apply required fields")
        .push(json!("validation_catalog"));
    let context = json!({"type":"object","additionalProperties":false,"required":["project_id","source_hash","identities","native_sha256"],"properties":{"project_id":hash,"source_hash":hash,"identities":{"type":"object"},"native_sha256":hash}});
    let mut batch = crate::ui::batch_request_schema();
    batch["required"]
        .as_array_mut()
        .expect("batch required fields")
        .push(json!("validation_catalog"));
    batch["properties"]["validation_catalog"] = hash.clone();
    batch["properties"]["queries"]["items"]["required"]
        .as_array_mut()
        .expect("batch item required fields")
        .push(json!("document_revision"));
    batch["properties"]["queries"]["items"]["properties"]["document_revision"] = hash;
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["operation","request"],"properties":{"operation":{"const":"discover"},"request":crate::discovery::request_schema(),"timeout_ms":timeout}},
        {"type":"object","additionalProperties":false,"required":["operation","path"],"properties":{"operation":{"const":"inspect"},"path":{"type":"string","minLength":1},"timeout_ms":timeout}},
        {"type":"object","additionalProperties":false,"required":["operation","path","context","request"],"properties":{"operation":{"const":"apply"},"path":{"type":"string","minLength":1},"context":context,"request":apply,"timeout_ms":timeout}},
        {"type":"object","additionalProperties":false,"required":["operation","context","request"],"properties":{"operation":{"const":"ui_layout_batch"},"context":context,"request":batch,"timeout_ms":timeout}}
    ],"description":"Private dev-native authoring without selecting a browser publication. Apply and UI layout batches require the exact context and scene/catalog guards from the original inspection. UI batches share one supervised worker without startup. Exact apply retries replay the original durable receipt before compilation."})
}

#[derive(Deserialize, Serialize)]
struct WorkerRequest {
    project: PathBuf,
    inputs: BuildInputs,
    executable_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    publication_id: Option<String>,
    request: NativeAuthoringRequest,
}

fn project_id(project: &Project) -> String {
    digest(project.root().as_os_str().as_encoded_bytes())
}
fn context(
    project: &Project,
    inputs: &BuildInputs,
    executable_hash: &str,
) -> Result<NativeAuthoringContext, CliError> {
    Ok(NativeAuthoringContext {
        project_id: project_id(project),
        source_hash: inputs.source_hash.clone(),
        identities: serde_json::to_value(&inputs.identities).map_err(crate::serialization_error)?,
        native_sha256: executable_hash.into(),
    })
}
fn context_digest(context: &NativeAuthoringContext) -> Result<String, CliError> {
    engine_core::canonical_hash(&serde_json::to_value(context).map_err(crate::serialization_error)?)
        .map_err(crate::runtime_error)
}
fn conflict(cause: impl Serialize) -> CliError {
    CliError::new(
        "native_authoring_context_conflict",
        "Native authoring context no longer matches this project and source; inspect again and reconsider the edit",
        json!({"cause":cause}),
    )
}
fn response(result: Value) -> Value {
    json!({"scope":"native_authoring","acceptance":false,"result":result})
}

pub fn run(project: &Project, request: NativeAuthoringRequest) -> Result<Value, CliError> {
    request.validate()?;
    let started = Instant::now();
    let selection = super::guard_build_selection(project.root())?;
    let original_context = match &request {
        NativeAuthoringRequest::Apply {
            path,
            context,
            request,
            ..
        } => {
            if context.project_id != project_id(project) {
                return Err(conflict("project_identity"));
            }
            // A completed or durable exact decision takes precedence over live
            // source freshness. Do not compile broken/new code merely to replay it.
            let replay = {
                let _guard = project.authored_guard()?;
                SceneStore::replay_contextual(
                    &project.scene_path(path)?,
                    request,
                    &context_digest(context)?,
                )?
            };
            if let Some(receipt) = replay {
                let mut result = response(receipt);
                result["replayed"] = json!(true);
                return Ok(result);
            }
            Some(context.clone())
        }
        NativeAuthoringRequest::UiLayoutBatch { context, .. } => {
            if context.project_id != project_id(project) {
                return Err(conflict("project_identity"));
            }
            Some(context.clone())
        }
        _ => None,
    };
    let build = super::native_build::prepare_with_guard(
        project.root(),
        original_context
            .as_ref()
            .map(|context| context.source_hash.as_str()),
        selection,
        super::native_build::NativeUse::Authoring,
    )
    .map_err(|error| {
        if original_context.is_some() && error.code == "build_inputs_changed" {
            conflict(error)
        } else {
            error
        }
    })?;
    let build = &build.artifact;
    let current = context(project, &build.sources.inputs, &build.executable_hash)?;
    if let Some(expected) = &original_context
        && serde_json::to_value(expected).map_err(crate::serialization_error)?
            != serde_json::to_value(&current).map_err(crate::serialization_error)?
    {
        return Err(conflict("compiled_identity_or_executable"));
    }
    let timeout_ms = request.timeout_ms();
    let writes = matches!(&request, NativeAuthoringRequest::Apply { .. });
    let worker = WorkerRequest {
        project: build.root.clone(),
        inputs: build.sources.inputs.clone(),
        executable_hash: build.executable_hash.clone(),
        publication_id: build.publication_id.clone(),
        request,
    };
    let executing = Instant::now();
    let result = crate::debug::process::invoke_json(
        &build.native,
        &build.executable_hash,
        "native-authoring-worker",
        &worker,
        timeout_ms,
        120_000,
        Some(&mut |_| Ok(crate::debug::process::WorkerControl::Continue)),
    )
    .map_err(worker_error)?;
    let worker_ms = executing.elapsed().as_secs_f64() * 1000.;
    // Reads can be invalidated freely. A write has crossed its durable decision
    // boundary: its own scene may be a compiled input, and errors after that point
    // must never imply that publication was rejected. Return its stored receipt.
    if !writes {
        let _guard = if matches!(
            &worker.request,
            NativeAuthoringRequest::UiLayoutBatch { .. }
        ) {
            Some(project.observation_guard()?)
        } else {
            None
        };
        verify_build_boundary(
            build.publication_id.is_some(),
            || recheck_sources(project, &build.sources),
            || {
                verify_executable(
                    project,
                    &build.sources.inputs,
                    &build.executable_hash,
                    &build.native,
                    build.publication_id.as_deref(),
                )
            },
        )?;
        if let NativeAuthoringRequest::UiLayoutBatch { request, .. } = &worker.request {
            project.verify_ui_batch_documents(request)?;
        }
    }
    let mut result = response(result);
    if !writes {
        result["context"] = serde_json::to_value(current).map_err(crate::serialization_error)?;
    }
    result["cargo_output"] = build.cargo_output.clone();
    result["build_cache_seed"] = build.build_cache_seed.clone();
    result["build_route"] = json!(if build.publication_id.is_some() {
        "publication"
    } else {
        "cargo"
    });
    if let Some(id) = &build.publication_id {
        result["build_id"] = json!(id);
    }
    result["timings_ms"] = json!({"dependency_resolution":build.resolution_ms,"native_cargo":build.native_ms,"coordinator_integrity":build.integrity_ms,"worker_roundtrip":worker_ms,"total":started.elapsed().as_secs_f64()*1000.});
    Ok(result)
}

fn worker_error(error: CliError) -> CliError {
    // Supervision wraps a returned CliError to distinguish it from a crash.
    // Authoring clients still need the ordinary conflict/retry error contract.
    if error.code == "debug_worker_rejected"
        && let (Some(code), Some(message), Some(details)) = (
            error.details["code"].as_str(),
            error.details["message"].as_str(),
            error.details.get("details"),
        )
    {
        return CliError::new(code, message, details.clone());
    }
    error
}

fn recheck_sources(project: &Project, observed: &NativeObservation) -> Result<(), CliError> {
    let (_, manifest) = manifest(project.root())?;
    if !observed.same_sdk(&manifest) || manifest.build != observed.inputs.build_settings {
        return Err(conflict("manifest_build_inputs_changed"));
    }
    observed.verify().map_err(conflict)
}

fn verify_executable(
    project: &Project,
    inputs: &BuildInputs,
    executable_hash: &str,
    native: &Path,
    publication_id: Option<&str>,
) -> Result<(), CliError> {
    if let Some(id) = publication_id {
        if !super::native_build::matches_published_native(
            project.root(),
            inputs,
            id,
            native,
            executable_hash,
        ) {
            return Err(conflict("publication_changed"));
        }
    } else if file_digest(native)? != executable_hash {
        return Err(conflict("executable_changed"));
    }
    Ok(())
}

fn verify_authoring_result(
    published: bool,
    factory: impl FnOnce() -> Result<(), CliError>,
    sources: impl FnOnce() -> Result<(), CliError>,
    executable: impl FnOnce() -> Result<(), CliError> + Send,
) -> Result<(), CliError> {
    // Registration invokes game code. An editor can change an input while it
    // runs, so the original files must be the last check before a receipt.
    factory()?;
    verify_build_boundary(published, sources, executable)
}

thread_local! { static LOCAL_PROJECT: RefCell<Option<PathBuf>> = const { RefCell::new(None) }; }
struct LocalApplication;
impl Drop for LocalApplication {
    fn drop(&mut self) {
        LOCAL_PROJECT.with(|root| *root.borrow_mut() = None);
    }
}

/// Only the validated, one-operation worker may bypass selected paired dispatch.
/// No environment variable or public Project constructor grants this authority.
pub(super) fn local_dispatch(
    root: &Path,
    operation: &str,
) -> Option<Option<Result<Value, CliError>>> {
    LOCAL_PROJECT.with(|local| {
        local.borrow().as_ref().map(|expected| {
            if root == expected
                && ["discover", "inspect_source", "apply", "ui_layout_batch"].contains(&operation)
            {
                None
            } else {
                Some(Err(CliError::new(
                    "native_authoring_operation",
                    "Native authoring worker cannot dispatch this operation or project",
                    json!({"operation":operation}),
                )))
            }
        })
    })
}

pub(crate) fn worker(
    factory: Option<engine_runtime::ApplicationFactory>,
) -> Result<Value, CliError> {
    // Arm parent lifetime supervision before invoking trusted game registration.
    let bytes = crate::debug::worker::read_parent_watched_input()?;
    let request: WorkerRequest =
        serde_json::from_slice(&bytes).map_err(crate::serialization_error)?;
    request.request.validate()?;
    if let Some(factory) = factory {
        engine_runtime::install_application(factory).map_err(crate::runtime_error)?;
    }
    if !crate::entry::supports_background_workers() {
        return Err(CliError::new(
            "native_authoring_entrypoint",
            "Use engine_cli::main_entry_with_application(game::application) for supervised native authoring",
            json!({}),
        ));
    }
    let project = Project::open(&request.project)?;
    let native = std::env::current_exe().map_err(|error| CliError::io(project.root(), error))?;
    let check_executable = || {
        verify_executable(
            &project,
            &request.inputs,
            &request.executable_hash,
            &native,
            request.publication_id.as_deref(),
        )
    };
    let verify_identity = || {
        super::application_identity::validate(
            &super::application_identity::inspect()?,
            &request.inputs.identities,
        )
    };
    let _guard = project.observation_guard()?;
    // The worker resolves its own dependencies before reading or editing a scene.
    // Each later boundary rehashes those inputs and repeats filesystem lookups.
    let resolve_sources = || {
        let (_, manifest) = manifest(project.root())?;
        let observed = NativeObservation::resolve(project.root(), &manifest).map_err(conflict)?;
        if observed.inputs.source_hash != request.inputs.source_hash {
            return Err(conflict(CliError::new(
                "build_inputs_changed",
                "Source changed before native authoring admission",
                json!({"before":request.inputs.source_hash,"after":observed.inputs.source_hash}),
            )));
        }
        Ok(observed)
    };
    let published = request.publication_id.is_some();
    let observed = verify_build_boundary(published, resolve_sources, check_executable)?;
    verify_identity()?;
    let check = || {
        verify_authoring_result(
            published,
            verify_identity,
            || recheck_sources(&project, &observed),
            check_executable,
        )
    };
    LOCAL_PROJECT.with(|root| *root.borrow_mut() = Some(project.root().to_path_buf()));
    let _local = LocalApplication;
    match request.request {
        NativeAuthoringRequest::Discover { request, .. } => {
            let result = project.discover(request)?;
            check()?;
            Ok(result)
        }
        NativeAuthoringRequest::Inspect { path, .. } => {
            let result = project.inspect_source(&path)?;
            check()?;
            Ok(result)
        }
        NativeAuthoringRequest::UiLayoutBatch {
            context: expected,
            request: batch,
            ..
        } => {
            let actual = context(&project, &request.inputs, &request.executable_hash)?;
            if serde_json::to_value(&expected).map_err(crate::serialization_error)?
                != serde_json::to_value(actual).map_err(crate::serialization_error)?
            {
                return Err(conflict("worker_context"));
            }
            let result = project.ui_layout_batch(batch.clone())?;
            check()?;
            // Preserve each original guard after resolving every viewport. The
            // shared query admits each scene once; this final read catches direct
            // edits even when the scene is absent from compiled input inventory.
            project.verify_ui_batch_documents(&batch)?;
            Ok(result)
        }
        NativeAuthoringRequest::Apply {
            path,
            context: expected,
            request: apply,
            ..
        } => {
            let actual = context(&project, &request.inputs, &request.executable_hash)?;
            if serde_json::to_value(&expected).map_err(crate::serialization_error)?
                != serde_json::to_value(actual).map_err(crate::serialization_error)?
            {
                return Err(conflict("worker_context"));
            }
            let context_digest = context_digest(&expected)?;
            // The outer observation guard excludes pending recovery; nested
            // authored ownership cannot silently recover an unrelated decision.
            let _authored = project.authored_guard()?;
            SceneStore::open(&project.scene_path(&path)?)?.apply_with_context(
                apply,
                &context_digest,
                |scene| {
                    project.validate_assets(scene)?;
                    // Last admission check before SceneStore persists its decision.
                    check()
                },
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use uuid::Uuid;

    fn apply_fixture(project: &Project) -> (NativeAuthoringContext, Value) {
        let path = project.root().join("main.scene.json");
        let scene = json!({"schema_version":1,"id":Uuid::new_v4(),"label":"Before","entities":{}});
        fs::write(&path, serde_json::to_vec_pretty(&scene).unwrap()).unwrap();
        let loaded = SceneStore::open(&path).unwrap().read_scene().unwrap();
        let mut candidate = scene;
        candidate["label"] = json!("After");
        let context = NativeAuthoringContext {
            project_id: project_id(project),
            source_hash: digest(b"source"),
            identities: json!({"simulation":digest(b"simulation")}),
            native_sha256: digest(b"native"),
        };
        let request = json!({"protocol_version":"1.0","request_id":"native-edit","method":"project.apply","params":{"documents":{loaded.document_id.clone():loaded.document_revision},"validation_catalog":crate::store::catalog_revision(),"operations":[{"op":"scene.replace","document_id":loaded.document_id,"value":candidate}]}});
        (context, request)
    }

    #[test]
    fn edit_during_final_factory_check_preserves_scene_and_creates_no_receipt() {
        for published in [false, true] {
            for changed in ["source", "executable"] {
                let dir = tempfile::tempdir().unwrap();
                let project = Project::open(dir.path()).unwrap();
                let (context, request) = apply_fixture(&project);
                let scene = dir.path().join("main.scene.json");
                let original = fs::read(&scene).unwrap();
                let source = dir.path().join("source");
                let executable = dir.path().join("executable");
                fs::write(&source, b"original").unwrap();
                fs::write(&executable, b"original").unwrap();
                let verify = |path: &Path| {
                    if fs::read(path).unwrap() != b"original" {
                        return Err(conflict("changed input"));
                    }
                    Ok(())
                };
                let mut store = SceneStore::open(&scene).unwrap();
                let error = store
                    .apply_with_context(
                        serde_json::from_value(request).unwrap(),
                        &context_digest(&context).unwrap(),
                        |_| {
                            verify_authoring_result(
                                published,
                                || {
                                    fs::write(dir.path().join(changed), b"modified").unwrap();
                                    Ok(())
                                },
                                || verify(&source),
                                || verify(&executable),
                            )
                        },
                    )
                    .unwrap_err();
                assert_eq!(error.code, "native_authoring_context_conflict");
                assert_eq!(fs::read(&scene).unwrap(), original);
                assert_eq!(
                    store.transaction("native-edit").unwrap_err().code,
                    "transaction_not_found"
                );
            }
        }
    }

    #[test]
    fn committed_retry_precedes_broken_code_and_context_changes_conflict() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        let (context, request) = apply_fixture(&project);
        let receipt = SceneStore::open(&project.scene_path("main.scene.json").unwrap())
            .unwrap()
            .apply_with_context(
                serde_json::from_value(request.clone()).unwrap(),
                &context_digest(&context).unwrap(),
                |_| Ok(()),
            )
            .unwrap();
        // A manifest parse or Cargo invocation would fail. Exact receipt replay
        // must not depend on either, or on scene bytes remaining compile inputs.
        fs::write(project.root().join("engine.toml"), "invalid manifest").unwrap();
        fs::write(project.root().join("broken.rs"), "this is not Rust").unwrap();
        let envelope = json!({"operation":"apply","path":"main.scene.json","context":context,"request":request});
        let replay = run(
            &project,
            NativeAuthoringRequest::from_json(&serde_json::to_vec(&envelope).unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(replay["result"], receipt);
        assert_eq!(replay["replayed"], true);
        assert!(replay.get("context").is_none());
        assert!(!project.root().join(".engine/target").exists());
        let mut forged = envelope.clone();
        forged["context"]["native_sha256"] = json!(digest(b"another executable"));
        assert_eq!(
            run(
                &project,
                NativeAuthoringRequest::from_json(&serde_json::to_vec(&forged).unwrap()).unwrap()
            )
            .unwrap_err()
            .code,
            "request_id_conflict"
        );
        let mut changed = envelope;
        changed["request"]["params"]["operations"] = json!([]);
        assert_eq!(
            run(
                &project,
                NativeAuthoringRequest::from_json(&serde_json::to_vec(&changed).unwrap()).unwrap()
            )
            .unwrap_err()
            .code,
            "request_id_conflict"
        );
    }

    #[test]
    fn invalid_guards_and_project_context_reject_before_compilation() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        let (context, request) = apply_fixture(&project);
        let mut envelope = json!({"operation":"apply","path":"main.scene.json","context":context,"request":request});
        envelope["request"]["params"]
            .as_object_mut()
            .unwrap()
            .remove("validation_catalog");
        assert_eq!(
            NativeAuthoringRequest::from_json(&serde_json::to_vec(&envelope).unwrap())
                .unwrap_err()
                .code,
            "invalid_request"
        );
        envelope["request"]["params"]["validation_catalog"] =
            json!(crate::store::catalog_revision());
        envelope["context"]["project_id"] = json!(digest(b"another project"));
        assert_eq!(
            run(
                &project,
                NativeAuthoringRequest::from_json(&serde_json::to_vec(&envelope).unwrap()).unwrap()
            )
            .unwrap_err()
            .code,
            "native_authoring_context_conflict"
        );
        assert!(!project.root().join(".engine/target").exists());
        assert!(
            NativeAuthoringRequest::from_json(
                br#"{"operation":"inspect","path":"a.scene.json","path":"b.scene.json"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn structured_worker_conflicts_preserve_authoring_error_contract() {
        let error = worker_error(CliError::new(
            "debug_worker_rejected",
            "Worker rejected",
            json!({"code":"catalog_conflict","message":"Catalog changed","details":{"actual":"original"}}),
        ));
        assert_eq!(error.code, "catalog_conflict");
        assert_eq!(error.details, json!({"actual":"original"}));
        let crash = worker_error(CliError::new(
            "debug_worker_fault",
            "Worker fault",
            json!({"status":1}),
        ));
        assert_eq!(crash.code, "debug_worker_fault");
    }

    #[test]
    fn ui_batch_requires_complete_original_guards_before_compilation() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        let (context, _) = apply_fixture(&project);
        // If preflight accidentally reaches manifest parsing or Cargo, this test
        // gets a different error. Native layout must not refresh absent guards.
        fs::write(project.root().join("engine.toml"), "invalid manifest").unwrap();
        let envelope = json!({"operation":"ui_layout_batch","context":context,"request":{
            "validation_catalog":crate::store::catalog_revision(),"queries":[{
                "query":{"scene":"main.scene.json","viewport":[390,844]},
                "document_revision":digest(b"observed scene")
            }]
        }});
        for (pointer, value, code) in [
            (
                "/request/validation_catalog",
                Value::Null,
                "invalid_request",
            ),
            (
                "/request/validation_catalog",
                json!("stale"),
                "invalid_request",
            ),
            (
                "/request/queries/0/document_revision",
                Value::Null,
                "invalid_request",
            ),
            (
                "/request/queries/0/document_revision",
                json!("stale"),
                "invalid_request",
            ),
            ("/context/identities", Value::Null, "invalid_request"),
            ("/context/source_hash", json!("stale"), "invalid_request"),
            ("/request/queries", json!([]), "ui_batch_limit"),
            (
                "/request/queries",
                json!(vec![envelope["request"]["queries"][0].clone(); 17]),
                "ui_batch_limit",
            ),
            (
                "/request/queries/0/query/scene",
                json!("x".repeat(65536)),
                "ui_batch_limit",
            ),
        ] {
            let mut invalid = envelope.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            assert_eq!(
                NativeAuthoringRequest::from_json(&serde_json::to_vec(&invalid).unwrap())
                    .unwrap_err()
                    .code,
                code,
                "{pointer}",
            );
        }
        for pointer in [
            "/request/validation_catalog",
            "/request/queries/0/document_revision",
        ] {
            let mut invalid = envelope.clone();
            let (parent, key) = pointer.rsplit_once('/').unwrap();
            invalid
                .pointer_mut(parent)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove(key);
            assert_eq!(
                NativeAuthoringRequest::from_json(&serde_json::to_vec(&invalid).unwrap())
                    .unwrap_err()
                    .code,
                "invalid_request"
            );
        }
        let mut wrong_project = envelope;
        wrong_project["context"]["project_id"] = json!(digest(b"another project"));
        assert_eq!(
            run(
                &project,
                NativeAuthoringRequest::from_json(&serde_json::to_vec(&wrong_project).unwrap())
                    .unwrap()
            )
            .unwrap_err()
            .code,
            "native_authoring_context_conflict"
        );
        assert!(!project.root().join(".engine/target").exists());
    }

    #[test]
    fn ui_batch_schema_requires_guards_without_changing_ordinary_batch_schema() {
        let native = request_schema();
        let batch = native["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|schema| schema["properties"]["operation"]["const"] == "ui_layout_batch")
            .unwrap();
        assert!(
            batch["required"]
                .as_array()
                .unwrap()
                .contains(&json!("context"))
        );
        assert_eq!(
            batch["properties"]["request"]["required"],
            json!(["queries", "validation_catalog"])
        );
        assert_eq!(
            batch["properties"]["request"]["properties"]["queries"]["items"]["required"],
            json!(["query", "document_revision"])
        );
        let ordinary = crate::ui::batch_request_schema();
        assert_eq!(ordinary["required"], json!(["queries"]));
        assert_eq!(
            ordinary["properties"]["queries"]["items"]["required"],
            json!(["query"])
        );
    }

    #[test]
    fn local_dispatch_is_scoped_to_one_project_and_named_operations() {
        let directory = tempfile::tempdir().unwrap();
        let project = Project::open(directory.path()).unwrap();
        assert!(local_dispatch(project.root(), "discover").is_none());
        LOCAL_PROJECT.with(|root| *root.borrow_mut() = Some(project.root().to_path_buf()));
        {
            let _local = LocalApplication;
            for operation in ["discover", "inspect_source", "apply", "ui_layout_batch"] {
                assert!(local_dispatch(project.root(), operation).unwrap().is_none());
            }
            assert!(
                local_dispatch(project.root(), "ui_layout")
                    .unwrap()
                    .unwrap()
                    .is_err()
            );
            assert!(
                local_dispatch(project.root(), "scenario")
                    .unwrap()
                    .unwrap()
                    .is_err()
            );
            assert!(
                local_dispatch(Path::new("/another/project"), "apply")
                    .unwrap()
                    .unwrap()
                    .is_err()
            );
        }
        assert!(local_dispatch(project.root(), "discover").is_none());
    }
}
