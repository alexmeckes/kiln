//! CLI entry to the SDK's sequential acceptance workflow. This coordinator
//! deliberately runs outside application dispatch and does not install a game.
use crate::{CliError, toolchain};
use clap::{Args, ValueEnum};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

impl crate::project::Project {
    /// Pin the complete suite for verification, independently of change-plan
    /// worker budgets. No selected application, compilation or callback is needed.
    pub fn verification_suite(&self) -> Result<Value, CliError> {
        let _guard = self.observation_guard()?;
        let pin = crate::regression_suite::observe(self.root())?;
        for case in &pin.scenarios {
            let validate = || {
                engine_core::canonical_hash(&case.request).map_err(|cause| {
                    CliError::new("invalid_verification_suite", cause, json!({}))
                })?;
                crate::scenario::validate_request(&case.request)?;
                if case.request.seed > u64::from(u32::MAX) {
                    return Err(CliError::new(
                        "invalid_seed",
                        "Verification seeds must fit in unsigned 32 bits",
                        json!({}),
                    ));
                }
                Ok::<(), CliError>(())
            };
            validate().map_err(|cause| {
                crate::regression_suite::bound_diagnostic(CliError::new(
                    "invalid_verification_suite",
                    "Declared scenario is not valid for native/Wasm verification",
                    json!({"case":case.name,"path":case.path(),"cause":cause}),
                ))
            })?;
        }
        Ok(pin.summary())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum VerifyMode {
    Full,
    Iteration,
}

impl VerifyMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Iteration => "iteration",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum VerifyTarget {
    Web,
    Macos,
}

impl VerifyTarget {
    fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Macos => "macos",
        }
    }
}

#[derive(Debug, Args)]
pub struct VerifyArgs {
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    /// Fresh directory outside the project or inside .engine/evidence.
    #[arg(long)]
    pub output: PathBuf,
    /// Previous report.json to resume; --output must still name a fresh directory.
    #[arg(long)]
    pub resume: Option<PathBuf>,
    /// Own this disposable fixture's cache: clean on success, retain briefly after failure.
    #[arg(long)]
    pub owned_fixture: bool,
    /// Retention from the original owned-fixture attempt, between 0.1 and 24 hours.
    #[arg(long, default_value_t = 1.0)]
    pub cache_retention_hours: f64,
    /// Iteration checks dev builds/tests/UI/parity/saves; full also exports and runs the target player.
    #[arg(long, value_enum, default_value = "full")]
    pub mode: VerifyMode,
    /// Web browsers or the native macOS player (requires macOS).
    #[arg(long, value_enum, default_value = "web")]
    pub target: VerifyTarget,
    /// Authored project config (defaults to PROJECT/verification.json if present).
    #[arg(long)]
    pub config: Option<PathBuf>,
    /// Trusted project .mjs exporting check({page, backend, output}).
    #[arg(long)]
    pub browser_check: Option<PathBuf>,
    /// Defaults to both browser backends for web, native for macOS.
    #[arg(long, value_parser = ["both", "webgl", "webgl2", "webgpu", "auto", "native"])]
    pub backend: Option<String>,
    #[arg(long, default_value = "python3")]
    pub python: String,
    #[arg(long, default_value = "node")]
    pub node: String,
    /// Deadline in seconds for each build/test/export/check child.
    #[arg(long, default_value_t = 1800, value_parser = clap::value_parser!(u32).range(1..))]
    pub timeout: u32,
    #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u32).range(1..=3600))]
    pub browser_timeout: u32,
}

