//! Private dev-native compilation shared by feedback routes. Never publishes.
use super::{
    BuildProfile, BuildSelectionGuard, artifact_path,
    cargo::{self, CargoPhase},
    guard_build_selection,
    identity::NativeObservation,
    manifest, prerequisites, require_unchanged_inputs,
};
use crate::{CliError, project::Project, store::file_digest};
use serde_json::{Value, json};
use std::{path::PathBuf, process::Command, time::Instant};

pub(super) struct PreparedNativeBuild {
    // Serialize the private Cargo artifact through the entire worker invocation.
    pub _selection: BuildSelectionGuard,
    pub artifact: NativeArtifact,
}

pub(super) struct NativeArtifact {
    pub root: PathBuf,
    pub sources: NativeObservation,
    pub native: PathBuf,
    pub executable_hash: String,
    pub cargo_output: Value,
    pub build_cache_seed: Value,
    pub resolution_ms: f64,
    pub native_ms: f64,
    pub integrity_ms: f64,
}

pub(super) fn prepare(
    project: &Project,
    expected_source: Option<&str>,
) -> Result<PreparedNativeBuild, CliError> {
    let selection = guard_build_selection(project.root())?;
    prepare_with_guard(project, expected_source, selection)
}

pub(super) fn prepare_with_guard(
    project: &Project,
    expected_source: Option<&str>,
    selection: BuildSelectionGuard,
) -> Result<PreparedNativeBuild, CliError> {
    prepare_with_options(project, expected_source, selection, false)
}

pub(super) fn prepare_capture(project: &Project) -> Result<PreparedNativeBuild, CliError> {
    prepare_with_options(project, None, guard_build_selection(project.root())?, true)
}

fn prepare_with_options(
    project: &Project,
    expected_source: Option<&str>,
    selection: BuildSelectionGuard,
    capture: bool,
) -> Result<PreparedNativeBuild, CliError> {
    let (root, manifest) = manifest(project.root())?;
    // Reject stale observed work before Cargo can compile a newer application.
    if let Some(expected) = expected_source {
        require_unchanged_inputs(&root, &manifest, BuildProfile::Dev, expected)?;
    }
    // These are independent observations of the locked project. Both must
    // succeed before Cargo receives the identity derived from the source bytes.
    let ((graph, resolution_ms), (sources, mut integrity_ms)) = independent_reads(
        || {
            let started = Instant::now();
            let graph = locked_dependencies(&root, &manifest)?;
            Ok((graph, started.elapsed().as_secs_f64() * 1000.))
        },
        || {
            let started = Instant::now();
            let sources = NativeObservation::resolve(&root, &manifest)?;
            Ok((sources, started.elapsed().as_secs_f64() * 1000.))
        },
    )?;
    let inputs = &sources.inputs;
    if expected_source.is_some_and(|expected| inputs.source_hash != expected) {
        return Err(CliError::new(
            "build_inputs_changed",
            "Source changed before native compilation",
            json!({"expected":expected_source,"actual":inputs.source_hash}),
        ));
    }
    let build_cache_seed = super::cache_seed::seed(
        &root,
        &manifest,
        inputs,
        BuildProfile::Dev,
        &graph,
        super::cache_seed::SeedTargets::Host,
    );
    drop(graph);
    let compile_started = Instant::now();
    let mut diagnostics = Vec::new();
    let mut arguments = vec!["build", "--locked", "-p", "engine_project_native"];
    if capture {
        arguments.extend(["--features", "engine_cli/native-capture"]);
    }
    let artifacts = cargo::run_cargo(
        &root,
        &arguments,
        &inputs.identities.simulation,
        &inputs.identities.authoring,
        &mut diagnostics,
        BuildProfile::Dev,
        CargoPhase::NativeBuild,
    )?;
    let native_ms = compile_started.elapsed().as_secs_f64() * 1000.;
    let integrity_started = Instant::now();
    let ((), (native, executable_hash)) = independent_reads(
        || sources.verify(),
        || {
            let native = artifact_path(&root, artifacts.native.clone(), "native")?;
            let hash = file_digest(&native)?;
            Ok((native, hash))
        },
    )?;
    integrity_ms += integrity_started.elapsed().as_secs_f64() * 1000.;
    Ok(PreparedNativeBuild {
        _selection: selection,
        artifact: NativeArtifact {
            root,
            sources,
            native,
            executable_hash,
            cargo_output: serde_json::to_value(artifacts.report.summary())
                .map_err(crate::serialization_error)?,
            build_cache_seed,
            resolution_ms,
            native_ms,
            integrity_ms,
        },
    })
}

fn locked_dependencies(
    root: &std::path::Path,
    manifest: &super::Manifest,
) -> Result<Value, CliError> {
    let mut command = Command::new("cargo");
    command
        .arg(prerequisites::rust_selector())
        .args(["metadata", "--locked", "--format-version", "1"])
        .env_remove(super::cache_seed::SOURCE_VARIABLE)
        .current_dir(root);
    manifest.build.apply(&mut command);
    let metadata = command
        .output()
        .map_err(|cause| prerequisites::start_error("cargo_metadata", &command, cause))?;
    if !metadata.status.success() {
        return Err(CliError::new(
            "build_failed",
            "Cargo could not resolve the locked project",
            json!({"phase":"dependency_resolution","exit_code":metadata.status.code(),"stderr":super::output::capture_stream(metadata.stderr.as_slice(), 16 * 1024)}),
        ));
    }
    let graph: Value =
        serde_json::from_slice(&metadata.stdout).map_err(crate::serialization_error)?;
    super::validate_dependency_roots(root, manifest, &graph)?;
    Ok(graph)
}

/// Join both observations at the same guard boundary, preserving error priority.
pub(super) fn independent_reads<A, B: Send>(
    first: impl FnOnce() -> Result<A, CliError>,
    second: impl FnOnce() -> Result<B, CliError> + Send,
) -> Result<(A, B), CliError> {
    if std::thread::available_parallelism().map_or(true, |n| n.get() == 1) {
        return Ok((first()?, second()?));
    }
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .name("build-integrity".into())
            .spawn_scoped(scope, second)
            .map_err(|error| CliError::new("source_scan_failed", error.to_string(), json!({})))?;
        let primary = first();
        let secondary = worker.join().map_err(|_| {
            CliError::new(
                "source_scan_failed",
                "Build integrity reader panicked",
                json!({}),
            )
        });
        Ok((primary?, secondary??))
    })
}
