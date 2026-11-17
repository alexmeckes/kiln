use crate::{Cli, CliError, Command, execute};
use clap::{Parser, error::ErrorKind};
use std::cell::Cell;

thread_local! {
    static SAFE_APPLICATION_ENTRY: Cell<bool> = const { Cell::new(false) };
}

/// The bundled host has no eager game registration. Custom hosts must use the
/// guarded entrypoint before installing their application; linking the new CLI
/// alone does not make an older native wrapper safe for detached jobs.
pub(crate) fn supports_background_workers() -> bool {
    !engine_runtime::has_application() || SAFE_APPLICATION_ENTRY.with(Cell::get)
}

struct ApplicationEntryAttestation {
    previous: bool,
}

impl ApplicationEntryAttestation {
    fn enter(has_factory: bool) -> Self {
        let previous = SAFE_APPLICATION_ENTRY.with(Cell::get);
        if has_factory && !engine_runtime::has_application() {
            SAFE_APPLICATION_ENTRY.with(|safe| safe.set(true));
        }
        Self { previous }
    }
}

impl Drop for ApplicationEntryAttestation {
    fn drop(&mut self) {
        // A failed or unwound helper registration cannot attest a future eager
        // install on the same thread. Successful registration keeps its marker.
        if !engine_runtime::has_application() {
            SAFE_APPLICATION_ENTRY.with(|safe| safe.set(self.previous));
        }
    }
}

pub fn main_entry() {
    main_entry_for_application(None);
}

/// Parse the host operation before invoking a game's eager factory. Detached
/// coordinators run no application code, and watched workers establish their
/// parent lifetime fence before registration can call trusted game code.
pub fn main_entry_with_application(factory: engine_runtime::ApplicationFactory) {
    main_entry_for_application(Some(factory));
}

fn main_entry_for_application(factory: Option<engine_runtime::ApplicationFactory>) {
    let mut protocol_stdout = false;
    let mut check_outcome = false;
    let result = match Cli::try_parse() {
        Ok(cli) => {
            check_outcome = matches!(
                &cli.command,
                Command::Doctor { .. }
                    | Command::Test { .. }
                    | Command::Scenario { .. }
                    | Command::Feedback { .. }
                    | Command::Profile { .. }
                    | Command::Verify(_)
                    | Command::VerifyPackage { .. }
            );
            protocol_stdout = matches!(
                &cli.command,
                Command::Mcp { .. }
                    | Command::FeedbackSession { .. }
                    | Command::FeedbackSessionWorker { .. }
            );
            execute_with_application(cli, factory)
        }
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            error.print().expect("print CLI help");
            return;
        }
        Err(error) => Err(CliError::new(
            "invalid_arguments",
            error.to_string(),
            serde_json::Value::Null,
        )),
    };
    if protocol_stdout {
        if let Err(error) = result {
            eprintln!("{}", serde_json::json!({"error":error}));
            std::process::exit(1);
        }
        return;
    }
    let (value, success) = match result {
        Ok(value) => {
            let success = !check_outcome || value["passed"] == true;
            (serde_json::json!({ "ok": true, "result": value }), success)
        }
        Err(error) => (serde_json::json!({ "ok": false, "error": error }), false),
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&value).expect("JSON response serialization")
    );
    if !success {
        std::process::exit(1);
    }
}

