//! Trusted local Rust application builds and transport-independent project dispatch.
mod android;
mod application_identity;
mod cache_seed;
mod cargo;
mod cli_source_stamp;
mod desktop;
pub mod feedback;
pub mod native_authoring;
mod native_build;
pub(crate) mod native_play;
pub mod operation_session;
pub(crate) mod web_play;
pub(crate) use android::{build_android_player, features as android_features, package_android_apk};
mod identity;
#[cfg(test)]
mod mini_toml;
mod physics_selection;
mod settings;
mod wasm_opt;
pub use settings::BuildSettings;
mod ios;
pub(crate) use ios::{build_ios_player, package_ios_app};
mod publication;
pub(crate) use desktop::{build_native_player, build_shell, executable_limit};
mod output;
mod packaging;
pub(crate) mod prerequisites;
mod progress;
mod service_process;
mod test_suite;
pub use test_suite::TestOptions;
mod bridge;
mod scaffold;
mod serve;
mod source_inputs;
use bridge::call_application;
pub use bridge::{
    dispatch, dispatch_read_only, execute_bridge, test_project, test_project_with_options,
    test_rust_project, test_rust_target,
};
pub(crate) use bridge::{execute_bridge_bytes, test_project_request};
use scaffold::resolve_sdk_root_from;
pub use scaffold::{
    ScaffoldOptions, ScaffoldTemplate, scaffold, scaffold_with_options, scaffold_with_template,
};
use serve::BuildObservations;
pub(crate) use serve::ReloadStatus;
pub use serve::{
    dev, reload_status, serve_network_project, serve_network_project_with_all_transports,
    serve_network_project_with_native, serve_network_project_with_transports, serve_project,
};
pub use source_inputs::status;
pub(crate) use source_inputs::verify_web_binding_input;
use source_inputs::{
    cargo_config_inputs, check_source_count, fingerprint, input_changes, manifest_input,
    published_inputs, refresh_status_from_inputs, save_failed_status, save_profile_status,
    save_status, saved_profile_status, saved_status, source_file_key, source_files,
    status_from_sources, visit_source_files, walk_source_files,
};
#[cfg(test)]
use source_inputs::{input_difference, metadata_path};

use cargo::CargoArtifacts;
use cargo::{CargoPhase, run_cargo};
use progress::{PhaseProgress, emit};
use service_process::{ServiceChild, ServiceMode, ServiceRequest};

use crate::{
    Cli, CliError, Command,
    project::{Project, confined_path},
    store::{atomic_write, atomic_write_new, digest, read_bounded},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command as Process, Stdio},
    time::{Duration, Instant},
};
use uuid::Uuid;

/// Cargo artifact names gain an executable suffix on Windows, including after
/// copying into the immutable application bundle.
fn executable_name(stem: &str) -> String {
    format!("{stem}{}", std::env::consts::EXE_SUFFIX)
}

const BINDGEN_VERSION: &str = "0.2.129";
const MAX_SOURCE_BYTES: u64 = 16 * 1024 * 1024;

/// Native and Wasm always use the same named build profile. The profile is part
/// of application identity, so checkpoints cannot silently cross optimizations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum BuildProfile {
    Dev,
    #[default]
    Release,
}