/// Discovery metadata for the same target/mode contract as the CLI coordinator.
pub fn capabilities() -> Value {
    json!({
        "command":"engine verify --project ROOT --target TARGET --output ROOT/.engine/evidence/NEW",
        "config":"verification.json",
        "resume":"--resume PRIOR/report.json --output NEW; original sources, tools and build must still match",
        "reusable_stages":["native-feedback","build","test","ui","simulation"],
        "fixture_cache":"--owned-fixture; cleanup on success, bounded failure retention via --cache-retention-hours (0.1..24)",
        "default_mode":"full",
        "default_target":"web",
        "targets":{
            "web":{
                "default_backend":"both",
                "backends":["both","webgl","webgl2","webgpu","auto"],
                "full_requires":["Playwright/Chromium"]
            },
            "macos":{
                "default_backend":"native",
                "backends":["native"],
                "host":"macos",
                "full_requires":["interactive macOS desktop","GPU","audio output device","Xcode Command Line Tools"]
            }
        },
        "modes":{
            "iteration":"dev build, target doctor, declared tests, authored UI, native/Wasm parity and saves, final freshness; skips export and devices",
            "full":"iteration checks plus release export and selected-target player checks"
        },
        "requires":["Python 3.9+","Node 22+","Rust/Wasm/bindgen"],
        "full_requires":["Target-specific player prerequisites listed in targets"],
        "full_acceptance":"Requires mode full and passed true; web requires both backends, macos requires package integrity and native GPU/save/relaunch/resume",
        "scope":"declared tests and target-player acceptance; not proof of complete gameplay, physical input or audible output",
        "guide":"docs/game-verification.md"
    })
}

