//! Private native compilation of `engine_project_native` shared by feedback
//! (dev) and native play (either profile). Never publishes.
use super::{
    BuildProfile, BuildSelectionGuard, Manifest, artifact_path,
    cargo::{self, CargoPhase},
    guard_build_selection,
    identity::{self, BuildInputs},
    manifest, prerequisites,
    progress::PhaseProgress,
    require_unchanged_inputs,
};
use crate::{CliError, project::Project, store::digest};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command, time::Instant};

pub(super) struct PreparedNativeBuild {
    // Serialize the private Cargo artifact through the entire worker invocation.
    pub _selection: BuildSelectionGuard,
    pub root: PathBuf,
    pub manifest: Manifest,
    pub inputs: BuildInputs,
    pub native: PathBuf,
    pub executable_hash: String,
    pub cargo_output: Value,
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
    prepare_with_options(
        project,
        expected_source,
        selection,
        Options::feedback(false),
    )
}

pub(super) fn prepare_capture(project: &Project) -> Result<PreparedNativeBuild, CliError> {
    prepare_with_options(
        project,
        None,
        guard_build_selection(project.root())?,
        Options::feedback(true),
    )
}

/// Native play builds the worker for its own profile and reports its phases.
pub(super) fn prepare_profile(
    project: &Project,
    profile: BuildProfile,
    selection: BuildSelectionGuard,
) -> Result<PreparedNativeBuild, CliError> {
    prepare_with_options(project, None, selection, Options::play(profile))
}

fn metadata_command(root: &std::path::Path, manifest: &Manifest, locked: bool) -> Command {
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
    command
}

struct Options {
    profile: BuildProfile,
    capture: bool,
    /// Emit `dependency_resolution` and `source_observation` progress. Feedback
    /// has never reported them; its stderr stays as it was.
    phases: bool,
    /// Resolve with `--locked`. Feedback runs after a build has reconciled the
    /// scaffold's seeded lock. Native play can be a fresh game's first build,
    /// so it reconciles like `production_build` and the lock enters the source
    /// hash observed right after.
    locked: bool,
}

impl Options {
    fn play(profile: BuildProfile) -> Self {
        Self {
            profile,
            capture: false,
            phases: true,
            locked: false,
        }
    }

    fn feedback(capture: bool) -> Self {
        Self {
            profile: BuildProfile::Dev,
            capture,
            phases: false,
            locked: true,
        }
    }
}

fn prepare_with_options(
    project: &Project,
    expected_source: Option<&str>,
    selection: BuildSelectionGuard,
    options: Options,
) -> Result<PreparedNativeBuild, CliError> {
    let Options {
        profile,
        capture,
        phases,
        locked,
    } = options;
    let phase = |name: &'static str| phases.then(|| PhaseProgress::start(name));
    let (root, manifest) = manifest(project.root())?;
    // Reject stale observed work before Cargo can compile a newer application.
    if let Some(expected) = expected_source {
        require_unchanged_inputs(&root, &manifest, profile, expected)?;
    }
    let resolving = Instant::now();
    let resolution = phase("dependency_resolution");
    let mut command = metadata_command(&root, &manifest, locked);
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
    super::validate_dependency_roots(&root, &manifest, &graph)?;
    drop(resolution);
    let resolution_ms = resolving.elapsed().as_secs_f64() * 1000.;
    let integrity_started = Instant::now();
    let observation = phase("source_observation");
    let inputs = identity::observe(&root, &manifest, profile)?;
    drop(observation);
    if expected_source.is_some_and(|expected| inputs.source_hash != expected) {
        return Err(CliError::new(
            "build_inputs_changed",
            "Source changed before native compilation",
            json!({"expected":expected_source,"actual":inputs.source_hash}),
        ));
    }
    let mut integrity_ms = integrity_started.elapsed().as_secs_f64() * 1000.;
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
        profile,
        CargoPhase::NativeBuild,
    )?;
    let native_ms = compile_started.elapsed().as_secs_f64() * 1000.;
    let integrity_started = Instant::now();
    require_unchanged_inputs(&root, &manifest, profile, &inputs.source_hash)?;
    let native = artifact_path(&root, artifacts.native.clone(), "native")?;
    let executable_hash = digest(&fs::read(&native).map_err(|cause| CliError::io(&native, cause))?);
    integrity_ms += integrity_started.elapsed().as_secs_f64() * 1000.;
    Ok(PreparedNativeBuild {
        _selection: selection,
        root,
        manifest,
        inputs,
        native,
        executable_hash,
        cargo_output: serde_json::to_value(artifacts.report.summary())
            .map_err(crate::serialization_error)?,
        resolution_ms,
        native_ms,
        integrity_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect()
    }

    /// A fresh scaffold's seeded SDK lock lists packages its workspace does not
    /// use, so `cargo metadata --locked` cannot start the first native play.
    /// Feedback runs after a build reconciled it and keeps `--locked`.
    #[test]
    fn only_native_play_reconciles_the_seeded_lock() {
        let manifest = Manifest {
            format_version: 1,
            name: "test".into(),
            entry_scene: "scene.json".into(),
            game_crate: "game".into(),
            engine_path: PathBuf::from("sdk"),
            tests: Vec::new(),
            build: Default::default(),
        };
        let root = std::path::Path::new(".");
        let play = Options::play(BuildProfile::Release).locked;
        assert!(!play);
        assert!(!arguments(&metadata_command(root, &manifest, play)).contains(&"--locked".into()));
        let feedback = Options::feedback(false).locked;
        assert!(feedback);
        assert!(
            arguments(&metadata_command(root, &manifest, feedback)).contains(&"--locked".into())
        );
    }
}
