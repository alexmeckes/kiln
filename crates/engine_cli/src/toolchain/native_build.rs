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
    FeedbackPlatform,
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
            NativeUse::Play(_) => None,
            _ => published_native(&root, &sources.inputs, purpose == NativeUse::Capture),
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
    // Skip `cargo metadata --locked` completely whenever a verified published
    // dev build already matches the current source observation.
    let ((graph, resolution_ms), (sources, publication, mut integrity_ms)) = if let Some(expected) =
        expected_source
    {
        let (sources, observe_ms) = observe()?;
        super::require_source_hash(expected, &sources.inputs.source_hash)?;
        let (publication, check_ms) = check_publication(&sources);
        let dependencies = if publication.is_some() {
            (None, 0.)
        } else {
            let (graph, ms) = resolve_dependencies()?;
            (Some(graph), ms)
        };
        (dependencies, (sources, publication, observe_ms + check_ms))
    } else if play {
        // Play may reconcile Cargo.lock. Observe its source identity afterwards.
        let (graph, ms) = resolve_dependencies()?;
        ((Some(graph), ms), observe_candidate()?)
    } else if has_candidate_dev_publication(&root) {
        let (sources, publication, integrity_ms) = observe_candidate()?;
        let dependencies = if publication.is_some() {
            (None, 0.)
        } else {
            let (graph, ms) = resolve_dependencies()?;
            (Some(graph), ms)
        };
        (dependencies, (sources, publication, integrity_ms))
    } else {
        let ((graph, ms), observed) = independent_reads(resolve_dependencies, observe_candidate)?;
        ((Some(graph), ms), observed)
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
    let graph = graph.expect("dependencies resolved when compiling");
    let build_cache_seed = super::cache_seed::seed(
        &root,
        &manifest,
        inputs,
        profile,
        &graph,
        super::cache_seed::SeedTargets::Host,
    );
    let compile_started = Instant::now();
    let mut diagnostics = Vec::new();
    let mut arguments = vec!["build", "--locked", "-p", "engine_project_native"];
    let example = compact_example(&graph, purpose);
    let slim_feedback = matches!(purpose, NativeUse::Feedback | NativeUse::FeedbackPlatform)
        && example == Some("engine_project")
        && wrapper_has_full_cli_feature(&graph);
    let needs_platform_mock = purpose == NativeUse::FeedbackPlatform
        && slim_feedback
        && super::physics_selection::supports_feature(
            &manifest.engine_path,
            "engine_cli",
            "platform-mock",
        )?;
    let needs_legacy_full_cli = !slim_feedback
        && !wrapper_has_full_cli_feature(&graph)
        && super::physics_selection::supports_feature(
            &manifest.engine_path,
            "engine_cli",
            "full-cli",
        )?;
    if slim_feedback {
        arguments.push("--no-default-features");
    }
    if let Some(name) = example {
        arguments.extend([
            "--example",
            name,
            "--features",
            "engine_project_native/engine-feedback-worker",
        ]);
    }
    drop(graph);
    if needs_platform_mock {
        arguments.extend(["--features", "engine_cli/platform-mock"]);
    }
    if needs_legacy_full_cli {
        arguments.extend(["--features", "engine_cli/full-cli"]);
    }
    if purpose == NativeUse::Capture {
        arguments.extend(["--features", "engine_cli/native-capture"]);
    }
    let artifacts = cargo::run_cargo(
        &root,
        &arguments,
        cargo::FactoryEnvironment::native(inputs),
        &mut diagnostics,
        profile,
        CargoPhase::NativeBuild,
    )?;
    let native_ms = compile_started.elapsed().as_secs_f64() * 1000.;
    let integrity_started = Instant::now();
    let ((), (native, executable_hash)) = independent_reads(
        || sources.verify(),
        || {
            let output = match example {
                Some("engine_authoring") => &artifacts.authoring_example,
                Some(_) => &artifacts.feedback_example,
                None => &artifacts.native,
            };
            let native = artifact_path(&root, output.clone(), "native")?;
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

/// Returns `true` when `engine_project_native` declares an explicit `full-cli`
/// feature gating `src/main.rs` and `src/authoring.rs`, allowing feedback
/// workers to compile with `--no-default-features` and skip heavy CLI crates.
pub(super) fn wrapper_has_full_cli_feature(graph: &Value) -> bool {
    let Some(packages) = graph["packages"].as_array() else {
        return false;
    };
    let Some(members) = graph["workspace_members"].as_array() else {
        return false;
    };
    packages.iter().any(|package| {
        package["name"] == "engine_project_native"
            && members.contains(&package["id"])
            && package["features"]
                .as_object()
                .is_some_and(|features| features.contains_key("full-cli"))
    })
}

/// A gated example leaves the normal binary, default features and publication
/// intact. Cargo includes dev dependencies in example builds, so use the normal
/// wrapper if the example could introduce another dependency or feature.
pub(super) fn compact_example(graph: &Value, purpose: NativeUse) -> Option<&'static str> {
    let name = match purpose {
        NativeUse::Feedback | NativeUse::FeedbackPlatform | NativeUse::Capture => "engine_project",
        NativeUse::Authoring => "engine_authoring",
        NativeUse::Play(_) => return None,
    };
    let packages = graph["packages"].as_array()?;
    let members = graph["workspace_members"].as_array()?;
    packages
        .iter()
        .any(|package| {
            package["name"] == "engine_project_native"
                && members.contains(&package["id"])
                && package["features"]["engine-feedback-worker"]
                    .as_array()
                    .is_some_and(Vec::is_empty)
                && package["dependencies"]
                    .as_array()
                    .is_some_and(|deps| deps.iter().all(|dep| dep["kind"] != "dev"))
                && package["targets"].as_array().is_some_and(|targets| {
                    targets.iter().any(|target| {
                        let req = &target["required-features"];
                        let valid_req = if name == "engine_authoring" {
                            *req == json!(["engine-feedback-worker"])
                                || *req == json!(["full-cli", "engine-feedback-worker"])
                        } else {
                            *req == json!(["engine-feedback-worker"])
                        };
                        target["name"] == name
                            && target["kind"] == json!(["example"])
                            && target["crate_types"] == json!(["bin"])
                            && valid_req
                    })
                })
        })
        .then_some(name)
}

fn has_candidate_dev_publication(root: &Path) -> bool {
    if super::saved_profile_status(root, BuildProfile::Dev)["status"] == "ready" {
        return true;
    }
    std::fs::read_dir(root.join(".engine/builds"))
        .ok()
        .is_some_and(|mut entries| entries.any(|entry| entry.is_ok()))
}

fn published_native(
    root: &Path,
    inputs: &BuildInputs,
    require_capture: bool,
) -> Option<PublishedNative> {
    if !inputs.boundary.fallback_reasons.is_empty() {
        return None;
    }
    let finalize = |status: &Value, directory: PathBuf| -> Option<PublishedNative> {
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
    };
    let status = super::saved_profile_status(root, BuildProfile::Dev);
    if status["status"] == "ready"
        && status["profile"] == "dev"
        && status["provenance"]["format_version"] == 2
        && (!require_capture || status["provenance"]["native_capture"] == true)
        && status["source_hash"] == inputs.source_hash
        && let Ok(directory) = super::verified_native_build(root, &status)
        && let Some(found) = finalize(&status, directory)
    {
        return Some(found);
    }
    let (historical, directory) = super::find_historical_native_publication(
        root,
        BuildProfile::Dev,
        inputs,
        status["build_id"].as_str(),
        require_capture,
    )?;
    finalize(&historical, directory)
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
    published_native(root, inputs, false).is_some_and(|current| {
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
    let mut command = cargo::project_metadata(root);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_feedback_requires_the_workspace_wrappers_empty_feature_and_gated_example() {
        let graph = json!({
            "workspace_members": ["wrapper"],
            "packages": [{
                "id": "wrapper", "name": "engine_project_native", "dependencies": [],
                "features": {"engine-feedback-worker": []},
                "targets": [{"name": "engine_project", "kind": ["example"], "crate_types": ["bin"],
                             "required-features": ["engine-feedback-worker"]}]
            }]
        });
        assert_eq!(
            compact_example(&graph, NativeUse::Feedback),
            Some("engine_project")
        );
        assert_eq!(compact_example(&graph, NativeUse::Authoring), None);
        let mut authoring = graph.clone();
        authoring["packages"][0]["targets"][0]["name"] = json!("engine_authoring");
        assert_eq!(
            compact_example(&authoring, NativeUse::Authoring),
            Some("engine_authoring")
        );
        assert_eq!(compact_example(&authoring, NativeUse::Feedback), None);
        assert_eq!(
            compact_example(&authoring, NativeUse::Play(BuildProfile::Dev)),
            None
        );
        assert!(!wrapper_has_full_cli_feature(&graph));
        let slim = json!({
            "workspace_members": ["wrapper"],
            "packages": [{
                "id": "wrapper", "name": "engine_project_native", "dependencies": [],
                "features": {
                    "default": ["full-cli"],
                    "full-cli": ["engine_cli/full-cli"],
                    "engine-feedback-worker": []
                },
                "targets": [
                    {"name": "engine_project", "kind": ["example"], "crate_types": ["bin"],
                     "required-features": ["engine-feedback-worker"]},
                    {"name": "engine_authoring", "kind": ["example"], "crate_types": ["bin"],
                     "required-features": ["full-cli", "engine-feedback-worker"]}
                ]
            }]
        });
        assert!(wrapper_has_full_cli_feature(&slim));
        assert_eq!(
            compact_example(&slim, NativeUse::Feedback),
            Some("engine_project")
        );
        assert_eq!(
            compact_example(&slim, NativeUse::FeedbackPlatform),
            Some("engine_project")
        );
        assert_eq!(
            compact_example(&slim, NativeUse::Authoring),
            Some("engine_authoring")
        );
        for (pointer, value) in [
            ("/workspace_members", json!([])),
            ("/packages/0/targets", json!([])),
            ("/packages/0/targets/0/required-features", json!([])),
            (
                "/packages/0/features/engine-feedback-worker",
                json!(["game/extra"]),
            ),
            ("/packages/0/dependencies", json!([{"kind":"dev"}])),
        ] {
            let mut other = graph.clone();
            *other.pointer_mut(pointer).unwrap() = value;
            assert_eq!(
                compact_example(&other, NativeUse::Feedback),
                None,
                "{pointer}"
            );
        }
    }

    #[test]
    fn candidate_dev_publication_detects_ready_status_or_retained_builds() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!has_candidate_dev_publication(dir.path()));

        let builds = dir.path().join(".engine/builds");
        std::fs::create_dir_all(&builds).unwrap();
        assert!(!has_candidate_dev_publication(dir.path()));

        std::fs::create_dir_all(builds.join("build-1")).unwrap();
        assert!(has_candidate_dev_publication(dir.path()));

        std::fs::remove_dir_all(&builds).unwrap();
        assert!(!has_candidate_dev_publication(dir.path()));

        crate::toolchain::save_profile_status(
            dir.path(),
            BuildProfile::Dev,
            &json!({"status": "ready", "profile": "dev"}),
            false,
        )
        .unwrap();
        assert!(has_candidate_dev_publication(dir.path()));
    }
}