impl BuildProfile {
    fn name(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Release => "release",
        }
    }

    fn environment(self) -> BTreeMap<&'static str, &'static str> {
        match self {
            // Explicit overrides avoid a project's release LTO pipeline during
            // iteration. Dependency package overrides in Cargo.toml still apply.
            Self::Dev => BTreeMap::from([
                ("CARGO_PROFILE_DEV_DEBUG", "0"),
                ("CARGO_PROFILE_DEV_OPT_LEVEL", "0"),
                ("CARGO_PROFILE_DEV_LTO", "false"),
                ("CARGO_PROFILE_DEV_INCREMENTAL", "true"),
                ("CARGO_PROFILE_DEV_CODEGEN_UNITS", "256"),
                ("CARGO_PROFILE_DEV_SPLIT_DEBUGINFO", "off"),
            ]),
            Self::Release => BTreeMap::new(),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuildRequest {
    #[serde(default)]
    pub profile: BuildProfile,
    #[serde(default)]
    pub native_only: bool,
}

fn selected_profile(value: &Value) -> BuildProfile {
    if value["status"] == "unbuilt" && value["profile"].is_null() {
        return BuildProfile::Dev;
    }
    serde_json::from_value(value["profile"].clone()).unwrap_or_default()
}

fn is_empty_path(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ManifestRuntime {
    #[default]
    Rust,
    Scripted,
}

impl ManifestRuntime {
    pub fn is_rust(&self) -> bool {
        *self == Self::Rust
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Scripted => "scripted",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format_version: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "ManifestRuntime::is_rust")]
    pub runtime: ManifestRuntime,
    pub entry_scene: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub game_crate: String,
    #[serde(default, skip_serializing_if = "is_empty_path")]
    pub engine_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_git: Option<String>,
    #[serde(default)]
    pub tests: Vec<String>,
    #[serde(default)]
    pub build: BuildSettings,
}

pub fn has_manifest(root: &Path) -> bool {
    root.join("engine.toml").is_file()
}

/// File-oriented commands discover the nearest game manifest without changing
/// legacy single-file behavior for scenes outside an application project.
pub fn dispatch_cli(cli: &Cli) -> Option<Result<Value, CliError>> {
    // A job coordinator uses its recorded candidate and pinned worker. It must
    // not select a different application or rebuild after source changes.
    if matches!(cli.command, Command::ChangeJobWorker { .. }) {
        return None;
    }
    if engine_runtime::has_application()
        || matches!(
            cli.command,
            Command::Inspect {
                project: Some(_),
                ..
            }
        )
    {
        return None;
    }
    if matches!(cli.command, Command::Schema { full: true, .. })
        && let Ok(root) = std::env::current_dir()
        && has_manifest(&root)
    {
        return Some(Project::open(&root).and_then(|project| project.schema()));
    }
    let scene = match &cli.command {
        Command::Inspect { scene, .. }
        | Command::Check { scene }
        | Command::Simulate { scene, .. }
        | Command::Apply {
            scene,
            project: None,
            ..
        }
        | Command::Undo {
            scene,
            project: None,
            ..
        }
        | Command::Transaction { scene, .. } => scene,
        _ => return None,
    };
    let path = fs::canonicalize(scene).ok()?;
    let root = path.parent()?.ancestors().find(|root| has_manifest(root))?;
    let relative = path.strip_prefix(root).ok()?.to_str()?.to_owned();
    Some((|| {
        let project = Project::open(root)?;
        match &cli.command {
            Command::Inspect {
                source_only: true, ..
            } => project.inspect_source(&relative),
            Command::Inspect { .. } => project.inspect(&relative),
            Command::Check { .. } => {
                let value = project.inspect_with_runtime(&relative, false)?;
                Ok(
                    json!({"valid":true,"document_id":value["document_id"],"document_revision":value["document_revision"],"scene_revision":value["scene_revision"],"validation_catalog":value["validation_catalog"],"diagnostics":[]}),
                )
            }
            Command::Simulate {
                ticks,
                seed,
                inputs,
                output,
                paths,
                no_checkpoint,
                ..
            } => {
                let inputs = match inputs {
                    Some(file) => serde_json::from_slice(&read_bounded(file, MAX_SOURCE_BYTES)?)
                        .map_err(crate::serialization_error)?,
                    None => Vec::new(),
                };
                let value = project.simulate_with_options(
                    &relative,
                    *ticks,
                    *seed,
                    inputs,
                    paths,
                    *no_checkpoint,
                )?;
                if let Some(output) = output {
                    if fs::canonicalize(output).ok().as_ref() == Some(&path) {
                        return Err(CliError::new(
                            "output_conflict",
                            "Simulation cannot replace its source",
                            json!({}),
                        ));
                    }
                    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
                        fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
                    }
                    atomic_write_new(output, &serde_json::to_vec_pretty(&value).unwrap())?;
                }
                Ok(value)
            }
            Command::Apply { request, .. } => project.apply(
                &relative,
                serde_json::from_slice(&read_bounded(request, MAX_SOURCE_BYTES)?)
                    .map_err(crate::serialization_error)?,
            ),
            Command::Undo {
                transaction,
                request_id,
                ..
            } => project.undo(
                &relative,
                transaction,
                request_id
                    .clone()
                    .unwrap_or_else(|| Uuid::new_v4().to_string()),
            ),
            Command::Transaction { request_id, .. } => dispatch(
                root,
                "transaction",
                json!({"path":relative,"request_id":request_id}),
            )
            .unwrap_or_else(|| {
                Err(CliError::new(
                    "application_dispatch",
                    "Expected a compiled application",
                    json!({}),
                ))
            }),
            _ => unreachable!(),
        }
    })())
}

pub fn manifest(root: &Path) -> Result<(PathBuf, Manifest), CliError> {
    let root = fs::canonicalize(root).map_err(|e| CliError::io(root, e))?;
    let file = confined_path(&root, "engine.toml", false)?;
    let text = String::from_utf8(read_bounded(&file, MAX_SOURCE_BYTES)?)
        .map_err(|e| CliError::new("invalid_manifest", e.to_string(), json!({})))?;
    let mut manifest: Manifest = toml::from_str(&text)
        .map_err(|e| CliError::new("invalid_manifest", e.to_string(), json!({"path":file})))?;
    if manifest.format_version != 1 || manifest.name.is_empty() || manifest.tests.len() > 128 {
        return Err(CliError::new(
            "invalid_manifest",
            "Expected format_version 1, a name, and at most 128 test scenarios",
            json!({}),
        ));
    }
    manifest.build.validate()?;
    manifest_input(&root, "entry_scene", &manifest.entry_scene)?;
    if manifest.runtime == ManifestRuntime::Scripted {
        for (index, test) in manifest.tests.iter().enumerate() {
            manifest_input(&root, &format!("tests[{index}]"), test)?;
        }
        let sdk = if manifest.engine_path.as_os_str().is_empty() {
            let exe = std::env::current_exe().ok();
            let cwd = std::env::current_dir().ok();
            resolve_sdk_root_from(
                Path::new(env!("CARGO_MANIFEST_DIR")),
                exe.as_deref(),
                cwd.as_deref(),
            )
            .ok()
        } else if manifest.engine_path.is_absolute() {
            fs::canonicalize(&manifest.engine_path).ok()
        } else {
            fs::canonicalize(root.join(&manifest.engine_path)).ok()
        };
        if let Some(resolved) = sdk {
            manifest.engine_path = resolved;
        }
        return Ok((root, manifest));
    }
    manifest_input(&root, "game_crate", &manifest.game_crate)?;
    if manifest.game_crate != "game" {
        return Err(CliError::new(
            "invalid_manifest",
            "This toolchain requires the game crate at game/ with package name game",
            json!({"game_crate":manifest.game_crate}),
        ));
    }
    for (index, test) in manifest.tests.iter().enumerate() {
        manifest_input(&root, &format!("tests[{index}]"), test)?;
    }
    let sdk = if manifest.engine_path.as_os_str().is_empty() {
        if manifest
            .engine_git
            .as_deref()
            .is_some_and(|url| !url.trim().is_empty())
        {
            let exe = std::env::current_exe().ok();
            let cwd = std::env::current_dir().ok();
            resolve_sdk_root_from(
                Path::new(env!("CARGO_MANIFEST_DIR")),
                exe.as_deref(),
                cwd.as_deref(),
            )?
        } else {
            return Err(CliError::new(
                "invalid_manifest",
                "engine.toml must specify either engine_path or engine_git",
                json!({}),
            ));
        }
    } else if manifest.engine_path.is_absolute() {
        manifest.engine_path.clone()
    } else {
        root.join(&manifest.engine_path)
    };
    manifest.engine_path = fs::canonicalize(&sdk).map_err(|e| CliError::io(&sdk, e))?;
    Ok((root, manifest))
}

// Cargo emits an unhashed libengine_web.rlib because that crate also builds a
// cdylib. Sharing targets across independent workspaces can overwrite that rlib
// while leaving another workspace's fingerprint fresh, duplicating runtime TLS.
// Keep each application's Cargo artifacts private; Cargo's registry/download
// cache remains shared normally.
fn target_directory(root: &Path) -> PathBuf {
    root.join(".engine/target")
}

fn artifact_path(root: &Path, path: Option<PathBuf>, kind: &str) -> Result<PathBuf, CliError> {
    let path = path.ok_or_else(|| {
        CliError::new(
            "build_artifact_missing",
            "Cargo did not report the expected application artifact",
            json!({"kind":kind}),
        )
    })?;
    let path = fs::canonicalize(&path).map_err(|error| CliError::io(&path, error))?;
    let target =
        fs::canonicalize(target_directory(root)).map_err(|error| CliError::io(root, error))?;
    if !path.starts_with(target)
        || (kind == "native"
            && path
                .extension()
                .is_some_and(|extension| extension == "wasm"))
    {
        return Err(CliError::new(
            "build_artifact_invalid",
            "Application artifacts must belong to the project-private target and native application must be executable on this host",
            json!({"kind":kind,"path":path}),
        ));
    }
    Ok(path)
}

fn copy_tree(source: &Path, target: &Path) -> Result<(), CliError> {
    fs::create_dir_all(target).map_err(|e| CliError::io(target, e))?;
    for entry in fs::read_dir(source).map_err(|e| CliError::io(source, e))? {
        let entry = entry.map_err(|e| CliError::io(source, e))?;
        let name = entry.file_name();
        if name == "pkg" || name == "scene.json" || name.to_string_lossy().starts_with('.') {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|e| CliError::io(&entry.path(), e))?;
        if kind.is_symlink() {
            return Err(CliError::new(
                "web_symlink",
                "SDK web inputs cannot be symlinks",
                json!({"path":entry.path()}),
            ));
        }
        if kind.is_dir() {
            copy_tree(&entry.path(), &target.join(name))?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target.join(name)).map_err(|e| CliError::io(target, e))?;
        }
    }
    Ok(())
}

pub fn build(path: &Path) -> Result<Value, CliError> {
    build_with_profile(path, BuildProfile::Release)
}

pub fn build_with_profile(path: &Path, profile: BuildProfile) -> Result<Value, CliError> {
    let result = build_profile_inner(path, profile, true, false);
    operation_session::invalidate_active(path);
    result
}

