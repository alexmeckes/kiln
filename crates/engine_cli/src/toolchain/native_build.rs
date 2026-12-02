//! Private dev-native compilation shared by feedback routes. Never publishes.
use super::{
    BuildProfile, BuildSelectionGuard, artifact_path,
    cargo::{self, CargoPhase},
    identity::{BuildInputs, NativeObservation},
    manifest, prerequisites,
    progress::PhaseProgress,
};
use crate::{CliError, project::Project, store::file_digest};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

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
    pub publication_id: Option<String>,
    pub cargo_output: Value,
    pub build_cache_seed: Value,
    pub resolution_ms: f64,
    pub native_ms: f64,
    pub integrity_ms: f64,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum NativeUse {
    Feedback,
    Capture,
    Authoring,
    Play(BuildProfile),
}

/// Native play reconciles the lock before observing source identity and keeps its profile.
pub(super) fn prepare_profile(
    project: &Project,
    profile: BuildProfile,
    selection: BuildSelectionGuard,
) -> Result<PreparedNativeBuild, CliError> {
    prepare_with_guard(project, None, selection, NativeUse::Play(profile))
}

pub(super) fn prepare_with_guard(
    project: &Project,
    expected_source: Option<&str>,
    selection: BuildSelectionGuard,
    purpose: NativeUse,
) -> Result<PreparedNativeBuild, CliError> {
    let profile = match purpose {
        NativeUse::Play(profile) => profile,
        _ => BuildProfile::Dev,
    };
    let play = matches!(purpose, NativeUse::Play(_));
    let (root, manifest) = manifest(project.root())?;
    let resolve_dependencies = || {
        let started = Instant::now();
        let _phase = play.then(|| PhaseProgress::start("dependency_resolution"));
        let graph = dependencies(&root, &manifest, !play)?;
        Ok((graph, started.elapsed().as_secs_f64() * 1000.))
    };
    let observe = || {
        let started = Instant::now();
        let _phase = play.then(|| PhaseProgress::start("source_observation"));
        let sources = NativeObservation::resolve_profile(&root, &manifest, profile)?;
        Ok((sources, started.elapsed().as_secs_f64() * 1000.))
    };
    let check_publication = |sources: &NativeObservation| {
        let started = Instant::now();
        let publication = match purpose {
            NativeUse::Authoring | NativeUse::Feedback => published_native(&root, &sources.inputs),
            NativeUse::Play(_) | NativeUse::Capture => None,
        };
        (publication, started.elapsed().as_secs_f64() * 1000.)
    };
    let observe_candidate = || {
        let (sources, observe_ms) = observe()?;
        let (publication, check_ms) = check_publication(&sources);
        Ok((sources, publication, observe_ms + check_ms))
    };
    // Locked metadata and immutable publication reads are independent. A request
    // with an original authoring context must check its source hash before Cargo.
    let ((graph, resolution_ms), (sources, publication, mut integrity_ms)) =
        if let Some(expected) = expected_source {
            let (sources, observe_ms) = observe()?;
            super::require_source_hash(expected, &sources.inputs.source_hash)?;
            let (dependencies, (publication, check_ms)) =
                independent_reads(resolve_dependencies, || Ok(check_publication(&sources)))?;
            (dependencies, (sources, publication, observe_ms + check_ms))
        } else if play {
            // Play may reconcile Cargo.lock. Observe its source identity afterwards.
            (resolve_dependencies()?, observe_candidate()?)
        } else {
            independent_reads(resolve_dependencies, observe_candidate)?
        };
    let inputs = &sources.inputs;
    // An edit during metadata must invalidate both publication reuse and a guarded
    // fallback build. Never advance an authoring request to the changed sources.
    if publication.is_some() || expected_source.is_some() {
        let checking = Instant::now();
        sources.verify()?;
        integrity_ms += checking.elapsed().as_secs_f64() * 1000.;
    }
    if let Some(publication) = publication {
        return Ok(PreparedNativeBuild {
            _selection: selection,
            artifact: NativeArtifact {
                root,
                sources,
                native: publication.path,
                executable_hash: publication.sha256,
                publication_id: Some(publication.id),
                cargo_output: serde_json::to_value(cargo::CargoReport::default().summary())
                    .map_err(crate::serialization_error)?,
                build_cache_seed: json!({"status":"not_needed","reason":"verified_publication_reused"}),
                native_ms: 0.,
                resolution_ms,
                integrity_ms,
            },
        });
    }
    let build_cache_seed = super::cache_seed::seed(
        &root,
        &manifest,
        inputs,
        profile,
        &graph,
        super::cache_seed::SeedTargets::Host,
    );
    drop(graph);
    let compile_started = Instant::now();
    let mut diagnostics = Vec::new();
    let mut arguments = vec!["build", "--locked", "-p", "engine_project_native"];
    if purpose == NativeUse::Capture {
        arguments.extend(["--features", "engine_cli/native-capture"]);
    }
    let artifacts = cargo::run_cargo(
        &root,
        &arguments,
        &inputs.identities.simulation,
        &inputs.identities.authoring,
        &mut diagnostics,
        profile,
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
            publication_id: None,
            cargo_output: serde_json::to_value(artifacts.report.summary())
                .map_err(crate::serialization_error)?,
            build_cache_seed,
            resolution_ms,
            native_ms,
            integrity_ms,
        },
    })
}

