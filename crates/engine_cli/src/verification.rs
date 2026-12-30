//! CLI entry to the SDK's sequential acceptance workflow. This coordinator
//! deliberately runs outside application dispatch and does not install a game.
pub mod gameplay;
pub(crate) mod incremental;
use crate::CliError;
pub use engine_cli_toolchain::verification::*;
use serde_json::{Value, json};

impl crate::project::Project {
    /// Pin the complete suite for verification, independently of change-plan
    /// worker budgets. No selected application, compilation or callback is needed.
    pub fn verification_suite(&self) -> Result<Value, CliError> {
        let _guard = self.observation_guard()?;
        let pin = crate::regression_suite::observe_declared(self.root())?;
        for case in &pin.scenarios {
            validate_suite_request(&case.request).map_err(|cause| {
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

/// The paired verifier needs a canonical request and a seed representable by both hosts.
fn validate_suite_request(request: &crate::scenario::ScenarioRequest) -> Result<(), CliError> {
    engine_core::canonical_hash(request)
        .map_err(|cause| CliError::new("invalid_verification_suite", cause, json!({})))?;
    crate::scenario::validate_request(request)?;
    if request.seed > u64::from(u32::MAX) {
        return Err(CliError::new(
            "invalid_seed",
            "Verification seeds must fit in unsigned 32 bits",
            json!({}),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toolchain;
    use clap::Parser;
    use std::path::{Path, PathBuf};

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

    #[test]
    fn a_literal_rust_target_is_an_explicit_feedback_scope() {
        use crate::{Cli, Command};
        assert!(matches!(
            Cli::try_parse_from(["engine", "test", "--rust-target", "audio_contract"]).unwrap().command,
            Command::Test {rust_target: Some(target), ..} if target == "audio_contract"
        ));
    }

    fn suite_fixture(count: usize, ticks: u32) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let tests = (0..count)
            .map(|i| format!("case-{i}.json"))
            .collect::<Vec<_>>();
        let manifest = toolchain::Manifest {
            format_version: 1,
            runtime: Default::default(),
            name: "Complete suite".into(),
            entry_scene: "main.scene.json".into(),
            game_crate: "game".into(),
            engine_path: "missing-sdk".into(),
            engine_git: None,
            tests: tests.clone(),
            build: Default::default(),
            limits: Default::default(),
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
    fn sdk_command_preserves_paths_and_omits_opt_in_flags_by_default() {
        let command_args = |options: &[&str]| {
            let argv = ["engine", "verify", "--output", "new evidence"];
            let parsed =
                crate::Cli::try_parse_from(argv.into_iter().chain(options.iter().copied()))
                    .unwrap();
            let crate::Command::Verify(args) = parsed.command else {
                panic!("expected verify");
            };
            args.sdk_command(
                Path::new("verify-game.py"),
                Path::new("game root"),
                Path::new("engine"),
                "both",
            )
            .get_args()
            .map(|arg| arg.to_str().unwrap().to_owned())
            .collect::<Vec<_>>()
        };
        let defaults = command_args(&[]);
        assert_eq!(
            defaults,
            [
                "verify-game.py",
                "--project",
                "game root",
                "--engine",
                "engine",
                "--output",
                "new evidence",
                "--mode",
                "full",
                "--target",
                "web",
                "--node",
                "node",
                "--backend",
                "both",
                "--timeout",
                "1800",
                "--browser-timeout",
                "120"
            ]
        );
        let owned = command_args(&[
            "--resume",
            "old report.json",
            "--owned-fixture",
            "--config",
            "test config.json",
            "--browser-check",
            "play hook.mjs",
        ]);
        assert_eq!(
            &owned[defaults.len()..],
            [
                "--resume",
                "old report.json",
                "--owned-fixture",
                "--cache-retention-hours",
                "1",
                "--config",
                "test config.json",
                "--browser-check",
                "play hook.mjs"
            ]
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