/// Compile and publish only the native application without Wasm or wasm-bindgen.
/// Native-only publications serve `engine test`, `engine simulate`, `engine scenario`,
/// `engine profile`, `discover`, `doctor`, and `inspect`. Web routes and web/WebView
/// export still require a paired build; native desktop export has its own
/// native-only route (`export --native-only`).
pub fn build_native_only(path: &Path, profile: BuildProfile) -> Result<Value, CliError> {
    let result = build_profile_inner(path, profile, true, true);
    operation_session::invalidate_active(path);
    result
}

pub fn build_request(path: &Path, request: BuildRequest) -> Result<Value, CliError> {
    if request.native_only {
        build_native_only(path, request.profile)
    } else {
        build_with_profile(path, request.profile)
    }
}

/// Production packaging must not change a development server's selected build.
pub fn production_build(path: &Path) -> Result<Value, CliError> {
    build_profile_inner(path, BuildProfile::Release, false, false)
}

/// Excludes compilation and selection while an operation verifies and publishes
/// against one selected application. Acquire only after application dispatch and
/// before any project/content/scene guard. Read-only status never takes this lock.
pub(crate) struct BuildSelectionGuard {
    _lock: fs::File,
}

pub(crate) fn guard_build_selection(root: &Path) -> Result<BuildSelectionGuard, CliError> {
    let directory = root.join(".engine");
    crate::store::create_durable_directory(&directory)?;
    let path = directory.join("build.lock");
    crate::store::history_file_exists(&path)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| CliError::io(&path, error))?;
    fs2::FileExt::lock_exclusive(&lock).map_err(|error| CliError::io(&path, error))?;
    Ok(BuildSelectionGuard { _lock: lock })
}

fn build_profile(path: &Path, profile: BuildProfile, select: bool) -> Result<Value, CliError> {
    build_profile_inner(path, profile, select, false)
}