struct PublishedNative {
    id: String,
    path: PathBuf,
    sha256: String,
}

fn published_native(root: &Path, inputs: &BuildInputs) -> Option<PublishedNative> {
    let status = super::saved_profile_status(root, BuildProfile::Dev);
    if !inputs.boundary.fallback_reasons.is_empty()
        || status["status"] != "ready"
        || status["profile"] != "dev"
        || status["provenance"]["format_version"] != 2
        || status["source_hash"] != inputs.source_hash
    {
        return None;
    }
    let directory = super::verified_build(root, &status).ok()?;
    let path = directory.join(super::executable_name("engine_project"));
    if path.canonicalize().ok()? != path {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path.metadata().ok()?.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    Some(PublishedNative {
        id: status["build_id"].as_str()?.to_owned(),
        path,
        sha256: status["provenance"]["payloads"]["native"]
            .as_str()?
            .to_owned(),
    })
}

/// A retained worker must still belong to the originally admitted publication
/// at the operation's result or precommit boundary.
pub(super) fn matches_published_native(
    root: &Path,
    inputs: &BuildInputs,
    id: &str,
    native: &Path,
    executable_hash: &str,
) -> bool {
    published_native(root, inputs).is_some_and(|current| {
        current.id == id && current.path == native && current.sha256 == executable_hash
    })
}

impl NativeArtifact {
    pub(super) fn verify_publication(&self) -> Result<(), CliError> {
        if let Some(id) = &self.publication_id
            && !matches_published_native(
                &self.root,
                &self.sources.inputs,
                id,
                &self.native,
                &self.executable_hash,
            )
        {
            return Err(CliError::new(
                "feedback_build_changed",
                "The retained development publication changed during feedback",
                json!({"build_id":id}),
            ));
        }
        Ok(())
    }
}

fn dependencies(
    root: &std::path::Path,
    manifest: &super::Manifest,
    locked: bool,
) -> Result<Value, CliError> {
    let mut command = Command::new("cargo");
    command
        .arg(prerequisites::rust_selector())
        .args(["metadata", "--format-version", "1"])
        .env_remove(super::cache_seed::SOURCE_VARIABLE)
        .current_dir(root);
    if locked {
        command.arg("--locked");
    }
    manifest.build.apply(&mut command);
    super::physics_selection::build_features(manifest, CargoPhase::NativeBuild, &mut command)?;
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

// Both observations must finish before invoking game code or exposing a result.
pub(super) fn verify_build_boundary<T>(
    warm: bool,
    sources: impl FnOnce() -> Result<T, CliError>,
    executables: impl FnOnce() -> Result<(), CliError> + Send,
) -> Result<T, CliError> {
    if warm {
        return independent_reads(sources, executables).map(|(value, ())| value);
    }
    let value = sources()?;
    executables()?;
    Ok(value)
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
