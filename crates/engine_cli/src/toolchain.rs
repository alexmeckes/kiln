//! Trusted local Rust application builds and transport-independent project dispatch.
//!
//! Pure toolchain subsystems (`cargo`, `identity`, `physics_selection`, `cache_seed`,
//! `desktop`, `android`, `ios`, `scaffold`, `wasm_opt`, `source_inputs`, `build_ops`, etc.)
//! live in [`engine_cli_toolchain`] and are re-exported here for 100% backwards compatibility.

mod application_identity;
mod bridge;
mod cli_source_stamp;
pub mod feedback;
pub mod native_authoring;
pub(crate) mod native_play;
pub mod operation_session;
mod serve;
mod service_process;
mod test_suite;
pub(crate) mod web_play;

#[cfg(test)]
pub(crate) use engine_cli_toolchain::fingerprint;
pub use engine_cli_toolchain::{
    BINDGEN_VERSION, BuildProfile, BuildRequest, BuildSettings, MAX_SOURCE_BYTES, Manifest,
    ManifestRuntime, ScaffoldOptions, ScaffoldTemplate, display_path, has_manifest, manifest,
    scaffold, scaffold_with_options, scaffold_with_template, selected_web, status,
};
pub(crate) use engine_cli_toolchain::{
    BuildSelectionGuard, android_features, build_android_player, build_ios_player,
    build_native_player, build_shell, desktop, executable_limit, guard_build_selection,
    observe_current_build, observe_current_native_build, package_android_apk, package_ios_app,
    prerequisites, verify_web_binding_input, web_build_prerequisite_missing,
};
#[allow(unused_imports)]
use engine_cli_toolchain::{
    PhaseProgress, artifact_path, bindgen_args, bindgen_package, cache_seed, canonical_or_raw,
    cargo::{self, CargoArtifacts, CargoPhase, run_cargo},
    copy_tree, emit, executable_name, find_historical_native_publication,
    find_historical_publication, identity, mini_toml, native_build,
    native_only_publication_identity, output, packaging, physics_selection, progress, publication,
    published_inputs, refresh_status_from_inputs, require_source_hash, require_unchanged_inputs,
    resolve_sdk_root_from, save_failed_status, save_profile_status, save_status,
    saved_profile_status, saved_status, scaffold as scaffold_mod, selected_profile, source_files,
    source_inputs, target_directory, validate_dependency_roots, verified_build,
    verified_native_build, verify_bridge, verify_current_status, verify_current_status_inner,
    verify_publication, verify_publication_metadata, wasm_opt,
};
#[cfg(test)]
use engine_cli_toolchain::{
    cargo_config_inputs, manifest_input, metadata_path, publication_identity,
};

use bridge::call_application;
pub use bridge::{
    dispatch, dispatch_read_only, execute_bridge, test_project, test_project_with_options,
    test_rust_project, test_rust_target,
};
pub(crate) use bridge::{execute_bridge_bytes, test_project_request};
use serve::BuildObservations;
pub(crate) use serve::ReloadStatus;
pub use serve::{
    dev, reload_status, serve_network_project, serve_network_project_with_all_transports,
    serve_network_project_with_native, serve_network_project_with_transports, serve_project,
};
use service_process::{ServiceChild, ServiceMode, ServiceRequest};
pub use test_suite::TestOptions;

#[allow(unused_imports)]
use crate::{
    Cli, CliError, Command,
    project::{Project, confined_path},
    store::{atomic_write, atomic_write_new, digest, read_bounded},
};
use serde_json::{Value, json};
#[allow(unused_imports)]
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command as Process, Stdio},
    time::{Duration, Instant},
};
use uuid::Uuid;

fn verify_native_application(
    root: &Path,
    native_artifact: &Path,
    expected: &identity::Identities,
) -> Result<bool, CliError> {
    application_identity::verify(root, native_artifact, expected).map(|caps| caps.native_capture)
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

pub fn build(path: &Path) -> Result<Value, CliError> {
    build_with_profile(path, BuildProfile::Release)
}

pub fn build_with_profile(path: &Path, profile: BuildProfile) -> Result<Value, CliError> {
    let result = build_profile_inner(path, profile, true, false);
    operation_session::invalidate_active(path);
    result
}

/// Compile and publish only the native application without Wasm or wasm-bindgen.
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

fn build_profile(path: &Path, profile: BuildProfile, select: bool) -> Result<Value, CliError> {
    build_profile_inner(path, profile, select, false)
}

fn build_profile_inner(
    path: &Path,
    profile: BuildProfile,
    select: bool,
    native_only: bool,
) -> Result<Value, CliError> {
    engine_cli_toolchain::build_profile_with_verifier(
        path,
        profile,
        select,
        native_only,
        verify_native_application,
    )
}

/// Return a verified current bundle, compiling and selecting one when necessary.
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
/// without requiring `wasm-bindgen` when it is absent.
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

/// Compatibility alias for `ensure_current_build`; this may compile and select.
pub fn current_build(root: &Path) -> Result<Value, CliError> {
    ensure_current_build(root)
}

#[cfg(test)]
mod scaffold_tests;
#[cfg(test)]
mod tests;