fn build_profile_inner(
    path: &Path,
    profile: BuildProfile,
    select: bool,
    native_only: bool,
) -> Result<Value, CliError> {
    let (root, manifest) = manifest(path)?;
    // Fail before dependency resolution or compilation, not after an expensive Wasm build.
    if !native_only {
        prerequisites::check_bindgen(&manifest)?;
    }
    let waiting = PhaseProgress::start("build_lock");
    let _build_guard = guard_build_selection(&root)?;
    drop(waiting);
    fs::create_dir_all(root.join(".engine/builds")).map_err(|e| CliError::io(&root, e))?;
    let wasm_features = if native_only {
        None
    } else {
        Some(physics_selection::detect_wasm_features(&root, &manifest)?)
    };
    let resolving = PhaseProgress::start("dependency_resolution");
    let mut metadata_command = cargo::project_metadata(&root);
    manifest.build.apply(&mut metadata_command);
    physics_selection::metadata_features(&manifest, &mut metadata_command)?;
    if let Some(arg) = wasm_features
        .as_ref()
        .and_then(physics_selection::WasmFeatureSelection::cargo_feature_arg)
    {
        metadata_command.args(["--features", &arg]);
    }
    let metadata = metadata_command
        .output()
        .map_err(|e| prerequisites::start_error("cargo_metadata", &metadata_command, e))?;
    drop(resolving);
    if !metadata.status.success() {
        let error = CliError::new(
            "build_failed",
            String::from_utf8_lossy(&metadata.stderr),
            json!({"phase":"dependency_resolution","diagnostics":[],"exit_code":metadata.status.code()}),
        );
        let mut failed = saved_profile_status(&root, profile);
        failed["status"] = json!("failed");
        failed["current_source_hash"] = json!(fingerprint(&root, &manifest, profile)?);
        failed["stale"] = json!(true);
        failed["diagnostics"] = json!([]);
        failed["error"] = serde_json::to_value(&error).unwrap();
        save_failed_status(&root, profile, &failed, select)?;
        return Err(CliError::new(
            "build_failed",
            error.message.clone(),
            json!({"status":failed,"cause":error}),
        ));
    }
    let graph: Value =
        serde_json::from_slice(&metadata.stdout).map_err(crate::serialization_error)?;
    validate_dependency_roots(&root, &manifest, &graph)?;
    let observing = PhaseProgress::start("source_observation");
    let observed = identity::NativeObservation::resolve_profile(&root, &manifest, profile)?;
    drop(observing);
    let previous = saved_profile_status(&root, profile);
    let verifying = PhaseProgress::start("retained_artifact_verification");
    let reusable = if native_only {
        verified_native_build(&root, &previous)
    } else {
        verified_build(&root, &previous)
    }
    .ok()
    .filter(|_| previous["provenance"]["format_version"] == 2);
    let wasm_features_missing_required = wasm_features.as_ref().is_some_and(|sel| {
        previous
            .get("wasm_features")
            .and_then(|wf| wf.get("enabled"))
            .and_then(Value::as_array)
            .is_some_and(|prev_enabled| {
                sel.enabled.iter().any(|feat| {
                    !prev_enabled
                        .iter()
                        .any(|p| p.as_str() == Some(feat.as_str()))
                })
            })
    });
    let historical = if previous["status"] == "ready"
        && previous["source_hash"] == observed.inputs.source_hash
        && reusable.is_some()
        && !wasm_features_missing_required
    {
        None
    } else if native_only {
        find_historical_native_publication(
            &root,
            profile,
            &observed.inputs,
            previous["build_id"].as_str(),
            false,
        )
        .map(|(status, _)| status)
    } else if wasm_features_missing_required {
        None
    } else {
        find_historical_publication(
            &root,
            profile,
            &observed.inputs,
            previous["build_id"].as_str(),
        )
    };
    drop(verifying);
    if let Some(matched) = if previous["status"] == "ready"
        && previous["source_hash"] == observed.inputs.source_hash
        && reusable.is_some()
        && !wasm_features_missing_required
    {
        Some((previous.clone(), false))
    } else {
        historical.map(|status| (status, true))
    } {
        let (candidate, from_history) = matched;
        // Payload verification may race a source edit. Read every input again
        // against the original dependency resolution before reusing the bundle.
        observed.verify()?;
        let mut current = refresh_status_from_inputs(&root, candidate, &observed.inputs)?;
        let is_native_only = current["provenance"]["native_only"] == true;
        current["artifact_actions"] = if is_native_only {
            json!({"native":"reused","wasm":"skipped","web":"skipped"})
        } else {
            json!({"native":"reused","wasm":"reused","web":"reused"})
        };
        current["build_reused"] = json!(true);
        current["successful_build_timings_ms"] =
            json!({"native_cargo":0,"wasm_cargo":0,"bindgen_and_staging":0});
        // Stored Cargo reports describe the original compile, not this reuse.
        current["cargo_output"] = json!({"native":null,"wasm":null});
        if let Some(sel) = &wasm_features {
            current["wasm_features"] = serde_json::to_value(sel).unwrap();
        }
        current["wasm_opt"] = serde_json::to_value(if is_native_only {
            wasm_opt::WasmOptReport::skipped_native_only()
        } else {
            wasm_opt::WasmOptReport::skipped_reused()
        })
        .unwrap();
        let (seed_reason, plan_reason) = if from_history {
            (
                "verified_historical_publication_reused",
                "unchanged_inputs_and_verified_historical_payloads",
            )
        } else {
            (
                "verified_publication_reused",
                "unchanged_inputs_and_verified_payloads",
            )
        };
        current["build_cache_seed"] = json!({"status":"not_needed","reason":seed_reason});
        emit(
            json!({"phase":"build_plan","profile":profile,"status":"reused",
            "reason":[plan_reason],"artifact_actions":current["artifact_actions"]}),
        );
        if from_history {
            save_profile_status(&root, profile, &current, select)?;
        } else if select {
            save_status(&root, &current)?;
        }
        return Ok(current);
    }
    let inputs = observed.inputs;
    let mut plan = identity::rebuild_plan(&previous, &inputs);
    if reusable.is_none() {
        plan["native"] = json!(true);
        plan["wasm"] = json!(!native_only);
        plan["web"] = json!(!native_only);
        plan["reason"]
            .as_array_mut()
            .expect("plan reasons")
            .push(json!("retained_payload_unverified"));
    }
    if wasm_features_missing_required && !native_only {
        plan["wasm"] = json!(true);
        plan["web"] = json!(true);
        plan["reason"]
            .as_array_mut()
            .expect("plan reasons")
            .push(json!("wasm_features_changed"));
    }
    if native_only {
        plan["wasm"] = json!(false);
        plan["web"] = json!(false);
    }
    let compile_native = reusable.is_none() || plan["native"] == true;
    let compile_wasm = !native_only && (reusable.is_none() || plan["wasm"] == true);
    if let Some(sel) = &wasm_features {
        emit(json!({
            "phase": "wasm_features",
            "detected": sel.detected,
            "auto_enabled": sel.auto_enabled,
            "enabled": sel.enabled,
            "pruned": sel.pruned,
            "app_web_prunable": sel.app_web_prunable,
        }));
    }
    emit(
        json!({"phase":"build_plan","profile":profile,"status":"planned","plan":plan,
        "invalidation":input_changes(&root, &previous, &inputs)?}),
    );
    let mut diagnostics = Vec::new();
    let build_cache_seed = if compile_native || compile_wasm {
        cache_seed::seed(
            &root,
            &manifest,
            &inputs,
            profile,
            &graph,
            if native_only {
                cache_seed::SeedTargets::Host
            } else {
                cache_seed::SeedTargets::HostAndWasm
            },
        )
    } else {
        json!({"status":"not_needed","reason":"verified_native_and_wasm_reused"})
    };
    let total_jobs = settings::execution_jobs(
        manifest.build.jobs,
        std::env::var_os(settings::JOBS_OVERRIDE).as_deref(),
    )?;
    let overlap_compiles = compile_wasm && compile_native && total_jobs >= 2;
    let attempt = (|| {
        let staging_started = Instant::now();
        let staging = root.join(format!(".engine/builds/.staging-{}", Uuid::new_v4()));
        fs::create_dir(&staging).map_err(|error| CliError::io(&staging, error))?;
        let result: Result<Value, CliError> = (|| {
            let web = staging.join("web");
            let mut native_args = vec!["build", "--locked", "-p", "engine_project_native"];
            if compile_native
                && !native_build::wrapper_has_full_cli_feature(&graph)
                && physics_selection::supports_feature(
                    &manifest.engine_path,
                    "engine_cli",
                    "full-cli",
                )?
            {
                native_args.extend(["--features", "engine_cli/full-cli"]);
            }
            let wasm_extra_features = wasm_features
                .as_ref()
                .and_then(physics_selection::WasmFeatureSelection::cargo_feature_arg);
            let mut wasm_args = vec![
                "build",
                "--locked",
                "-p",
                "engine_project_web",
                "--target",
                "wasm32-unknown-unknown",
            ];
            if let Some(extra) = wasm_extra_features.as_deref() {
                wasm_args.extend(["--features", extra]);
            }
            let (
                wasm_artifacts,
                wasm_ms,
                wasm_opt_report,
                native_artifacts,
                native_ms,
                native_artifact,
                capabilities,
            ) = if overlap_compiles {
                // Wasm uses its own sibling `build.build-dir` (`build-wasm`), so Wasm
                // compilation + web staging + bindgen overlap concurrently with Native
                // compilation + identity verification while splitting execution jobs
                // without oversubscribing host cores.
                let (wasm_jobs, native_jobs) = cargo::split_parallel_jobs(total_jobs);
                let wasm_diags = std::sync::Mutex::new(Vec::<Value>::new());
                let mut native_diags = Vec::<Value>::new();
                let (wasm_res, native_res) = packaging::join_pair(
                    "build-wasm",
                    || {
                        let wasm_started = Instant::now();
                        let mut local_diags = Vec::new();
                        let build_res = cargo::run_cargo_with_jobs(
                            &root,
                            &wasm_args,
                            cargo::FactoryEnvironment::wasm(&inputs),
                            &mut local_diags,
                            profile,
                            CargoPhase::WasmBuild,
                            Some(wasm_jobs),
                        );
                        let wasm_ms = wasm_started.elapsed().as_secs_f64() * 1000.0;
                        wasm_diags
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .extend(local_diags);
                        let wasm_artifacts = match build_res {
                            Ok(artifacts) => artifacts,
                            Err(err) => return Ok(Err((true, err))),
                        };
                        let copy_progress = PhaseProgress::start("package_copy_web");
                        if let Err(err) = copy_tree(&manifest.engine_path.join("web"), &web) {
                            return Ok(Err((false, err)));
                        }
                        drop(copy_progress);
                        let _bindgen_progress = PhaseProgress::start("package_bindgen");
                        let wasm = match artifact_path(&root, wasm_artifacts.wasm.clone(), "wasm") {
                            Ok(path) => path,
                            Err(err) => return Ok(Err((false, err))),
                        };
                        if let Err(err) = bindgen_package(&manifest, &wasm, &web, profile) {
                            return Ok(Err((false, err)));
                        }
                        let opt_report = wasm_opt::optimize_wasm(
                            &web.join("pkg/engine_web_bg.wasm"),
                            &manifest.engine_path,
                            profile,
                        );
                        emit(json!({"phase": "wasm_opt", "report": opt_report}));
                        Ok(Ok((wasm_artifacts, wasm_ms, opt_report)))
                    },
                    || {
                        let native_started = Instant::now();
                        let native_artifacts = cargo::run_cargo_with_jobs(
                            &root,
                            &native_args,
                            cargo::FactoryEnvironment::native(&inputs),
                            &mut native_diags,
                            profile,
                            CargoPhase::NativeBuild,
                            Some(native_jobs),
                        )?;
                        let native_ms = native_started.elapsed().as_secs_f64() * 1000.0;
                        let native_artifact =
                            artifact_path(&root, native_artifacts.native.clone(), "native")?;
                        let capabilities = application_identity::verify(
                            &root,
                            &native_artifact,
                            &inputs.identities,
                        )?;
                        Ok((native_artifacts, native_ms, native_artifact, capabilities))
                    },
                );
                diagnostics.extend(wasm_diags.into_inner().unwrap_or_else(|e| e.into_inner()));
                diagnostics.extend(native_diags);
                // Preserve error precedence: a Wasm compile failure reports before a native
                // failure (matching serial Wasm-then-Native ordering), while a native
                // failure takes precedence over a later bindgen/staging error.
                let (wasm_artifacts, wasm_ms, wasm_opt_report) = match wasm_res {
                    Ok(Ok(triple)) => triple,
                    Ok(Err((true, wasm_err))) => return Err(wasm_err),
                    Ok(Err((false, stage_err))) => {
                        let _ = native_res?;
                        return Err(stage_err);
                    }
                    Err(worker_err) => {
                        let _ = native_res?;
                        return Err(worker_err);
                    }
                };
                let (native_artifacts, native_ms, native_artifact, capabilities) = native_res?;
                (
                    wasm_artifacts,
                    wasm_ms,
                    wasm_opt_report,
                    native_artifacts,
                    native_ms,
                    native_artifact,
                    capabilities,
                )
            } else {
                let wasm_started = Instant::now();
                let wasm_artifacts = if compile_wasm {
                    // Browser validators come from the simulation closure. Native CLI
                    // authoring provenance must not force unrelated Wasm compilation.
                    run_cargo(
                        &root,
                        &wasm_args,
                        cargo::FactoryEnvironment::wasm(&inputs),
                        &mut diagnostics,
                        profile,
                        CargoPhase::WasmBuild,
                    )?
                } else {
                    CargoArtifacts::default()
                };
                let wasm_ms = if compile_wasm {
                    wasm_started.elapsed().as_secs_f64() * 1000.0
                } else {
                    0.0
                };
                let _staging_progress = PhaseProgress::start("bindgen_and_staging");
                if !native_only {
                    let copy_progress = PhaseProgress::start("package_copy_web");
                    copy_tree(&manifest.engine_path.join("web"), &web)?;
                    drop(copy_progress);
                }
                let wasm_opt_slot = std::sync::Mutex::new(if native_only {
                    wasm_opt::WasmOptReport::skipped_native_only()
                } else {
                    wasm_opt::WasmOptReport::skipped_reused()
                });
                let native_build = packaging::with_native(
                    || {
                        if native_only {
                            return Ok(());
                        }
                        let _bindgen_progress = PhaseProgress::start("package_bindgen");
                        if compile_wasm {
                            let wasm = artifact_path(&root, wasm_artifacts.wasm.clone(), "wasm")?;
                            bindgen_package(&manifest, &wasm, &web, profile)?;
                            let opt_report = wasm_opt::optimize_wasm(
                                &web.join("pkg/engine_web_bg.wasm"),
                                &manifest.engine_path,
                                profile,
                            );
                            emit(json!({"phase": "wasm_opt", "report": opt_report}));
                            *wasm_opt_slot.lock().unwrap_or_else(|e| e.into_inner()) = opt_report;
                        } else {
                            publication::copy_package(
                                &reusable
                                    .as_ref()
                                    .expect("verified Wasm reuse")
                                    .join("web/pkg"),
                                &web.join("pkg"),
                            )?;
                        }
                        Ok(())
                    },
                    || {
                        let native_started = Instant::now();
                        let native_artifacts = if compile_native {
                            run_cargo(
                                &root,
                                &native_args,
                                cargo::FactoryEnvironment::native(&inputs),
                                &mut diagnostics,
                                profile,
                                CargoPhase::NativeBuild,
                            )?
                        } else {
                            CargoArtifacts::default()
                        };
                        let native_ms = if compile_native {
                            native_started.elapsed().as_secs_f64() * 1000.0
                        } else {
                            0.0
                        };
                        let native_artifact = if compile_native {
                            artifact_path(&root, native_artifacts.native.clone(), "native")?
                        } else {
                            reusable
                                .as_ref()
                                .expect("verified native reuse")
                                .join(executable_name("engine_project"))
                        };
                        let capabilities = application_identity::verify(
                            &root,
                            &native_artifact,
                            &inputs.identities,
                        )?;
                        Ok((native_artifacts, native_ms, native_artifact, capabilities))
                    },
                )?;
                let (native_artifacts, native_ms, native_artifact, capabilities) = native_build;
                let wasm_opt_report = wasm_opt_slot
                    .into_inner()
                    .unwrap_or_else(|e| e.into_inner());
                (
                    wasm_artifacts,
                    wasm_ms,
                    wasm_opt_report,
                    native_artifacts,
                    native_ms,
                    native_artifact,
                    capabilities,
                )
            };
            require_unchanged_inputs(&root, &manifest, profile, &inputs.source_hash)?;
            let payload_progress = PhaseProgress::start("package_payloads");
            if !native_only {
                verify_bridge(&web)?;
                fs::copy(
                    confined_path(&root, &manifest.entry_scene, false)?,
                    web.join("scene.json"),
                )
                .map_err(|error| CliError::io(&web, error))?;
            }
            let executable = staging.join(executable_name("engine_project"));
            fs::copy(&native_artifact, &executable)
                .map_err(|error| CliError::io(&executable, error))?;
            let input_bytes = serde_json::to_vec(&inputs).map_err(crate::serialization_error)?;
            let input_hash = digest(&input_bytes);
            atomic_write_new(&staging.join("inputs.json"), &input_bytes)?;
            let native_hash =
                digest(&fs::read(&executable).map_err(|error| CliError::io(&executable, error))?);
            // Older publications did not track the native renderer. Only carry
            // capture eligibility across reuse from a verified, attested bundle.
            let native_capture = capabilities.native_capture
                && (compile_native || previous["provenance"]["native_capture"] == true);
            let (build_id, mut provenance) = if native_only {
                let build_id = native_only_publication_identity(
                    &inputs.source_hash,
                    &input_hash,
                    &native_hash,
                    native_capture,
                );
                let payloads = json!({"native": native_hash});
                let provenance = json!({
                    "format_version": 2,
                    "native_only": true,
                    "build_id": build_id,
                    "source_hash": inputs.source_hash,
                    "identities": inputs.identities,
                    "input_hash": input_hash,
                    "application": manifest.name,
                    "payloads": payloads,
                    "cargo_target_scope": "project_private",
                    "profile": profile,
                    "profile_overrides": profile.environment()
                });
                (build_id, provenance)
            } else {
                let wasm_hash = digest(
                    &fs::read(web.join("pkg/engine_web_bg.wasm"))
                        .map_err(|error| CliError::io(&web, error))?,
                );
                let web_source_hash = publication::web_hash(&web, None)?;
                let build_id = publication_identity(
                    &inputs.source_hash,
                    &input_hash,
                    &native_hash,
                    &wasm_hash,
                    &web_source_hash,
                    native_capture,
                );
                publication::stamp_studio(&web, &build_id)?;
                let payloads = json!({"native":native_hash,"wasm":wasm_hash,"web":publication::web_hash(&web, None)?});
                let provenance = json!({
                    "format_version":2,"build_id":build_id,"source_hash":inputs.source_hash,
                    "identities":inputs.identities,"input_hash":input_hash,"web_source_hash":web_source_hash,
                    "application":manifest.name,"payloads":payloads,"bindgen":BINDGEN_VERSION,
                    "cargo_target_scope":"project_private","profile":profile,"profile_overrides":profile.environment()
                });
                (build_id, provenance)
            };
            if native_capture {
                provenance["native_capture"] = json!(true);
            }
            atomic_write_new(
                &staging.join("provenance.json"),
                &serde_json::to_vec_pretty(&provenance).map_err(crate::serialization_error)?,
            )?;
            drop(payload_progress);
            let guard_progress = PhaseProgress::start("package_source_guard");
            require_unchanged_inputs(&root, &manifest, profile, &inputs.source_hash)?;
            drop(guard_progress);
            let published = root.join(".engine/builds").join(&build_id);
            if published.exists() {
                fs::remove_dir_all(&staging).map_err(|error| CliError::io(&staging, error))?;
            } else {
                fs::rename(&staging, &published)
                    .map_err(|error| CliError::io(&published, error))?;
            }
            let artifact_actions = if native_only {
                json!({"native":if compile_native {"compiled"} else {"reused"},"wasm":"skipped","web":"skipped"})
            } else {
                json!({"native":if compile_native {"compiled"} else {"reused"},"wasm":if compile_wasm {"compiled"} else {"reused"},"web":"packaged"})
            };
            let web_path = if native_only {
                Value::Null
            } else {
                json!(published.join("web"))
            };
            let mut ready = json!({
                "build_cache_seed":build_cache_seed,
                "cargo_output":{"native":native_artifacts.report.summary(),"wasm":wasm_artifacts.report.summary()},
                "artifact_actions":artifact_actions,
                "wasm_features":wasm_features,
                "wasm_opt":wasm_opt_report,
                "last_build_plan":plan,"build_changes":input_changes(&root, &previous, &inputs)?,"build_reused":false,
                "status":"ready","native_only":native_only,"profile":profile,"build_settings":inputs.build_settings,"caller_job_limit_overridden":std::env::var_os("CARGO_BUILD_JOBS").is_some(),"build_id":build_id,"source_hash":inputs.source_hash,
                "identities":inputs.identities,"current_identities":inputs.identities,"current_source_hash":inputs.source_hash,
                "stale":false,"diagnostics":diagnostics,
                "successful_build_timings_ms":{"native_cargo":native_ms,"wasm_cargo":wasm_ms,"bindgen_and_staging":staging_started.elapsed().as_secs_f64()*1000.0},
                "native":published.join(executable_name("engine_project")),"web":web_path,"provenance":provenance
            });
            // Existing immutable publications must be just as intact as newly
            // staged ones; never bless corrupted retained bytes on a cache hit.
            let verify_progress = PhaseProgress::start("package_verify");
            if native_only {
                verified_native_build(&root, &ready)?;
            } else {
                verified_build(&root, &ready)?;
            }
            drop(verify_progress);
            ready["rebuild_plan"] = identity::rebuild_plan(&ready, &inputs);
            ready["stale_domains"] = json!([]);
            save_profile_status(&root, profile, &ready, select)?;
            Ok(ready)
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&staging);
        }
        result
    })();
    match attempt {
        Ok(value) => Ok(value),
        Err(error) => {
            let mut failed = previous;
            failed["build_cache_seed"] = build_cache_seed;
            failed["status"] = json!("failed");
            failed["current_source_hash"] = json!(inputs.source_hash);
            failed["current_identities"] = json!(inputs.identities);
            failed["stale"] = json!(true);
            failed["diagnostics"] = json!(diagnostics);
            failed["error"] = serde_json::to_value(&error).unwrap();
            save_failed_status(&root, profile, &failed, select)?;
            Err(CliError::new(
                "build_failed",
                error.message.clone(),
                json!({"status":failed,"cause":error}),
            ))
        }
    }
}