pub(crate) fn execute_with_application(
    cli: Cli,
    factory: Option<engine_runtime::ApplicationFactory>,
) -> Result<serde_json::Value, CliError> {
    if matches!(
        &cli.command,
        Command::Serve {
            parent_watch: true,
            ..
        }
    ) {
        // Arm this before trusted registration/startup. The supervisor owns the
        // only write end; even SIGKILL closes it. No PID polling or stale-PID kill.
        std::thread::Builder::new()
            .name("service-parent-watch".into())
            .spawn(|| {
                use std::io::Read;
                let _ = std::io::stdin().read_exact(&mut [0u8; 1]);
                std::process::exit(74);
            })
            .map_err(|error| {
                CliError::new(
                    "parent_watch_start",
                    error.to_string(),
                    serde_json::json!({}),
                )
            })?;
    }
    let _attestation = ApplicationEntryAttestation::enter(factory.is_some());
    if matches!(
        &cli.command,
        Command::UiBitmapFont(_)
            | Command::ChangeJobWorker { .. }
            | Command::Verify(_)
            | Command::VerifyPackage { .. }
            | Command::TestSuite { .. }
            | Command::Feedback { .. }
            | Command::FeedbackSession { .. }
            | Command::NativeAuthoring { .. }
    ) {
        return execute(cli);
    }
    if matches!(
        &cli.command,
        Command::FeedbackSessionWorker { parent_watch: true }
    ) {
        return crate::toolchain::feedback::session::worker(factory);
    }
    if matches!(&cli.command, Command::FeedbackWorker { parent_watch: true }) {
        return crate::toolchain::feedback::worker(factory);
    }
    if let Command::NativeAuthoringWorker { parent_watch } = &cli.command {
        return if *parent_watch {
            crate::toolchain::native_authoring::worker(factory)
        } else {
            execute(cli)
        };
    }
    if matches!(&cli.command, Command::DebugWorker { parent_watch: true }) {
        return crate::debug::worker::run_stdio_with_parent_watch_and_application(factory);
    }
    if let Some(factory) = factory {
        engine_runtime::install_application(factory).map_err(crate::runtime_error)?;
    }
    execute(cli)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forbidden_factory() -> Result<engine_core::EngineBuilder, String> {
        panic!("Detached coordinator must not invoke the game factory");
    }

    #[test]
    fn verification_does_not_install_the_game_factory() {
        let temporary = tempfile::tempdir().unwrap();
        let cli = Cli::try_parse_from([
            "engine",
            "verify",
            "--project",
            temporary.path().to_str().unwrap(),
            "--output",
            "unused",
        ])
        .unwrap();
        assert!(execute_with_application(cli, Some(forbidden_factory)).is_err());
        let cli = Cli::try_parse_from([
            "engine",
            "test-suite",
            "--project",
            temporary.path().to_str().unwrap(),
        ])
        .unwrap();
        assert_eq!(
            execute_with_application(cli, Some(forbidden_factory)).unwrap()["case_count"],
            0
        );
    }

    #[test]
    fn native_feedback_coordinates_without_registering_the_game() {
        let temporary = tempfile::tempdir().unwrap();
        let cli = Cli {
            command: Command::Feedback {
                project: temporary.path().to_owned(),
                request: temporary.path().join("missing-request.json"),
                timeout_ms: Some(1000),
                batch: false,
                captures: None,
                validation: None,
            },
        };
        assert!(execute_with_application(cli, Some(forbidden_factory)).is_err());
    }

    #[test]
    fn native_authoring_coordinates_without_registering_the_game() {
        let temporary = tempfile::tempdir().unwrap();
        let request = temporary.path().join("request.json");
        std::fs::write(
            &request,
            r#"{"operation":"discover","request":{"operation":"list"}}"#,
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "engine",
            "native-authoring",
            "--project",
            temporary.path().to_str().unwrap(),
            "--request",
            request.to_str().unwrap(),
        ])
        .unwrap();
        assert!(execute_with_application(cli, Some(forbidden_factory)).is_err());
        assert!(!engine_runtime::has_application());
    }

    #[test]
    fn unsupervised_native_authoring_worker_rejects_before_factory_registration() {
        let cli = Cli::try_parse_from(["engine", "native-authoring-worker"]).unwrap();
        let cause = execute_with_application(cli, Some(forbidden_factory)).unwrap_err();
        assert_eq!(cause.code, "native_authoring_protocol");
        assert!(!engine_runtime::has_application());
    }

    fn empty_factory() -> Result<engine_core::EngineBuilder, String> {
        Ok(engine_core::EngineBuilder::new())
    }

    fn capabilities() -> Cli {
        Cli {
            command: Command::Capabilities,
        }
    }

    #[test]
    fn background_capability_distinguishes_fallback_from_legacy_registration() {
        assert!(!engine_runtime::has_application());
        assert!(supports_background_workers());
        engine_runtime::install_application(empty_factory).unwrap();
        assert!(!supports_background_workers());
        // main_entry passes None; merely reaching the new CLI cannot upgrade
        // an application whose native wrapper already invoked the factory.
        execute_with_application(capabilities(), None).unwrap();
        assert!(!supports_background_workers());
        assert!(execute_with_application(capabilities(), Some(empty_factory)).is_err());
        assert!(!supports_background_workers());
    }

    #[test]
    fn helper_entry_attests_registration_before_application_commands() {
        execute_with_application(capabilities(), Some(empty_factory)).unwrap();
        assert!(engine_runtime::has_application());
        assert!(supports_background_workers());
    }

    #[test]
    fn failed_helper_cannot_attest_a_later_legacy_install() {
        fn invalid_factory() -> Result<engine_core::EngineBuilder, String> {
            Err("Fixture registration failed".into())
        }
        assert!(execute_with_application(capabilities(), Some(invalid_factory)).is_err());
        assert!(!engine_runtime::has_application());
        engine_runtime::install_application(empty_factory).unwrap();
        assert!(!supports_background_workers());
    }

    #[test]
    fn detached_job_coordinator_never_registers_the_application() {
        let root = tempfile::tempdir().unwrap();
        let cause = execute_with_application(
            Cli {
                command: Command::ChangeJobWorker {
                    project: root.path().to_owned(),
                    job_id: "0".repeat(64),
                    generation: 1,
                },
            },
            Some(forbidden_factory),
        )
        .unwrap_err();
        assert_eq!(cause.code, "change_job_not_found");
    }

    #[test]
    fn ordinary_commands_still_validate_the_application_factory() {
        fn invalid_factory() -> Result<engine_core::EngineBuilder, String> {
            Err("Fixture registration failed".into())
        }
        let cause = execute_with_application(
            Cli {
                command: Command::Capabilities,
            },
            Some(invalid_factory),
        )
        .unwrap_err();
        assert_eq!(cause.code, "simulation_error");
        assert!(cause.message.contains("Fixture registration failed"));
    }
}
