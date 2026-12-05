//! Cargo execution, bounded diagnostic parsing and reported artifact selection.

use super::{
    BuildProfile,
    output::{CaptureBuffer, CaptureMetadata, CapturedOutput},
    progress::{PhaseProgress, emit},
    target_directory,
};
use crate::CliError;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{ChildStderr, Command as Process, Stdio},
    thread::JoinHandle,
};

const CAPTURE_BYTES: usize = 128 * 1024;
const MAX_LINE_BYTES: usize = 256 * 1024;
const MAX_DIAGNOSTICS: usize = 512;
const MAX_DIAGNOSTIC_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CargoPhase {
    NativeBuild,
    WasmBuild,
    DesktopBuild,
    RustTests,
}

impl CargoPhase {
    fn name(self) -> &'static str {
        match self {
            Self::NativeBuild => "native_build",
            Self::WasmBuild => "wasm_build",
            Self::DesktopBuild => "desktop_build",
            Self::RustTests => "rust_tests",
        }
    }

    fn failure(self) -> (&'static str, &'static str) {
        match self {
            Self::NativeBuild | Self::WasmBuild | Self::DesktopBuild => {
                ("build_failed", "Cargo rejected the application build")
            }
            Self::RustTests => ("test_failed", "Cargo could not complete the Rust tests"),
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub(super) struct CargoMessageStats {
    pub fresh_artifacts: u64,
    pub compiled_artifacts: u64,
    pub oversized_lines: u64,
    pub invalid_utf8_lines: u64,
    pub malformed_json_lines: u64,
    pub compiler_diagnostics_seen: u64,
    pub compiler_diagnostics_dropped: u64,
    pub retained_diagnostic_bytes: usize,
}

#[derive(Debug, Default, Serialize)]
pub(super) struct CargoReport {
    pub stdout: CapturedOutput,
    pub stderr: CapturedOutput,
    pub messages: CargoMessageStats,
    /// Libtest failure headers and panic introductions survive huge assertion diffs.
    pub test_failures: Vec<String>,
}

#[derive(Debug, Serialize)]
pub(super) struct CargoSummary<'a> {
    pub stdout: CaptureMetadata<'a>,
    pub stderr: CaptureMetadata<'a>,
    pub messages: &'a CargoMessageStats,
}

impl CargoReport {
    /// Status and reload polling need accounting, not compiler progress text.
    pub(super) fn summary(&self) -> CargoSummary<'_> {
        CargoSummary {
            stdout: self.stdout.metadata(),
            stderr: self.stderr.metadata(),
            messages: &self.messages,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct CargoArtifacts {
    pub native: Option<PathBuf>,
    pub feedback_example: Option<PathBuf>,
    pub authoring_example: Option<PathBuf>,
    pub wasm: Option<PathBuf>,
    pub desktop: Option<PathBuf>,
    pub android: Option<PathBuf>,
    pub ios: Option<PathBuf>,
    pub report: CargoReport,
}

impl CargoArtifacts {
    /// Cargo's reported path is authoritative, including configured native
    /// targets. The caller still confines it to the project's private target.
    pub(super) fn observe(&mut self, message: &Value) {
        if message["reason"] != "compiler-artifact" {
            return;
        }
        if message["fresh"] == true {
            self.report.messages.fresh_artifacts += 1;
        } else if message["fresh"] == false {
            self.report.messages.compiled_artifacts += 1;
        }
        match message["target"]["name"].as_str() {
            Some("engine_project") => {
                if let Some(path) = message["executable"].as_str() {
                    if message["target"]["kind"] == serde_json::json!(["example"]) {
                        self.feedback_example = Some(path.into());
                    } else {
                        self.native = Some(path.into());
                    }
                }
            }
            Some("engine_authoring")
                if message["target"]["kind"] == serde_json::json!(["example"]) =>
            {
                if let Some(path) = message["executable"].as_str() {
                    self.authoring_example = Some(path.into());
                }
            }
            Some("engine-game" | "engine-native") => {
                if let Some(path) = message["executable"].as_str() {
                    self.desktop = Some(path.into());
                }
            }
            Some("engine-ios") => {
                if let Some(path) = message["executable"].as_str() {
                    self.ios = Some(path.into());
                }
            }
            Some("engine_android") => {
                self.android = message["filenames"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(PathBuf::from)
                    .find(|path| path.extension().is_some_and(|extension| extension == "so"));
            }
            Some("engine_project_web") => {
                self.wasm = message["filenames"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(PathBuf::from)
                    .find(|path| {
                        path.extension()
                            .is_some_and(|extension| extension == "wasm")
                    });
            }
            _ => {}
        }
    }
}

/// Give a Cargo child its private target directory as an argument. Compiler
/// caches such as sccache key on every `CARGO_*` variable rustc inherits but
/// ignore output paths in arguments, so an environment variable would stop any
/// crate from sharing across projects. Only crates free of target paths share:
/// `docs/build-storage.md` records the two that remain.
pub(super) fn target_dir(command: &mut Process, directory: &Path) {
    command
        .arg("--target-dir")
        .arg(directory)
        .env_remove("CARGO_TARGET_DIR");
}

/// The pinned Cargo supports a separate build directory for fingerprints,
/// dependency libraries and incremental state. Project builds and package
/// cleanup must agree on both directories, even with a caller's Cargo config.
pub(super) fn project_target_dir(command: &mut Process, root: &Path) {
    target_dir(command, &target_directory(root));
    command
        .current_dir(root)
        .args(["--config", r#"build.build-dir=".engine/target""#])
        .env_remove("CARGO_BUILD_BUILD_DIR");
}

/// Metadata can cache a rustc version probe even though it compiles nothing.
/// Keep that small file with project metadata so a retained publication can
/// serve feedback without creating or touching the private compiler target.
pub(super) fn project_metadata(root: &Path) -> Process {
    let mut command = Process::new("cargo");
    command
        .arg(super::prerequisites::rust_selector())
        .args(["metadata", "--format-version", "1"])
        .args(["--config", r#"build.build-dir=".engine""#])
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .env_remove(super::cache_seed::SOURCE_VARIABLE)
        .current_dir(root);
    command
}

pub(super) struct FactoryEnvironment<'a> {
    pub simulation: &'a str,
    pub authoring: &'a str,
    pub sources: Option<&'a super::identity::BuildInputs>,
}

impl<'a> FactoryEnvironment<'a> {
    pub fn native(inputs: &'a super::identity::BuildInputs) -> Self {
        Self {
            simulation: &inputs.identities.simulation,
            authoring: &inputs.identities.authoring,
            sources: Some(inputs),
        }
    }

    pub fn wasm(inputs: &'a super::identity::BuildInputs) -> Self {
        Self {
            simulation: &inputs.identities.simulation,
            authoring: &inputs.identities.simulation,
            sources: Some(inputs),
        }
    }
}

pub(super) fn run_cargo(
    root: &Path,
    args: &[&str],
    bindings: FactoryEnvironment<'_>,
    diagnostics: &mut Vec<Value>,
    profile: BuildProfile,
    phase: CargoPhase,
) -> Result<CargoArtifacts, CliError> {
    let mut command = Process::new("cargo");
    command
        .arg(crate::toolchain::prerequisites::rust_selector())
        .args(args)
        .args(["--profile", profile.name()]);
    project_target_dir(&mut command, root);
    command
        .arg("--message-format=json")
        .env("ENGINE_PROJECT_BUILD_ID", bindings.simulation)
        .env("ENGINE_PROJECT_AUTHORING_ID", bindings.authoring)
        .envs(profile.environment());
    super::BuildSettings::for_project(root)?.apply(&mut command);
    use super::cli_source_stamp::{CLI, RENDERER};
    let wasm = matches!(phase, CargoPhase::WasmBuild);
    let cli_stamp = bindings
        .sources
        .filter(|_| !wasm)
        .and_then(|inputs| CLI.for_inputs(inputs));
    CLI.configure(&mut command, root, profile, cli_stamp.as_deref(), None)?;
    let renderer_stamp = bindings
        .sources
        .and_then(|inputs| RENDERER.for_inputs(inputs));
    RENDERER.configure(
        &mut command,
        root,
        profile,
        renderer_stamp.as_deref(),
        wasm.then_some("wasm32-unknown-unknown"),
    )?;
    if super::has_manifest(root)
        && matches!(
            phase,
            CargoPhase::NativeBuild | CargoPhase::WasmBuild | CargoPhase::RustTests
        )
    {
        let (_, manifest) = super::manifest(root)?;
        super::physics_selection::build_features(&manifest, phase, &mut command)?;
    }
    run_command(command, diagnostics, phase)
}

pub(super) fn run_command(
    command: Process,
    diagnostics: &mut Vec<Value>,
    phase: CargoPhase,
) -> Result<CargoArtifacts, CliError> {
    run_command_with_reader(command, diagnostics, phase, |stderr| {
        std::thread::Builder::new()
            .name("cargo-stderr".into())
            .spawn(move || capture_stream(stderr))
    })
}

fn run_command_with_reader(
    mut command: Process,
    diagnostics: &mut Vec<Value>,
    phase: CargoPhase,
    start_stderr: impl FnOnce(ChildStderr) -> std::io::Result<JoinHandle<CapturedOutput>>,
) -> Result<CargoArtifacts, CliError> {
    let _progress = PhaseProgress::start(phase.name());
    // This hint controls orchestration only. It must not become an undeclared
    // option_env!/build-script input to otherwise identical compiled factories.
    command.env_remove(super::cache_seed::SOURCE_VARIABLE);
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            let mut error = super::prerequisites::start_error("cargo_start", &command, error);
            error.details["phase"] = json!(phase);
            error
        })?;
    let stderr = child.stderr.take().expect("Cargo stderr was piped");
    let stderr_thread = start_stderr(stderr).map_err(|error| {
        // Child::drop does not reap. Reader startup can fail after the compiler
        // was launched, so close its pipes and finish ownership on this branch.
        drop(child.stdout.take());
        let _ = child.kill();
        let cleanup_error = child.wait().err().map(|error| error.to_string());
        CliError::new(
            "cargo_output",
            "Could not start Cargo stderr reader",
            json!({
                "phase": phase,
                "stage": "stderr_reader_start",
                "pid": child.id(),
                "error": error.to_string(),
                "cleanup_error": cleanup_error
            }),
        )
    })?;
    let stdout = child.stdout.take().expect("Cargo stdout was piped");
    let mut artifacts = read_stdout(stdout, diagnostics);

    // A broken reader must not return early with an owned compiler still alive.
    // Closing the pipe and killing the direct child also lets stderr drain/reap.
    if artifacts.report.stdout.read_error.is_some() {
        let _ = child.kill();
    }
    let status = child.wait();
    if status.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    artifacts.report.stderr = stderr_thread.join().unwrap_or_else(|_| {
        CaptureBuffer::new(CAPTURE_BYTES).finish(Some("Cargo stderr reader panicked".into()))
    });
    emit(
        json!({"phase":phase,"status":"artifacts", "fresh_artifacts":artifacts.report.messages.fresh_artifacts,
        "compiled_artifacts":artifacts.report.messages.compiled_artifacts}),
    );
    let status = status.map_err(|error| {
        CliError::new(
            "cargo_wait",
            error.to_string(),
            failure_details(phase, diagnostics, &artifacts.report, None),
        )
    })?;
    if artifacts.report.stdout.read_error.is_some() || artifacts.report.stderr.read_error.is_some()
    {
        return Err(CliError::new(
            "cargo_output",
            "Could not read complete Cargo output",
            failure_details(phase, diagnostics, &artifacts.report, status.code()),
        ));
    }
    if !status.success() {
        let (code, message) = phase.failure();
        return Err(CliError::new(
            code,
            message,
            failure_details(phase, diagnostics, &artifacts.report, status.code()),
        ));
    }
    Ok(artifacts)
}

fn failure_details(
    phase: CargoPhase,
    diagnostics: &[Value],
    report: &CargoReport,
    exit_code: Option<i32>,
) -> Value {
    // Keep stderr's existing string shape. Stdout contains libtest's assertion
    // details, which are not Cargo compiler-message records. Metadata describes
    // the bounded tails without duplicating their potentially large text.
    json!({
        "phase": phase,
        "diagnostics": diagnostics,
        "test_failures": report.test_failures,
        "exit_code": exit_code,
        "stdout": report.stdout.text,
        "stderr": report.stderr.text,
        "output": report.summary()
    })
}

fn capture_stream(reader: impl Read) -> CapturedOutput {
    super::output::capture_stream(reader, CAPTURE_BYTES)
}

fn read_stdout(mut reader: impl Read, diagnostics: &mut Vec<Value>) -> CargoArtifacts {
    let mut artifacts = CargoArtifacts::default();
    artifacts.report.messages.retained_diagnostic_bytes = diagnostics
        .iter()
        .map(|value| serde_json::to_vec(value).map_or(0, |bytes| bytes.len()))
        .sum();
    let mut capture = CaptureBuffer::new(CAPTURE_BYTES);
    let mut lines = CargoLines::default();
    let mut chunk = [0u8; 8192];
    let error = loop {
        match reader.read(&mut chunk) {
            Ok(0) => break None,
            Ok(count) => {
                capture.push(&chunk[..count]);
                lines.push(&chunk[..count], &mut artifacts, diagnostics);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => break Some(error.to_string()),
        }
    };
    // Only EOF completes a final unterminated line. A read failure must not
    // admit a partial compiler record as an artifact or diagnostic.
    if error.is_none() {
        lines.finish_line(&mut artifacts, diagnostics);
    }
    artifacts.report.stdout = capture.finish(error);
    artifacts
}

#[derive(Default)]
struct CargoLines {
    bytes: Vec<u8>,
    oversized: bool,
}

impl CargoLines {
    fn push(
        &mut self,
        mut bytes: &[u8],
        artifacts: &mut CargoArtifacts,
        diagnostics: &mut Vec<Value>,
    ) {
        while !bytes.is_empty() {
            let newline = bytes.iter().position(|byte| *byte == b'\n');
            let end = newline.unwrap_or(bytes.len());
            if !self.oversized {
                let available = MAX_LINE_BYTES.saturating_sub(self.bytes.len());
                self.bytes.extend_from_slice(&bytes[..end.min(available)]);
                self.oversized = end > available;
            }
            if newline.is_some() {
                self.finish_line(artifacts, diagnostics);
                bytes = &bytes[end + 1..];
            } else {
                break;
            }
        }
    }

    fn finish_line(&mut self, artifacts: &mut CargoArtifacts, diagnostics: &mut Vec<Value>) {
        observe_test_failure(&self.bytes, &mut artifacts.report);
        if self.oversized {
            artifacts.report.messages.oversized_lines += 1;
        } else if !self.bytes.is_empty() {
            parse_line(&self.bytes, artifacts, diagnostics);
        }
        self.bytes.clear();
        self.oversized = false;
    }
}

fn parse_line(bytes: &[u8], artifacts: &mut CargoArtifacts, diagnostics: &mut Vec<Value>) {
    let Ok(line) = std::str::from_utf8(bytes) else {
        artifacts.report.messages.invalid_utf8_lines += 1;
        return;
    };
    // Libtest emits ordinary text on the same stdout stream as Cargo JSON.
    // Keep that text in the capture; only object-shaped lines are candidates.
    if !line.trim_start().starts_with('{') {
        return;
    }
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        artifacts.report.messages.malformed_json_lines += 1;
        return;
    };
    artifacts.observe(&value);
    if value["reason"] == "compiler-message" {
        let stats = &mut artifacts.report.messages;
        stats.compiler_diagnostics_seen += 1;
        let diagnostic = &value["message"];
        let bytes = serde_json::to_vec(diagnostic).map_or(0, |bytes| bytes.len());
        if diagnostics.len() < MAX_DIAGNOSTICS
            && bytes <= MAX_DIAGNOSTIC_BYTES.saturating_sub(stats.retained_diagnostic_bytes)
        {
            diagnostics.push(diagnostic.clone());
            stats.retained_diagnostic_bytes += bytes;
        } else {
            stats.compiler_diagnostics_dropped += 1;
        }
    }
}

fn observe_test_failure(bytes: &[u8], report: &mut CargoReport) {
    let line = String::from_utf8_lossy(bytes);
    let text = line.trim();
    if (text.starts_with("---- ") && text.ends_with(" ----"))
        || (text.starts_with("thread '") && text.contains(" panicked at "))
        || (text.starts_with("test ") && text.ends_with(" ... FAILED"))
        || text.starts_with("assertion ")
    {
        // Keep failure identity independent of the bounded output tail. Retain
        // at most 128 entries of 1,024 characters even when a test puts its giant diff on the same line.
        if report.test_failures.len() < 128 {
            report.test_failures.push(text.chars().take(1024).collect());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Cursor};

    #[test]
    fn full_and_private_worker_executables_are_selected_independently() {
        let mut artifacts = CargoArtifacts::default();
        for (kind, name, executable) in [
            (
                "example",
                "engine_authoring",
                "/target/examples/engine_authoring",
            ),
            ("bin", "engine_project", "/target/engine_project"),
            (
                "example",
                "engine_project",
                "/target/examples/engine_project",
            ),
        ] {
            artifacts.observe(&serde_json::json!({
                "reason": "compiler-artifact", "target": {"kind": [kind], "name": name},
                "executable": executable
            }));
        }
        assert_eq!(
            artifacts.native,
            Some(PathBuf::from("/target/engine_project"))
        );
        assert_eq!(
            artifacts.feedback_example,
            Some(PathBuf::from("/target/examples/engine_project"))
        );
        assert_eq!(
            artifacts.authoring_example,
            Some(PathBuf::from("/target/examples/engine_authoring"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn cache_seed_location_is_not_a_compiler_or_build_script_input() {
        let mut command = Process::new("sh");
        command
            .args(["-c", "test -z \"$ENGINE_BUILD_CACHE_SOURCE\""])
            .env(super::super::cache_seed::SOURCE_VARIABLE, "/private/donor");
        run_command(command, &mut Vec::new(), CargoPhase::NativeBuild).unwrap();
    }

    #[test]
    fn target_dir_is_an_argument_and_replaces_an_inherited_variable() {
        let mut command = Process::new("cargo");
        command.env("CARGO_TARGET_DIR", "/elsewhere");
        target_dir(&mut command, Path::new("/private/target"));
        let args = command.get_args().collect::<Vec<_>>();
        assert_eq!(args, ["--target-dir", "/private/target"]);
        let variable = command
            .get_envs()
            .find(|(key, _)| *key == "CARGO_TARGET_DIR")
            .expect("the inherited variable is explicitly removed");
        assert_eq!(variable.1, None);
    }

    #[test]
    fn assertion_identity_survives_a_large_scene_diff() {
        let bytes = format!(
            "test scene_view ... FAILED\n---- scene_view stdout ----\nthread 'scene_view' panicked at tests/view.rs:12:3:\nassertion `left == right` failed\nleft: {}\nright: {}\n",
            "x".repeat(700_000),
            "y".repeat(700_000)
        );
        let report = read_stdout(Cursor::new(bytes), &mut vec![]).report;
        assert!(report.stdout.truncated);
        assert!(!report.stdout.text.contains("scene_view"));
        assert!(
            report
                .test_failures
                .iter()
                .any(|s| s.contains("tests/view.rs:12:3"))
        );
        assert!(report.test_failures.iter().any(|s| s.contains("assertion")));
    }

    #[test]
    fn compiler_records_distinguish_reused_and_compiled_artifacts() {
        let mut artifacts = CargoArtifacts::default();
        for fresh in [true, true, false] {
            artifacts.observe(&json!({"reason":"compiler-artifact","fresh":fresh}));
        }
        artifacts.observe(&json!({"reason":"build-finished","fresh":false}));
        artifacts.observe(&json!({"reason":"compiler-artifact"}));
        assert_eq!(artifacts.report.messages.fresh_artifacts, 2);
        assert_eq!(artifacts.report.messages.compiled_artifacts, 1);
    }

    fn fixture(source: &str) -> tempfile::TempDir {
        let project = tempfile::tempdir().unwrap();
        fs::create_dir(project.path().join("src")).unwrap();
        fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nname = \"cargo_diagnostics_fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n",
        )
        .unwrap();
        fs::write(project.path().join("src/lib.rs"), source).unwrap();
        project
    }

    #[test]
    fn project_build_and_clean_keep_intermediates_in_the_private_target() {
        let project = fixture("pub fn version() -> u8 { 7 }");
        let root = project.path();
        fs::create_dir(root.join(".cargo")).unwrap();
        fs::write(
            root.join(".cargo/config.toml"),
            "[build]\nbuild-dir='outside-from-config'\n",
        )
        .unwrap();
        for operation in ["build", "clean"] {
            let mut command = Process::new("cargo");
            command
                .arg(super::super::prerequisites::rust_selector())
                .args([
                    operation,
                    "--offline",
                    "--package",
                    "cargo_diagnostics_fixture",
                ])
                .env(
                    "CARGO_BUILD_BUILD_DIR",
                    root.join("outside-from-environment"),
                );
            project_target_dir(&mut command, root);
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(!root.join("outside-from-config").exists());
            assert!(!root.join("outside-from-environment").exists());
            let deps = target_directory(root).join("debug/deps");
            let has_library = fs::read_dir(deps).unwrap().any(|e| {
                e.unwrap()
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "rlib")
            });
            assert_eq!(has_library, operation == "build");
        }
    }

    #[test]
    fn metadata_keeps_existing_compiler_and_external_directories_untouched() {
        let project = fixture("");
        let root = project.path();
        fs::create_dir(root.join(".cargo")).unwrap();
        fs::write(
            root.join(".cargo/config.toml"),
            "[build]\nbuild-dir='outside'\n",
        )
        .unwrap();
        fs::create_dir(root.join("outside")).unwrap();
        fs::create_dir_all(target_directory(root)).unwrap();
        let output = project_metadata(root).arg("--offline").output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(fs::read_dir(root.join("outside")).unwrap().count(), 0);
        assert_eq!(fs::read_dir(target_directory(root)).unwrap().count(), 0);
    }

    #[test]
    fn real_build_scripts_observe_the_same_job_limit_as_freshness() {
        for jobs in [2, 3] {
            let project = fixture(&format!(
                "#[test] fn jobs() {{ assert_eq!(env!(\"OBSERVED_JOBS\"), \"9\"); assert_eq!(env!(\"OBSERVED_NUM_JOBS\"), \"{jobs}\"); }}",
            ));
            if jobs == 3 {
                fs::create_dir(project.path().join("game")).unwrap();
                fs::write(project.path().join("scene.json"), "{}").unwrap();
                fs::write(project.path().join("engine.toml"),
                    "format_version=1\nname='jobs'\nentry_scene='scene.json'\ngame_crate='game'\nengine_path='.'\n[build]\njobs=3\n").unwrap();
            }
            fs::create_dir(project.path().join(".cargo")).unwrap();
            fs::write(
                project.path().join(".cargo/config.toml"),
                "[build]\njobs=7\n[env]\nCARGO_BUILD_JOBS={value='9',force=true}\n",
            )
            .unwrap();
            fs::write(project.path().join("build.rs"), r#"fn main() {
                println!("cargo:rustc-env=OBSERVED_JOBS={}", std::env::var("CARGO_BUILD_JOBS").unwrap());
                println!("cargo:rustc-env=OBSERVED_NUM_JOBS={}", std::env::var("NUM_JOBS").unwrap());
            }"#).unwrap();
            run_cargo(
                project.path(),
                &["test", "--offline"],
                FactoryEnvironment {
                    simulation: &"a".repeat(64),
                    authoring: &"b".repeat(64),
                    sources: None,
                },
                &mut Vec::new(),
                BuildProfile::Dev,
                CargoPhase::RustTests,
            )
            .unwrap();
        }
    }

    #[test]
    fn real_failed_assertion_retains_test_name_expected_actual_and_exit_status() {
        let project = fixture(
            "#[test]\nfn gameplay_contract() { assert_eq!(2 + 2, 5, \"relay count differs\"); }\n",
        );
        let error = run_cargo(
            project.path(),
            &["test", "--offline"],
            FactoryEnvironment {
                simulation: &"a".repeat(64),
                authoring: &"b".repeat(64),
                sources: None,
            },
            &mut Vec::new(),
            BuildProfile::Dev,
            CargoPhase::RustTests,
        )
        .unwrap_err();
        assert_eq!(error.code, "test_failed");
        assert_eq!(error.details["phase"], "rust_tests");
        assert_eq!(error.details["exit_code"], 101);
        let stdout = error.details["stdout"].as_str().unwrap();
        for evidence in [
            "gameplay_contract",
            "relay count differs",
            "left: 4",
            "right: 5",
        ] {
            assert!(stdout.contains(evidence), "missing {evidence}: {stdout}");
        }
        assert_eq!(error.details["output"]["stdout"]["truncated"], false);
        assert_eq!(error.details["output"]["stdout"]["read_error"], Value::Null);
        assert!(serde_json::from_str::<Value>(&serde_json::to_string(&error).unwrap()).is_ok());
    }

    #[test]
    fn real_compiler_failure_retains_structured_source_spans() {
        let project = fixture("pub fn broken() -> u32 { \"wrong type\" }\n");
        let mut diagnostics = Vec::new();
        let error = run_cargo(
            project.path(),
            &["build", "--offline"],
            FactoryEnvironment {
                simulation: &"a".repeat(64),
                authoring: &"b".repeat(64),
                sources: None,
            },
            &mut diagnostics,
            BuildProfile::Dev,
            CargoPhase::NativeBuild,
        )
        .unwrap_err();
        assert_eq!(error.code, "build_failed");
        assert_eq!(error.details["phase"], "native_build");
        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic["level"] == "error"
                && diagnostic["spans"].as_array().is_some_and(|spans| {
                    spans.iter().any(|span| {
                        span["file_name"]
                            .as_str()
                            .is_some_and(|name| name.replace('\\', "/") == "src/lib.rs")
                            && span["line_start"] == 1
                    })
                })
        }));
    }

    #[test]
    fn oversized_and_malformed_lines_do_not_hide_later_artifacts_or_assertions() {
        let tail = concat!(
            "\n{malformed JSON}\n",
            "{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"engine_project\"},\"executable\":\"/private/current/engine_project\"}\n",
            "test gameplay_contract ... FAILED\nassertion failed: expected 2, got 1\n"
        );
        let reader = std::io::repeat(b'x')
            .take((MAX_LINE_BYTES * 4) as u64)
            .chain(Cursor::new(b"\n\xff\n"))
            .chain(Cursor::new(tail));
        let artifacts = read_stdout(reader, &mut Vec::new());
        assert_eq!(
            artifacts.native.unwrap(),
            PathBuf::from("/private/current/engine_project")
        );
        assert_eq!(artifacts.report.messages.oversized_lines, 1);
        assert_eq!(artifacts.report.messages.invalid_utf8_lines, 1);
        assert_eq!(artifacts.report.messages.malformed_json_lines, 1);
        assert!(artifacts.report.stdout.truncated);
        assert_eq!(artifacts.report.stdout.retained_bytes, CAPTURE_BYTES);
        assert!(
            artifacts
                .report
                .stdout
                .text
                .ends_with("assertion failed: expected 2, got 1\n")
        );
    }

    #[test]
    fn diagnostic_budget_drops_excess_messages_but_keeps_count_and_artifact_path() {
        let mut diagnostics = Vec::new();
        let mut artifacts = CargoArtifacts::default();
        let diagnostic = json!({"reason":"compiler-message","message":{"level":"warning","rendered":"w".repeat(4096)}});
        let line = serde_json::to_vec(&diagnostic).unwrap();
        for _ in 0..600 {
            parse_line(&line, &mut artifacts, &mut diagnostics);
        }
        parse_line(b"{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"engine_project_web\"},\"filenames\":[\"/private/current/game.wasm\"]}", &mut artifacts, &mut diagnostics);
        let stats = artifacts.report.messages;
        assert_eq!(stats.compiler_diagnostics_seen, 600);
        assert!(stats.compiler_diagnostics_dropped > 0);
        assert_eq!(
            stats.compiler_diagnostics_dropped as usize + diagnostics.len(),
            600
        );
        assert!(diagnostics.len() <= MAX_DIAGNOSTICS);
        assert!(stats.retained_diagnostic_bytes <= MAX_DIAGNOSTIC_BYTES);
        assert_eq!(
            artifacts.wasm.unwrap(),
            PathBuf::from("/private/current/game.wasm")
        );
    }

    #[test]
    fn reader_failure_is_explicit_and_does_not_admit_an_unterminated_artifact() {
        struct FailingReader(Option<Cursor<Vec<u8>>>);
        impl Read for FailingReader {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                if let Some(reader) = &mut self.0 {
                    let count = reader.read(bytes)?;
                    if count != 0 {
                        return Ok(count);
                    }
                    self.0 = None;
                }
                Err(std::io::Error::other("fixture pipe failure"))
            }
        }
        let input = b"{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"engine_project\"},\"executable\":\"/not/complete\"}";
        let artifacts = read_stdout(
            FailingReader(Some(Cursor::new(input.to_vec()))),
            &mut Vec::new(),
        );
        assert!(artifacts.native.is_none());
        assert_eq!(
            artifacts.report.stdout.read_error.as_deref(),
            Some("fixture pipe failure")
        );
    }

    #[cfg(unix)]
    #[test]
    fn stderr_reader_start_failure_terminates_and_reaps_owned_child() {
        let mut command = Process::new("sleep");
        command.arg("30");
        let error =
            run_command_with_reader(command, &mut Vec::new(), CargoPhase::NativeBuild, |_| {
                Err(std::io::Error::other("fixture thread startup failure"))
            })
            .unwrap_err();
        assert_eq!(error.code, "cargo_output");
        assert_eq!(error.details["stage"], "stderr_reader_start");
        assert_eq!(error.details["cleanup_error"], Value::Null);
        let pid = error.details["pid"].as_u64().unwrap().to_string();
        let alive = Process::new("kill").args(["-0", &pid]).output().unwrap();
        assert!(!alive.status.success(), "owned child {pid} was not reaped");
    }
}