/// Strip the Windows `\\?\` verbatim path prefix (`\\?\C:\...` -> `C:\...`,
/// `\\?\UNC\srv\share` -> `\\srv\share`) for human-facing manifests and CLI
/// remediation commands. Keep `fs::canonicalize()` paths intact for internal
/// containment and provenance comparisons.
pub fn display_path(path: &Path) -> PathBuf {
    let Some(raw) = path.to_str() else {
        return path.to_path_buf();
    };
    let Some(rest) = raw.strip_prefix(r"\\?\") else {
        return path.to_path_buf();
    };
    if rest.len() > 4
        && rest
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"UNC\"))
    {
        return PathBuf::from(format!(r"\\{}", &rest[4..]));
    }
    let bytes = rest.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

fn canonical_or_raw(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn validate_dependency_roots(
    root: &Path,
    manifest: &Manifest,
    graph: &Value,
) -> Result<(), CliError> {
    physics_selection::validate_project(root, manifest, graph)?;
    let canonical_root = canonical_or_raw(root);
    let canonical_sdk = canonical_or_raw(&manifest.engine_path);
    for package in graph["packages"].as_array().into_iter().flatten() {
        if package["source"].is_null() {
            let file = Path::new(package["manifest_path"].as_str().unwrap_or(""));
            let canonical_file = canonical_or_raw(file);
            if !canonical_file.starts_with(&canonical_root)
                && !canonical_file.starts_with(&canonical_sdk)
            {
                return Err(CliError::new(
                    "untracked_path_dependency",
                    "Path dependencies must be inside the project or selected SDK for build provenance",
                    json!({"path":file}),
                ));
            }
        }
    }
    Ok(())
}

fn require_unchanged_inputs(
    root: &Path,
    manifest: &Manifest,
    profile: BuildProfile,
    expected: &str,
) -> Result<(), CliError> {
    let actual = fingerprint(root, manifest, profile)?;
    require_source_hash(expected, &actual)
}

fn require_source_hash(expected: &str, actual: &str) -> Result<(), CliError> {
    if actual != expected {
        return Err(CliError::new(
            "build_inputs_changed",
            "Source changed during the build; retry to publish a coherent application",
            json!({"before":expected,"after":actual}),
        ));
    }
    Ok(())
}

fn publication_identity(
    source: &str,
    inputs: &str,
    native: &str,
    wasm: &str,
    web: &str,
    native_capture: bool,
) -> String {
    let mut fields = json!({"source":source,"inputs":inputs,"native":native,"wasm":wasm,"web":web});
    // Bind the positive attestation to the exact executable while preserving
    // the content address of every ordinary and pre-capability publication.
    if native_capture {
        fields["native_capture"] = json!(true);
    }
    digest(&serde_json::to_vec(&fields).expect("publication identity JSON"))
}

fn native_only_publication_identity(
    source: &str,
    inputs: &str,
    native: &str,
    native_capture: bool,
) -> String {
    let mut fields = json!({"source":source,"inputs":inputs,"native":native,"native_only":true});
    if native_capture {
        fields["native_capture"] = json!(true);
    }
    digest(&serde_json::to_vec(&fields).expect("native-only publication identity JSON"))
}

fn bindgen_args(profile: BuildProfile) -> Vec<&'static str> {
    let mut args = vec!["--target", "web", "--out-name", "engine_web"];
    if profile == BuildProfile::Release {
        args.push("--remove-name-section");
    }
    args.push("--out-dir");
    args
}

fn bindgen_package(
    manifest: &Manifest,
    wasm: &Path,
    web: &Path,
    profile: BuildProfile,
) -> Result<(), CliError> {
    let bindgen = prerequisites::check_bindgen(manifest)?;
    let output = Process::new(&bindgen)
        .arg(wasm)
        .args(bindgen_args(profile))
        .arg(web.join("pkg"))
        .output()
        .map_err(|error| CliError::new("bindgen_failed", error.to_string(), json!({})))?;
    if !output.status.success() {
        return Err(CliError::new(
            "bindgen_failed",
            String::from_utf8_lossy(&output.stderr),
            json!({}),
        ));
    }
    Ok(())
}

fn verify_bridge(web: &Path) -> Result<(), CliError> {
    let js = fs::read_to_string(web.join("pkg/engine_web.js"))
        .map_err(|error| CliError::io(web, error))?;
    for symbol in [
        "class WasmSimulation",
        "class ArenaRenderer",
        "function initialize",
    ] {
        if !js.contains(symbol) {
            return Err(CliError::new(
                "bridge_link_failed",
                format!("Generated application omitted public binding {symbol}"),
                json!({}),
            ));
        }
    }
    Ok(())
}

fn verified_build(root: &Path, status: &Value) -> Result<PathBuf, CliError> {
    verified_build_inner(root, status, true)
}

/// Verify provenance, input index, publication identity and the native
/// executable SHA-256 without hashing the browser Wasm/web tree. Use only on
/// native-only routes (`NativeUse::Feedback`/`Authoring`/`Capture`).
fn verified_native_build(root: &Path, status: &Value) -> Result<PathBuf, CliError> {
    verified_build_inner(root, status, false)
}

fn verified_build_inner(
    root: &Path,
    status: &Value,
    verify_web: bool,
) -> Result<PathBuf, CliError> {
    let root = fs::canonicalize(root).map_err(|error| CliError::io(root, error))?;
    let id = status["build_id"]
        .as_str()
        .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| {
            CliError::new(
                "build_missing",
                "No successful application build exists",
                json!({}),
            )
        })?;
    if !matches!(status["provenance"]["format_version"], Value::Null)
        && status["provenance"]["format_version"] != 1
        && status["provenance"]["format_version"] != 2
    {
        return Err(CliError::new(
            "build_corrupt",
            "Unsupported build provenance format",
            json!({"build_id":id}),
        ));
    }
    if selected_profile(status) != selected_profile(&status["provenance"])
        || status["source_hash"] != status["provenance"]["source_hash"]
    {
        return Err(CliError::new(
            "build_corrupt",
            "Selected profile or source identity differs from compiled provenance",
            json!({"build_id": id}),
        ));
    }
    let is_native_only = status["provenance"]["native_only"] == true;
    if is_native_only && verify_web {
        let profile = selected_profile(status).name();
        return Err(CliError::new(
            "build_not_fresh",
            "This operation requires a paired Wasm/web build; run engine build without --native-only",
            json!({
                "build_id": id,
                "native_only": true,
                "remediation": {
                    "command": ["engine", "build", "--project", root, "--profile", profile],
                    "mcp_tool": "engine_build",
                    "note": "Build the paired native+Wasm bundle before running browser/web/export operations."
                }
            }),
        ));
    }
    let base = root.join(".engine/builds").join(id);
    let web_matches = if is_native_only {
        status["web"].is_null()
    } else {
        status["web"].as_str().map(Path::new) == Some(base.join("web").as_path())
    };
    if status["native"].as_str().map(Path::new)
        != Some(base.join(executable_name("engine_project")).as_path())
        || !web_matches
    {
        return Err(CliError::new(
            "build_corrupt",
            "Build metadata paths differ from its content-addressed bundle",
            json!({"build_id":id}),
        ));
    }
    let verify_payload = |name: &str, file: PathBuf| {
        if status["provenance"]["payloads"][name] != crate::store::file_digest(&file)? {
            return Err(CliError::new(
                "build_corrupt",
                "Compiled payload differs from its provenance",
                json!({"path":file}),
            ));
        }
        Ok(())
    };
    let native = || verify_payload("native", base.join(executable_name("engine_project")));
    if status["provenance"]["format_version"] == 2 {
        // The metadata/browser scan can run alongside the native digest, with
        // native errors retaining their original priority.
        native_build::independent_reads(native, || {
            if verify_web {
                verify_publication(&base, status, id)
            } else {
                verify_publication_metadata(&base, status, id)
            }
        })?;
    } else {
        native()?;
        if verify_web {
            verify_payload("wasm", base.join("web/pkg/engine_web_bg.wasm"))?;
        }
    }
    Ok(base)
}

