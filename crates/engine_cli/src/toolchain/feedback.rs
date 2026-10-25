//! Native development feedback never publishes or selects a native/Wasm bundle.
//! Cargo still owns dependency reuse. Each invocation observes fresh sources and
//! executes the reported artifact under the ordinary scenario/save contract.
use super::{
    BuildProfile, artifact_path,
    cargo::{self, CargoPhase},
    guard_build_selection,
    identity::{self, BuildInputs},
    manifest, prerequisites, require_unchanged_inputs,
};
use crate::{
    CliError,
    project::Project,
    scenario::{PreparedScenario, ScenarioRequest},
    store::digest,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Command, time::Instant};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackRequest {
    pub scenario: ScenarioRequest,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
}
fn default_timeout() -> u64 {
    10_000
}

#[derive(Deserialize, Serialize)]
struct WorkerRequest {
    project: PathBuf,
    inputs: BuildInputs,
    executable_hash: String,
    scenario: ScenarioRequest,
}

pub fn run(project: &Project, request: FeedbackRequest) -> Result<Value, CliError> {
    crate::scenario::validate_request(&request.scenario)?;
    if !(100..=120_000).contains(&request.timeout_ms) {
        return Err(CliError::new(
            "invalid_timeout",
            "Native feedback timeout must be 100–120000 milliseconds",
            json!({}),
        ));
    }
    let started = Instant::now();
    let (root, manifest) = manifest(project.root())?;
    // Same project-private Cargo output as paired builds, serialized against
    // managed publication and held until this worker has exited. No scene lock
    // spans game callbacks. Direct external edits are checked again afterward.
    let _selection = guard_build_selection(&root)?;
    let resolving = Instant::now();
    let mut command = Command::new("cargo");
    command
        .arg(prerequisites::rust_selector())
        .args(["metadata", "--locked", "--format-version", "1"])
        .env_remove(super::cache_seed::SOURCE_VARIABLE)
        .current_dir(&root);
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
    super::validate_dependency_roots(&root, &manifest, &graph)?;
    let resolution_ms = resolving.elapsed().as_secs_f64() * 1000.;
    let inputs = identity::observe(&root, &manifest, BuildProfile::Dev)?;
    let compile_started = Instant::now();
    let mut diagnostics = Vec::new();
    let artifacts = cargo::run_cargo(
        &root,
        &["build", "--locked", "-p", "engine_project_native"],
        &inputs.identities.simulation,
        &inputs.identities.authoring,
        &mut diagnostics,
        BuildProfile::Dev,
        CargoPhase::NativeBuild,
    )?;
    let native_ms = compile_started.elapsed().as_secs_f64() * 1000.;
    require_unchanged_inputs(&root, &manifest, BuildProfile::Dev, &inputs.source_hash)?;
    let native = artifact_path(&root, artifacts.native.clone(), "native")?;
    let executable_hash = digest(&fs::read(&native).map_err(|cause| CliError::io(&native, cause))?);
    let worker = WorkerRequest {
        project: root.clone(),
        inputs: inputs.clone(),
        executable_hash: executable_hash.clone(),
        scenario: request.scenario,
    };
    let execution_started = Instant::now();
    let result = crate::debug::process::invoke_json(
        &native,
        &executable_hash,
        "feedback-worker",
        &worker,
        request.timeout_ms,
        120_000,
        Some(&mut |_| Ok(crate::debug::process::WorkerControl::Continue)),
    )?;
    require_unchanged_inputs(&root, &manifest, BuildProfile::Dev, &inputs.source_hash)?;
    verify_executable(&native, &executable_hash)?;
    Ok(
        json!({"passed":result["passed"],"scope":"native_feedback","acceptance":false,
        "profile":"dev","source_hash":inputs.source_hash,"identities":inputs.identities,
        "native_sha256":executable_hash,"scenario":result,
        "cargo_output":artifacts.report.summary(),
        "timings_ms":{"dependency_resolution":resolution_ms,"native_cargo":native_ms,
            "scenario":execution_started.elapsed().as_secs_f64()*1000.,"total":started.elapsed().as_secs_f64()*1000.}}),
    )
}

fn verify_executable(path: &std::path::Path, expected: &str) -> Result<(), CliError> {
    if digest(&fs::read(path).map_err(|cause| CliError::io(path, cause))?) != expected {
        return Err(CliError::new(
            "feedback_build_changed",
            "Native feedback executable changed during the check",
            json!({}),
        ));
    }
    Ok(())
}

pub(crate) fn worker(
    factory: Option<engine_runtime::ApplicationFactory>,
) -> Result<Value, CliError> {
    // Supervision must precede registration: a faulty factory can block too.
    let bytes = crate::debug::worker::read_parent_watched_input()?;
    let request: WorkerRequest =
        serde_json::from_slice(&bytes).map_err(crate::serialization_error)?;
    if let Some(factory) = factory {
        engine_runtime::install_application(factory).map_err(crate::runtime_error)?;
    }
    if !crate::entry::supports_background_workers() {
        return Err(CliError::new(
            "feedback_entrypoint",
            "Use engine_cli::main_entry_with_application(game::application) for supervised native feedback",
            json!({}),
        ));
    }
    let project = Project::open(&request.project)?;
    let (_, manifest) = manifest(project.root())?;
    let native = std::env::current_exe().map_err(|cause| CliError::io(project.root(), cause))?;
    let verify = || {
        require_unchanged_inputs(
            project.root(),
            &manifest,
            BuildProfile::Dev,
            &request.inputs.source_hash,
        )?;
        verify_executable(&native, &request.executable_hash)?;
        super::application_identity::validate(
            &super::application_identity::inspect()?,
            &request.inputs.identities,
        )
    };
    let prepared = {
        let _guard = project.observation_guard()?;
        verify()?;
        let prepared = PreparedScenario::observe(&project, request.scenario.clone())?;
        verify()?;
        prepared
    };
    let original = prepared.identity().clone();
    let result = prepared.execute_selected()?;
    {
        let _guard = project.observation_guard()?;
        verify()?;
        let current = PreparedScenario::observe(&project, request.scenario)?
            .identity()
            .clone();
        if current != original {
            return Err(CliError::new(
                "feedback_source_changed",
                "Scenario sources changed during feedback; rerun against current content",
                json!({"expected":original,"actual":current}),
            ));
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_deadlines_are_rejected_without_building_or_changing_selection() {
        let temporary = tempfile::tempdir().unwrap();
        let project = Project::open(temporary.path()).unwrap();
        fs::create_dir_all(temporary.path().join(".engine")).unwrap();
        let selection = temporary.path().join(".engine/build-status.json");
        fs::write(&selection, b"retained selected publication").unwrap();
        for timeout_ms in [0, 99, 120_001] {
            let scenario =
                serde_json::from_value(json!({"path":"main.scene.json","ticks":1,"assertions":[{"path":"/tick","op":"eq","value":1}]}))
                    .unwrap();
            let error = run(
                &project,
                FeedbackRequest {
                    scenario,
                    timeout_ms,
                },
            )
            .unwrap_err();
            assert_eq!(error.code, "invalid_timeout");
            assert_eq!(
                fs::read(&selection).unwrap(),
                b"retained selected publication"
            );
            assert!(!temporary.path().join(".engine/target").exists());
        }
    }
}