pub fn run(args: VerifyArgs) -> Result<Value, CliError> {
    let backend = args.backend.as_deref().unwrap_or(match args.target {
        VerifyTarget::Web => "both",
        VerifyTarget::Macos => "native",
    });
    if (args.target == VerifyTarget::Web && backend == "native")
        || (args.target == VerifyTarget::Macos
            && (backend != "native" || args.browser_check.is_some()))
    {
        return Err(CliError::new(
            "invalid_verification_options",
            "Web verification requires a browser backend; macOS requires native and does not accept --browser-check",
            json!({"target":args.target.as_str(),"backend":backend}),
        ));
    }
    if std::fs::symlink_metadata(&args.output).is_ok() {
        return Err(CliError::new(
            "verification_output_exists",
            "Verification needs a new output directory; choose another --output or move the old one aside",
            json!({"path": args.output}),
        ));
    }
    if !(0.1..=24.0).contains(&args.cache_retention_hours) {
        return Err(CliError::new(
            "invalid_verification_options",
            "Cache retention must be between 0.1 and 24 hours",
            json!({}),
        ));
    }
    let (root, manifest) = toolchain::manifest(&args.project)?;
    let script = manifest.engine_path.join("scripts/verify-game.py");
    if !script.is_file() {
        return Err(CliError::new(
            "verification_unavailable",
            "Project SDK is missing scripts/verify-game.py",
            json!({"path":script}),
        ));
    }
    let executable = std::env::current_exe().map_err(|error| CliError::io(&root, error))?;
    let mut command = Command::new(&args.python);
    command
        .arg(&script)
        .arg("--project")
        .arg(root)
        .arg("--engine")
        .arg(executable)
        .arg("--output")
        .arg(&args.output)
        .arg("--mode")
        .arg(args.mode.as_str())
        .arg("--target")
        .arg(args.target.as_str())
        .arg("--node")
        .arg(args.node)
        .arg("--backend")
        .arg(backend)
        .arg("--timeout")
        .arg(args.timeout.to_string())
        .arg("--browser-timeout")
        .arg(args.browser_timeout.to_string());
    if let Some(path) = args.resume {
        command.arg("--resume").arg(path);
    }
    if args.owned_fixture {
        command.arg("--owned-fixture");
    }
    // Preserve default verification against SDKs predating resume support.
    if args.owned_fixture || args.cache_retention_hours != 1.0 {
        command
            .arg("--cache-retention-hours")
            .arg(args.cache_retention_hours.to_string());
    }
    if let Some(path) = args.config {
        command.arg("--config").arg(path);
    }
    if let Some(path) = args.browser_check {
        command.arg("--browser-check").arg(path);
    }
    // The SDK script owns bounded child lifetimes and per-stage evidence. Its
    // stdout is one compact summary; progress streams directly to stderr.
    let output = command.stderr(Stdio::inherit()).output().map_err(|error| {
        CliError::new(
            "verification_launch_failed",
            "Could not launch verifier; Python 3.9+ and Node are required (full mode also needs Playwright/Chromium)",
            json!({"python":args.python,"cause":error.to_string()}),
        )
    })?;
    let result: Value = serde_json::from_slice(&output.stdout).map_err(|error| {
        CliError::new(
            "verification_response_invalid",
            "Verifier did not return its summary; inspect stderr for prerequisites or arguments",
            json!({"exit_code":output.status.code(),"cause":error.to_string()}),
        )
    })?;
    if !output.status.success() || result["passed"] != true {
        return Err(CliError::new(
            "verification_failed",
            "Verification failed; inspect the retained report and stage logs",
            result,
        ));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::path::Path;

    #[test]
    fn rust_test_scope_is_explicit_and_default_keeps_scenarios() {
        use crate::{Cli, Command};
        assert!(matches!(
            Cli::try_parse_from(["engine", "test"]).unwrap().command,
            Command::Test {
                rust_only: false,
                ..
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["engine", "test", "--rust-only"])
                .unwrap()
                .command,
            Command::Test {
                rust_only: true,
                ..
            }
        ));
    }

    fn suite_fixture(count: usize, ticks: u32) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let tests = (0..count)
            .map(|i| format!("case-{i}.json"))
            .collect::<Vec<_>>();
        let manifest = toolchain::Manifest {
            format_version: 1,
            name: "Complete suite".into(),
            entry_scene: "main.scene.json".into(),
            game_crate: "game".into(),
            engine_path: "missing-sdk".into(),
            tests: tests.clone(),
            build: Default::default(),
        };
        std::fs::write(
            root.path().join("engine.toml"),
            toml::to_string(&manifest).unwrap(),
        )
        .unwrap();
        for file in tests {
            std::fs::write(
                root.path().join(file),
                json!({"path":"main.scene.json", "ticks":ticks,
                "assertions":[{"path":"/tick", "op":"eq", "value":ticks}]})
                .to_string(),
            )
            .unwrap();
        }
        root
    }

    #[test]
    fn complete_suite_has_independent_admission_but_shared_exact_identity() {
        let root = suite_fixture(13, 10_001);
        let project = crate::project::Project::open(root.path()).unwrap();
        let suite = project.verification_suite().unwrap();
        assert_eq!(suite["case_count"], 13);
        assert_eq!(suite["total_ticks"], 130_013);
        assert_eq!(suite["cases"][12]["path"], "case-12.json");
        assert!(!root.path().join(".engine/builds").exists());
        assert_eq!(
            project
                .change(crate::changes::ChangeRequest::Suite)
                .unwrap_err()
                .code,
            "change_suite_limit"
        );
        let path = root.path().join("case-12.json");
        let source = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{source}\n")).unwrap();
        assert_ne!(
            suite["suite_id"],
            project.verification_suite().unwrap()["suite_id"]
        );

        let small = suite_fixture(2, 3);
        let project = crate::project::Project::open(small.path()).unwrap();
        assert_eq!(
            project.verification_suite().unwrap(),
            project
                .change(crate::changes::ChangeRequest::Suite)
                .unwrap()
        );
    }

    #[test]
    fn verification_keeps_manifest_and_scenario_bounds_and_rejects_invalid_tail() {
        let root = suite_fixture(128, 100_000);
        let project = crate::project::Project::open(root.path()).unwrap();
        assert_eq!(project.verification_suite().unwrap()["case_count"], 128);
        std::fs::write(
            root.path().join("case-127.json"),
            r#"{"path":"main.scene.json","ticks":100001,"assertions":[]}"#,
        )
        .unwrap();
        let error = project.verification_suite().unwrap_err();
        assert_eq!(error.code, "invalid_verification_suite");
        assert_eq!(error.details["path"], "case-127.json");
        let over = suite_fixture(129, 1);
        assert!(
            crate::project::Project::open(over.path())
                .unwrap()
                .verification_suite()
                .is_err()
        );
    }

    #[test]
    fn public_capabilities_expose_target_defaults_and_evidence_requirements() {
        let value = crate::execute(crate::Cli::try_parse_from(["engine", "capabilities"]).unwrap())
            .unwrap();
        let verify = &value["verification"];
        assert_eq!(verify["default_target"], "web");
        assert_eq!(verify["targets"]["web"]["default_backend"], "both");
        assert_eq!(verify["targets"]["macos"]["backends"], json!(["native"]));
        assert_eq!(verify["targets"]["macos"]["host"], "macos");
        assert!(
            verify["full_acceptance"]
                .as_str()
                .unwrap()
                .contains("native GPU/save/relaunch/resume")
        );
    }

    #[test]
    fn targets_reject_incompatible_options_before_project_access() {
        for extra in [
            vec!["--target", "web", "--backend", "native"],
            vec!["--target", "macos", "--backend", "both"],
            vec!["--target", "macos", "--browser-check", "hook.mjs"],
        ] {
            let mut argv = vec![
                "engine",
                "verify",
                "--output",
                "unused",
                "--project",
                "missing",
            ];
            argv.extend(extra);
            let crate::Command::Verify(args) = crate::Cli::try_parse_from(argv).unwrap().command
            else {
                panic!("Wrong command")
            };
            assert_eq!(run(args).unwrap_err().code, "invalid_verification_options");
        }
        assert!(
            crate::Cli::try_parse_from([
                "engine", "verify", "--output", "unused", "--target", "ios"
            ])
            .is_err()
        );
    }

    #[test]
    fn resume_and_fixture_retention_are_explicit_options() {
        let crate::Command::Verify(args) = crate::Cli::try_parse_from([
            "engine",
            "verify",
            "--output",
            "new",
            "--resume",
            "old/report.json",
            "--owned-fixture",
            "--cache-retention-hours",
            "2",
        ])
        .unwrap()
        .command
        else {
            panic!("Wrong command")
        };
        assert_eq!(args.resume, Some(PathBuf::from("old/report.json")));
        assert!(args.owned_fixture);
        assert_eq!(args.cache_retention_hours, 2.0);
        for invalid in ["0", "25", "NaN"] {
            let crate::Command::Verify(args) = crate::Cli::try_parse_from([
                "engine",
                "verify",
                "--output",
                "new",
                "--cache-retention-hours",
                invalid,
            ])
            .unwrap()
            .command
            else {
                panic!("Wrong command")
            };
            assert_eq!(run(args).unwrap_err().code, "invalid_verification_options");
        }
    }

    #[test]
    fn public_command_validates_deadlines_and_backend() {
        let cli =
            crate::Cli::try_parse_from(["engine", "verify", "--output", "new-evidence"]).unwrap();
        let crate::Command::Verify(args) = cli.command else {
            panic!("Wrong command")
        };
        assert_eq!(args.backend, None);
        assert_eq!(args.target, VerifyTarget::Web);
        assert_eq!(args.mode, VerifyMode::Full);
        assert_eq!(args.project, PathBuf::from("."));
        for extra in [
            ["--timeout", "0"],
            ["--browser-timeout", "3601"],
            ["--backend", "misspelled"],
            ["--mode", "misspelled"],
        ] {
            assert!(
                crate::Cli::try_parse_from([
                    "engine",
                    "verify",
                    "--output",
                    "new-evidence",
                    extra[0],
                    extra[1]
                ])
                .is_err()
            );
        }
        for mode in ["full", "iteration"] {
            let cli = crate::Cli::try_parse_from([
                "engine",
                "verify",
                "--output",
                "new-evidence",
                "--mode",
                mode,
            ])
            .unwrap();
            let crate::Command::Verify(args) = cli.command else {
                panic!("Wrong command")
            };
            assert_eq!(args.mode.as_str(), mode);
        }
    }

    #[test]
    fn existing_output_directory_is_refused_before_launch() {
        let parse = |output: &Path| {
            let output = output.to_str().unwrap();
            let crate::Command::Verify(args) = crate::Cli::try_parse_from([
                "engine",
                "verify",
                "--project",
                "missing",
                "--python",
                "/nonexistent/python3",
                "--output",
                output,
            ])
            .unwrap()
            .command
            else {
                panic!("Wrong command")
            };
            args
        };
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("evidence");
        std::fs::create_dir(&output).unwrap();
        let error = run(parse(&output)).unwrap_err();
        assert_eq!(error.code, "verification_output_exists");
        assert_eq!(error.details["path"], output.to_str().unwrap());
        assert_eq!(std::fs::read_dir(&output).unwrap().count(), 0);

        #[cfg(unix)]
        {
            let dangling = root.path().join("dangling");
            std::os::unix::fs::symlink(root.path().join("nowhere"), &dangling).unwrap();
            assert_eq!(
                run(parse(&dangling)).unwrap_err().code,
                "verification_output_exists"
            );
        }
    }
}