/// Verify `provenance.json`, `inputs.json`, `identities`, `input_hash`, and the
/// content-addressed `publication_identity` binding.
fn verify_publication_metadata(base: &Path, status: &Value, id: &str) -> Result<(), CliError> {
    let corrupt = || {
        CliError::new(
            "build_corrupt",
            "Published bundle differs from its provenance",
            json!({"build_id":id}),
        )
    };
    let provenance = &status["provenance"];
    let stored: Value = serde_json::from_slice(&read_bounded(
        &base.join("provenance.json"),
        MAX_SOURCE_BYTES,
    )?)
    .map_err(|_| corrupt())?;
    let input_bytes = read_bounded(&base.join("inputs.json"), MAX_SOURCE_BYTES)?;
    let inputs: identity::BuildInputs =
        serde_json::from_slice(&input_bytes).map_err(|_| corrupt())?;
    let input_hash = digest(&input_bytes);
    let identities =
        serde_json::to_value(&inputs.identities).map_err(crate::serialization_error)?;
    let expected_id = if provenance["native_only"] == true {
        native_only_publication_identity(
            &inputs.source_hash,
            &input_hash,
            provenance["payloads"]["native"]
                .as_str()
                .ok_or_else(corrupt)?,
            provenance["native_capture"] == true,
        )
    } else {
        publication_identity(
            &inputs.source_hash,
            &input_hash,
            provenance["payloads"]["native"]
                .as_str()
                .ok_or_else(corrupt)?,
            provenance["payloads"]["wasm"]
                .as_str()
                .ok_or_else(corrupt)?,
            provenance["web_source_hash"].as_str().ok_or_else(corrupt)?,
            provenance["native_capture"] == true,
        )
    };
    if &stored != provenance
        || provenance["build_id"] != id
        || inputs.format_version != 2
        || inputs.source_hash != status["source_hash"]
        || identities != status["identities"]
        || identities != provenance["identities"]
        || provenance["input_hash"] != input_hash
        || identities.as_object().is_none_or(|fields| {
            fields.values().any(|value| {
                value.as_str().is_none_or(|value| {
                    value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
            })
        })
        || expected_id != id
    {
        return Err(corrupt());
    }
    Ok(())
}

/// Compatibility and reuse rely on the complete immutable publication, not
/// merely its two executables. Verify the input index and executing Studio stamp
/// against the same content address before any bytes can be reused.
fn verify_publication(base: &Path, status: &Value, id: &str) -> Result<(), CliError> {
    verify_publication_metadata(base, status, id)?;
    let provenance = &status["provenance"];
    let web = base.join("web");
    let hashes = publication::observe_web(&web, Some(id))?;
    if provenance["payloads"]["web"] != hashes.payload
        || provenance["web_source_hash"] != hashes.source
        || hashes.wasm.as_deref() != provenance["payloads"]["wasm"].as_str()
        || hashes.wasm.is_none()
    {
        return Err(CliError::new(
            "build_corrupt",
            "Published bundle differs from its provenance",
            json!({"build_id":id}),
        ));
    }
    Ok(())
}

const MAX_HISTORICAL_BUILD_SCAN: usize = 256;

/// Scan `.engine/builds/*/` for a previously published, verified format-v2
/// bundle matching `(profile, source_hash, identities)` so rollbacks and branch
/// switches reuse intact publications without recompiling.
fn find_historical_publication(
    root: &Path,
    profile: BuildProfile,
    inputs: &identity::BuildInputs,
    skip_id: Option<&str>,
) -> Option<Value> {
    find_historical_publication_inner(root, profile, inputs, skip_id, true, false).map(|(s, _)| s)
}

fn find_historical_native_publication(
    root: &Path,
    profile: BuildProfile,
    inputs: &identity::BuildInputs,
    skip_id: Option<&str>,
    require_capture: bool,
) -> Option<(Value, PathBuf)> {
    find_historical_publication_inner(root, profile, inputs, skip_id, false, require_capture)
}

fn find_historical_publication_inner(
    root: &Path,
    profile: BuildProfile,
    inputs: &identity::BuildInputs,
    skip_id: Option<&str>,
    verify_web: bool,
    require_capture: bool,
) -> Option<(Value, PathBuf)> {
    if !inputs.boundary.fallback_reasons.is_empty() {
        return None;
    }
    let root = fs::canonicalize(root).ok()?;
    let builds_dir = root.join(".engine/builds");
    let entries = fs::read_dir(&builds_dir).ok()?;
    let mut ids = Vec::new();
    for entry in entries.flatten().take(MAX_HISTORICAL_BUILD_SCAN) {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() || kind.is_symlink() {
            continue;
        }
        let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if id.len() == 64
            && id.bytes().all(|b| b.is_ascii_hexdigit())
            && skip_id != Some(id.as_str())
        {
            ids.push(id);
        }
    }
    ids.sort();
    let expected_identities = serde_json::to_value(&inputs.identities).ok()?;
    for id in ids {
        let base = builds_dir.join(&id);
        let Ok(bytes) = read_bounded(&base.join("provenance.json"), MAX_SOURCE_BYTES) else {
            continue;
        };
        let Ok(provenance) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let is_native_only = provenance["native_only"] == true;
        if provenance["format_version"] != 2
            || provenance["build_id"].as_str() != Some(id.as_str())
            || selected_profile(&provenance) != profile
            || provenance["source_hash"].as_str() != Some(inputs.source_hash.as_str())
            || provenance["identities"] != expected_identities
            || (verify_web && is_native_only)
            || (!is_native_only && provenance["bindgen"].as_str() != Some(BINDGEN_VERSION))
            || (require_capture && provenance["native_capture"] != true)
        {
            continue;
        }
        let candidate = json!({
            "status": "ready",
            "native_only": is_native_only,
            "profile": profile,
            "build_id": id,
            "source_hash": inputs.source_hash,
            "identities": expected_identities,
            "diagnostics": [],
            "native": base.join(executable_name("engine_project")),
            "web": if is_native_only { Value::Null } else { json!(base.join("web")) },
            "provenance": provenance,
        });
        if let Ok(verified_dir) = verified_build_inner(&root, &candidate, verify_web) {
            return Some((candidate, verified_dir));
        }
    }
    None
}

/// Read the atomically selected immutable bundle, including the last good bundle
/// while edits fail to build. The service must switch JS/Wasm with its API worker.
pub fn selected_web(root: &Path) -> Option<PathBuf> {
    let saved = saved_status(root);
    let id = saved["build_id"].as_str()?;
    if id.len() != 64 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(root.join(".engine/builds").join(id).join("web"))
}

/// Return a verified current bundle, compiling and selecting one when necessary.
/// This is an effectful operation: it can run Cargo and invalidate old saves by
/// publishing a changed simulation identity. Read-only callers should use `status`.
pub fn ensure_current_build(root: &Path) -> Result<Value, CliError> {
    let value = status(root)?;
    if value["status"] != "ready"
        || value["stale"] == true
        || value["provenance"]["native_only"] == true
    {
        return build_with_profile(root, selected_profile(&value));
    }
    verified_build(root, &value)?;
    Ok(value)
}

/// Return a verified current native build for native-only commands (`engine test`)
/// without requiring `wasm-bindgen` when it is absent. Reuses an intact paired
/// build if already current; falls back to `--native-only` when `wasm-bindgen`
/// is unavailable.
fn ensure_current_native_build(root: &Path) -> Result<Value, CliError> {
    let value = status(root)?;
    if value["status"] == "ready" && value["stale"] != true {
        verified_native_build(root, &value)?;
        return Ok(value);
    }
    let (_, manifest) = manifest(root)?;
    let profile = selected_profile(&value);
    if prerequisites::check_bindgen(&manifest).is_ok() {
        build_with_profile(root, profile)
    } else {
        build_native_only(root, profile)
    }
}

/// Whether this host cannot produce the paired Wasm build (no matching `wasm-bindgen`).
/// Native-only routes use it to decide before any compilation starts.
pub(crate) fn web_build_prerequisite_missing(manifest: &Manifest) -> bool {
    prerequisites::check_bindgen(manifest).is_err()
}

/// Compatibility alias for `ensure_current_build`; this may compile and select.
pub fn current_build(root: &Path) -> Result<Value, CliError> {
    ensure_current_build(root)
}

/// Verify a selected publication without compiling or persisting refreshed status.
pub(crate) fn observe_current_build(root: &Path) -> Result<Value, CliError> {
    verify_current_status(root, status(root)?)
}

/// Verify a selected publication's provenance, inputs and native executable
/// without hashing the ~48 MiB `web/` directory (for native-only read operations).
pub(crate) fn observe_current_native_build(root: &Path) -> Result<Value, CliError> {
    verify_current_status_inner(root, status(root)?, false)
}

fn verify_current_status(root: &Path, build: Value) -> Result<Value, CliError> {
    let verify_web = build["provenance"]["native_only"] != true;
    verify_current_status_inner(root, build, verify_web)
}

fn verify_current_status_inner(
    root: &Path,
    build: Value,
    verify_web: bool,
) -> Result<Value, CliError> {
    if build["status"] != "ready" || build["stale"] == true {
        let profile = selected_profile(&build).name();
        let remediation = json!({
            "command": ["engine", "build", "--project", display_path(root), "--profile", profile],
            "mcp_tool": "engine_build",
            "note": "Run an explicit build to refresh the selected application before retrying this read-only operation."
        });
        return Err(CliError::new(
            "build_not_fresh",
            "This read-only operation requires a fresh selected build; run engine build explicitly first",
            json!({
                "status": build["status"],
                "stale": build["stale"],
                "invalidation": build["invalidation"],
                "rebuild_plan": build["rebuild_plan"],
                "build_settings": build["build_settings"],
                "remediation": remediation,
            }),
        ));
    }
    if verify_web {
        verified_build(root, &build)?;
    } else {
        verified_native_build(root, &build)?;
    }
    Ok(build)
}

#[cfg(test)]
mod tests;
