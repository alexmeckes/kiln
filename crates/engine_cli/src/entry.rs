use crate::CliError;
#[cfg(feature = "full-cli")]
use crate::{Cli, Command, execute};
#[cfg(feature = "full-cli")]
use clap::{CommandFactory, FromArgMatches, Parser, error::ErrorKind};
use std::{
    cell::Cell,
    io::{self, BufWriter, Write},
};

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

#[cfg(feature = "full-cli")]
pub fn main_entry() {
    main_entry_for_application(None);
}

/// Parse the host operation before invoking a game's eager factory. Detached
/// coordinators run no application code, and watched workers establish their
/// parent lifetime fence before registration can call trusted game code.
#[cfg(feature = "full-cli")]
pub fn main_entry_with_application(factory: engine_runtime::ApplicationFactory) {
    main_entry_for_application(Some(factory));
}

/// Entry point for the optional private Cargo feedback target. Keeping this
/// dispatch separate lets the linker omit the editor, export and CLI commands.
pub fn feedback_entry_with_application(factory: engine_runtime::ApplicationFactory) {
    let _attestation = ApplicationEntryAttestation::enter(true);
    let (output, result) = match watched_worker_command()
        .as_deref()
        .and_then(|name| name.to_str())
    {
        Some("feedback-worker") => (
            CommandOutput::Worker,
            crate::toolchain::feedback::worker(Some(factory)),
        ),
        Some("feedback-session-worker") => (
            CommandOutput::Streaming,
            crate::toolchain::feedback::session::worker(Some(factory)),
        ),
        _ => (
            CommandOutput::Worker,
            Err(CliError::new(
                "invalid_arguments",
                "Expected a parent-watched feedback worker command",
                serde_json::Value::Null,
            )),
        ),
    };
    write_result(output, result, false);
}

/// Entry point for private native authoring. A separate target keeps authoring
/// operations out of the gameplay worker's link and launch path.
#[cfg(feature = "full-cli")]
pub fn authoring_entry_with_application(factory: engine_runtime::ApplicationFactory) {
    let result = if watched_worker_command().as_deref()
        == Some(std::ffi::OsStr::new("native-authoring-worker"))
    {
        let _attestation = ApplicationEntryAttestation::enter(true);
        crate::toolchain::native_authoring::worker(Some(factory))
    } else {
        Err(CliError::new(
            "invalid_arguments",
            "Expected a parent-watched native authoring command",
            serde_json::Value::Null,
        ))
    };
    write_result(CommandOutput::Worker, result, false);
}

fn watched_worker_command() -> Option<std::ffi::OsString> {
    let mut args = std::env::args_os().skip(1);
    let operation = args.next()?;
    (args.next().as_deref() == Some(std::ffi::OsStr::new("--parent-watch"))
        && args.next().is_none())
    .then_some(operation)
}

#[cfg(feature = "full-cli")]
#[derive(Debug, Parser)]
#[command(
    name = "kiln",
    version,
    about = "Kiln — deterministic Rust game engine CLI, MCP server, and Studio host",
    after_help = crate::self_teach::CORE_HELP_FOOTER
)]
struct EntryCli {
    /// Single-line JSON. For scenario, feedback and test, select bounded evidence too.
    #[arg(long)]
    compact: bool,
    /// Single-line JSON only. Keep the original response selection.
    #[arg(long = "compact-json", global = true)]
    compact_json: bool,
    #[command(subcommand)]
    command: Command,
}

#[cfg(feature = "full-cli")]
fn compact_env_enabled() -> bool {
    std::env::var("ENGINE_CLI_COMPACT")
        .ok()
        .is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CommandOutput {
    #[cfg(feature = "full-cli")]
    Pretty,
    #[cfg(feature = "full-cli")]
    Compact,
    Worker,
    Streaming,
}

#[cfg(feature = "full-cli")]
impl CommandOutput {
    fn for_command(command: &Command, compact: bool) -> Self {
        match command {
            Command::Mcp(_)
            | Command::FeedbackSession { .. }
            | Command::FeedbackSessionWorker { .. }
            | Command::ProjectOperationWorker { .. } => Self::Streaming,
            Command::ProjectOperation { .. }
            | Command::NativeAuthoringWorker { .. }
            | Command::FeedbackWorker { .. }
            | Command::DebugWorker { .. }
            | Command::ChangeJobWorker { .. } => Self::Worker,
            _ if compact => Self::Compact,
            _ => Self::Pretty,
        }
    }
}

#[cfg(feature = "full-cli")]
fn main_entry_for_application(factory: Option<engine_runtime::ApplicationFactory>) {
    #[cfg(windows)]
    {
        // Windows binaries default to a 1 MiB main-thread stack, which debug builds
        // can exceed while parsing or executing the CLI command tree. Run the CLI
        // entrypoint on an 8 MiB stack (matching Linux/macOS defaults) without adding
        // a workspace build.rs script.
        std::thread::Builder::new()
            .name("engine-cli".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || run_main_entry(factory))
            .expect("spawn CLI thread")
            .join()
            .unwrap_or_else(|payload| std::panic::resume_unwind(payload));
    }
    #[cfg(not(windows))]
    {
        run_main_entry(factory);
    }
}

#[cfg(feature = "full-cli")]
fn parse_entry_cli(raw_args: &[String]) -> Result<EntryCli, clap::Error> {
    let matches = crate::self_teach::apply_core_command_order(EntryCli::command())
        .try_get_matches_from(raw_args)?;
    let mut cli = EntryCli::from_arg_matches(&matches)?;
    // Only --compact selects evidence. Minifying with --compact-json or
    // ENGINE_CLI_COMPACT must leave the request intact.
    if cli.compact {
        match &mut cli.command {
            Command::Scenario { compact, .. }
            | Command::Feedback { compact, .. }
            | Command::Test { compact, .. } => *compact = true,
            _ => {}
        }
    }
    Ok(cli)
}

#[cfg(feature = "full-cli")]
fn run_main_entry(factory: Option<engine_runtime::ApplicationFactory>) {
    let env_compact = compact_env_enabled();
    let raw_args: Vec<String> = std::env::args().collect();
    let argv_requests_compact = raw_args
        .iter()
        .skip(1)
        .any(|arg| arg == "--compact" || arg == "--compact-json");
    let mut output = if env_compact || argv_requests_compact {
        CommandOutput::Compact
    } else {
        CommandOutput::Pretty
    };
    let mut check_outcome = false;
    let result = match parse_entry_cli(&raw_args) {
        Ok(parsed) => {
            let compact = env_compact
                || parsed.compact
                || parsed.compact_json
                || matches!(
                    &parsed.command,
                    Command::Set(args) if args.compact
                )
                || matches!(
                    &parsed.command,
                    Command::Playtest(args) if args.compact
                )
                || matches!(
                    &parsed.command,
                    Command::Why(args) if args.compact
                )
                || matches!(
                    &parsed.command,
                    Command::See(args) if args.compact
                )
                || matches!(
                    &parsed.command,
                    Command::ImageDiff(args) if args.compact
                )
                || matches!(
                    &parsed.command,
                    Command::Assets {
                        action: Some(crate::asset_cook::AssetsAction::Cook(args)),
                        ..
                    } if args.compact
                )
                || matches!(
                    &parsed.command,
                    Command::Texture {
                        action: crate::texture_cli::TextureAction::Compress(args),
                    } if args.compact
                )
                || matches!(
                    &parsed.command,
                    Command::Texture {
                        action: crate::texture_cli::TextureAction::Inspect(args),
                    } if args.compact
                )
                || matches!(
                    &parsed.command,
                    Command::Cache {
                        action: crate::cli::CacheAction::Status { compact: true, .. }
                            | crate::cli::CacheAction::Prune { compact: true, .. }
                            | crate::cli::CacheAction::Clean { compact: true, .. },
                    }
                )
                || matches!(
                    &parsed.command,
                    Command::SceneDiff { compact: true, .. }
                        | Command::ScriptCheck { compact: true, .. }
                        | Command::Context { compact: true, .. }
                        | Command::Find { compact: true, .. }
                        | Command::AssetAudit { compact: true, .. }
                        | Command::Health { compact: true, .. }
                        | Command::SceneTree { compact: true, .. }
                        | Command::Budget { compact: true, .. }
                        | Command::PerfFix { compact: true, .. }
                        | Command::Schema { compact: true, .. }
                        | Command::ValidateScenes { compact: true, .. }
                        | Command::Feedback { compact: true, .. }
                        | Command::Loop { compact: true, .. }
                        | Command::Loop { polls: Some(_), .. }
                        | Command::Explore { compact: true, .. }
                        | Command::Scenario { compact: true, .. }
                        | Command::Test { compact: true, .. }
                        | Command::Branch { compact: true, .. }
                        | Command::Discover { compact: true, .. }
                        | Command::Project { compact: true, .. }
                        | Command::BuildStatus { compact: true, .. }
                        | Command::Apply { compact: true, .. }
                        | Command::New { compact: true, .. }
                        | Command::Inspect { compact: true, .. }
                        | Command::TestSuite { compact: true, .. }
                );
            let cli = Cli {
                command: parsed.command,
            };
            check_outcome = matches!(
                &cli.command,
                Command::Doctor { .. }
                    | Command::Test { .. }
                    | Command::Playtest(_)
                    | Command::Branch { .. }
                    | Command::Loop { .. }
                    | Command::Explore { .. }
                    | Command::Scenario { .. }
                    | Command::Feedback { .. }
                    | Command::Profile { .. }
                    | Command::Verify(_)
                    | Command::VerifyPackage(_)
                    | Command::ScriptCheck { .. }
                    | Command::Health { .. }
                    | Command::Budget { .. }
                    | Command::ValidateScenes { .. }
            );
            output = CommandOutput::for_command(&cli.command, compact);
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
        Err(error) => Err(crate::self_teach::enrich_cli_parse_error(&error, &raw_args)),
    };
    write_result(output, result, check_outcome);
}

fn write_result(
    output: CommandOutput,
    result: Result<serde_json::Value, CliError>,
    check_outcome: bool,
) {
    if output == CommandOutput::Streaming {
        if let Err(error) = result {
            eprintln!("{}", serde_json::json!({"error":error}));
            std::process::exit(1);
        }
        return;
    }
    let (value, success) = match result {
        Ok(value) => {
            let success = !check_outcome || value["passed"] == true;
            let mut envelope = serde_json::json!({ "ok": true });
            envelope["result"] = value;
            (envelope, success)
        }
        Err(error) => (serde_json::json!({ "ok": false, "error": error }), false),
    };
    // Stream large snapshots through a fixed buffer. Workers and compact mode
    // exchange single-line JSON while interactive runs retain indented output.
    let mut stdout = BufWriter::with_capacity(64 * 1024, io::stdout().lock());
    let written = match output {
        CommandOutput::Worker => serde_json::to_writer(&mut stdout, &value),
        #[cfg(feature = "full-cli")]
        CommandOutput::Compact => serde_json::to_writer(&mut stdout, &value),
        #[cfg(feature = "full-cli")]
        CommandOutput::Pretty => serde_json::to_writer_pretty(&mut stdout, &value),
        CommandOutput::Streaming => unreachable!("streaming returns early"),
    };
    if let Err(error) = written
        .map_err(io::Error::other)
        .and_then(|()| stdout.write_all(b"\n"))
        .and_then(|()| stdout.flush())
    {
        eprintln!("Could not write the command response: {error}");
        std::process::exit(1);
    }
    if !success {
        std::process::exit(1);
    }
}

#[cfg(feature = "full-cli")]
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
            | Command::VerifyPackage(_)
            | Command::TestSuite { .. }
            | Command::Feedback { .. }
            | Command::FeedbackSession { .. }
            | Command::NativeAuthoring { .. }
            | Command::SceneDiff { .. }
            | Command::ImageDiff(_)
            | Command::ScriptCheck { .. }
            | Command::Context { .. }
            | Command::Find { .. }
            | Command::AssetAudit { .. }
            | Command::Assets {
                action: Some(crate::asset_cook::AssetsAction::Cook(_)),
                ..
            }
            | Command::Texture { .. }
            | Command::Cache { .. }
            | Command::Health { .. }
            | Command::SceneTree { .. }
            | Command::Budget { .. }
            | Command::PerfFix { .. }
            | Command::Schema { full: false, .. }
            | Command::ValidateScenes { .. }
            | Command::Collab(_)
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
    if let Command::ProjectOperationWorker {
        project,
        parent_watch,
    } = &cli.command
    {
        return if *parent_watch {
            crate::toolchain::operation_session::worker(project, factory)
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

#[cfg(all(test, feature = "full-cli"))]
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
                capture_ui: None,
                validation: None,
                compact: false,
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

    #[test]
    fn unsupervised_project_operation_worker_rejects_before_factory_registration() {
        let temporary = tempfile::tempdir().unwrap();
        let cli = Cli::try_parse_from([
            "engine",
            "project-operation-worker",
            "--project",
            temporary.path().to_str().unwrap(),
        ])
        .unwrap();
        let cause = execute_with_application(cli, Some(forbidden_factory)).unwrap_err();
        assert_eq!(cause.code, "operation_session_protocol");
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

    #[test]
    fn entry_cli_flags_have_no_clap_conflicts_and_parse_ergonomics() {
        // Match `main_entry_for_application`'s 8 MiB stack so debug builds of the
        // full clap command tree never hit Windows' 1-2 MiB default thread stack.
        std::thread::Builder::new()
            .name("entry-cli-parse-test".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(check_entry_cli_flags_and_ergonomics)
            .expect("spawn CLI parse test thread")
            .join()
            .unwrap();
    }

    fn check_entry_cli_flags_and_ergonomics() {
        use clap::CommandFactory;
        EntryCli::command().debug_assert();

        let parsed = EntryCli::try_parse_from([
            "engine",
            "--compact",
            "test",
            "--project",
            ".",
            "--compact",
        ])
        .unwrap();
        assert!(parsed.compact);
        assert!(matches!(
            parsed.command,
            Command::Test { compact: true, .. }
        ));

        let parsed = EntryCli::try_parse_from([
            "engine",
            "doctor",
            "--project",
            ".",
            "--compact",
            "--scene",
            "a.scene.json,b.scene.json",
            "--compact-json",
        ])
        .unwrap();
        assert!(parsed.compact_json);
        let Command::Doctor { options, .. } = parsed.command else {
            panic!("expected doctor");
        };
        assert!(options.compact);
        assert!(!options.perf_only);
        assert_eq!(options.scenes, vec!["a.scene.json", "b.scene.json"]);

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "--compact",
            "doctor",
            "--project",
            ".",
            "--perf-only",
        ])
        .unwrap();
        assert!(parsed.compact);
        let Command::Doctor { options, .. } = parsed.command else {
            panic!("expected doctor");
        };
        assert!(options.perf_only);

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "--compact",
            "context",
            "--project",
            ".",
            "--scene",
            "scenes/boss.scene.json",
            "--max-entities",
            "32",
        ])
        .unwrap();
        assert!(parsed.compact);
        let Command::Context {
            scene,
            max_entities,
            ..
        } = parsed.command
        else {
            panic!("expected context");
        };
        assert_eq!(scene.as_deref(), Some("scenes/boss.scene.json"));
        assert_eq!(max_entities, 32);

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "--compact",
            "script-check",
            "--project",
            ".",
            "--all-scenes",
            "--dry-run-ticks",
            "5",
        ])
        .unwrap();
        assert!(parsed.compact);
        assert!(matches!(
            parsed.command,
            Command::ScriptCheck {
                all_scenes: true,
                dry_run_ticks: 5,
                ..
            }
        ));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "--compact",
            "find",
            "--project",
            ".",
            "--label",
            "sentinel",
            "--component",
            "engine.script@1",
            "--scene",
            "scenes/citadel.scene.json",
            "--limit",
            "16",
        ])
        .unwrap();
        assert!(parsed.compact);
        let Command::Find {
            label,
            component,
            scene,
            limit,
            ..
        } = parsed.command
        else {
            panic!("expected find");
        };
        assert_eq!(label.as_deref(), Some("sentinel"));
        assert_eq!(component.as_deref(), Some("engine.script@1"));
        assert_eq!(scene.as_deref(), Some("scenes/citadel.scene.json"));
        assert_eq!(limit, 16);

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "--compact",
            "asset-audit",
            "--project",
            ".",
            "--top",
            "5",
        ])
        .unwrap();
        assert!(parsed.compact);
        assert!(matches!(parsed.command, Command::AssetAudit { top: 5, .. }));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "assets",
            "cook",
            "--project",
            ".",
            "--profile",
            "mobile",
            "--dry-run",
            "--max-bundle-mb",
            "40",
            "--rig-translation-tol",
            "0.001",
            "--rig-rotation-tol-deg",
            "0.1",
            "--lod-ratios",
            "0.5,0.25",
            "--compress-textures",
            "--texture-min-dim",
            "256",
            "--compact",
        ])
        .unwrap();
        assert!(matches!(
            parsed.command,
            Command::Assets {
                action: Some(crate::asset_cook::AssetsAction::Cook(ref args)),
                ..
            } if args.profile == crate::asset_cook::CookProfile::Mobile
                && args.dry_run
                && args.compress_textures
                && args.texture_min_dim == 256
                && args.max_bundle_mb == Some(40.0)
                && args.lod_ratios == vec![0.5, 0.25]
                && args.compact
        ));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "export",
            "--project",
            ".",
            "--scene",
            "scenes/main.scene.json",
            "--cook",
            "--cook-profile",
            "web",
        ])
        .unwrap();
        assert!(matches!(
            parsed.command,
            Command::Export {
                cook: true,
                cook_profile: Some(crate::asset_cook::CookProfile::Web),
                ..
            }
        ));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "export",
            "--project",
            ".",
            "--compress-textures",
            "--texture-format",
            "etc2",
            "--max-texture-dim",
            "1024",
        ])
        .unwrap();
        assert!(matches!(
            parsed.command,
            Command::Export {
                compress_textures: true,
                texture_format: Some(crate::asset_cook::TextureFormatArg::Etc2),
                max_texture_dim: Some(1024),
                ..
            }
        ));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "texture",
            "compress",
            "hero.png",
            "--format",
            "bc7",
            "--max-dim",
            "512",
            "--dry-run",
            "--compact",
        ])
        .unwrap();
        assert!(matches!(
            parsed.command,
            Command::Texture {
                action: crate::texture_cli::TextureAction::Compress(ref args),
            } if args.format == crate::asset_cook::TextureFormatArg::Bc7
                && args.max_dim == Some(512)
                && args.dry_run
                && args.compact
        ));

        let parsed =
            EntryCli::try_parse_from(["kiln", "texture", "inspect", "hero.ktx2", "--compact"])
                .unwrap();
        assert!(matches!(
            parsed.command,
            Command::Texture {
                action: crate::texture_cli::TextureAction::Inspect(ref args),
            } if args.compact
        ));

        let parsed = EntryCli::try_parse_from(["kiln", "assets", "--project", "."]).unwrap();
        assert!(matches!(
            parsed.command,
            Command::Assets { action: None, .. }
        ));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "cache",
            "prune",
            "--project",
            ".",
            "--days",
            "5",
            "--keep-builds",
            "2",
            "--keep-evidence",
            "3",
            "--max-gb",
            "6",
            "--shared",
            "--dry-run",
            "--compact",
        ])
        .unwrap();
        assert!(matches!(
            parsed.command,
            Command::Cache {
                action: crate::cli::CacheAction::Prune {
                    days: 5,
                    keep_builds: 2,
                    keep_evidence: 3,
                    max_gb: Some(gb),
                    shared: true,
                    dry_run: true,
                    compact: true,
                    ..
                }
            } if (gb - 6.0).abs() < 1e-6
        ));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "cache",
            "status",
            "--project",
            ".",
            "--include-sdk-target",
            "--compact",
        ])
        .unwrap();
        assert!(matches!(
            parsed.command,
            Command::Cache {
                action: crate::cli::CacheAction::Status {
                    include_sdk_target: true,
                    compact: true,
                    ..
                }
            }
        ));

        let parsed =
            EntryCli::try_parse_from(["kiln", "cache", "clean", "--all", "--dry-run", "--compact"])
                .unwrap();
        assert!(matches!(
            parsed.command,
            Command::Cache {
                action: crate::cli::CacheAction::Clean {
                    all: true,
                    dry_run: true,
                    compact: true,
                    ..
                }
            }
        ));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "--compact",
            "health",
            "--project",
            ".",
            "--dry-run-ticks",
            "5",
        ])
        .unwrap();
        assert!(parsed.compact);
        assert!(matches!(
            parsed.command,
            Command::Health {
                dry_run_ticks: 5,
                ..
            }
        ));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "--compact",
            "scene-tree",
            "--project",
            ".",
            "--scene",
            "scenes/hub.scene.json",
            "--max-depth",
            "4",
            "--max-nodes",
            "64",
        ])
        .unwrap();
        assert!(parsed.compact);
        let Command::SceneTree {
            scene,
            max_depth,
            max_nodes,
            ..
        } = parsed.command
        else {
            panic!("expected scene-tree");
        };
        assert_eq!(scene.as_deref(), Some("scenes/hub.scene.json"));
        assert_eq!(max_depth, 4);
        assert_eq!(max_nodes, 64);

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "--compact",
            "budget",
            "--project",
            ".",
            "--scene",
            "scenes/citadel.scene.json",
        ])
        .unwrap();
        assert!(parsed.compact);
        let Command::Budget { scene, .. } = parsed.command else {
            panic!("expected budget");
        };
        assert_eq!(scene.as_deref(), Some("scenes/citadel.scene.json"));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "--compact",
            "perf-fix",
            "--project",
            ".",
            "--dry-run",
        ])
        .unwrap();
        assert!(parsed.compact);
        assert!(matches!(
            parsed.command,
            Command::PerfFix { dry_run: true, .. }
        ));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "--compact",
            "schema",
            "--component",
            "engine.material@1",
        ])
        .unwrap();
        assert!(parsed.compact);
        let Command::Schema {
            component,
            filter,
            full,
            ..
        } = parsed.command
        else {
            panic!("expected schema");
        };
        assert_eq!(component.as_deref(), Some("engine.material@1"));
        assert!(filter.is_none());
        assert!(!full);

        let parsed = EntryCli::try_parse_from(["kiln", "schema", "--filter", "light"]).unwrap();
        let Command::Schema {
            component, filter, ..
        } = parsed.command
        else {
            panic!("expected schema");
        };
        assert!(component.is_none());
        assert_eq!(filter.as_deref(), Some("light"));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "--compact",
            "validate-scenes",
            "--project",
            ".",
            "--scene",
            "scenes/main.scene.json",
        ])
        .unwrap();
        assert!(parsed.compact);
        let Command::ValidateScenes { scene, .. } = parsed.command else {
            panic!("expected validate-scenes");
        };
        assert_eq!(scene.as_deref(), Some("scenes/main.scene.json"));

        let parsed =
            EntryCli::try_parse_from(["kiln", "new", "my-action", "--template", "3d-action"])
                .unwrap();
        let Command::New { template, .. } = parsed.command else {
            panic!("expected new");
        };
        assert_eq!(template, "3d-action");

        let parsed = EntryCli::try_parse_from(["kiln", "new", "my-default"]).unwrap();
        let Command::New { template, .. } = parsed.command else {
            panic!("expected new");
        };
        assert_eq!(template, "game");

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "verify-package",
            "--package",
            "dist",
            "--require-steam",
            "--steam-appid",
            "480",
        ])
        .unwrap();
        assert!(matches!(
            parsed.command,
            Command::VerifyPackage(ref args) if args.require_steam && args.steam_appid == Some(480)
        ));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "export",
            "--scene",
            "scenes/main.scene.json",
            "--output",
            "dist",
            "--target",
            "windows",
            "--backend",
            "native",
            "--app-id",
            "com.example.steam",
            "--steam-appid",
            "480",
        ])
        .unwrap();
        let Command::Export { options, .. } = parsed.command else {
            panic!("expected export");
        };
        assert_eq!(options.steam_appid, Some(480));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "doctor",
            "--project",
            ".",
            "--fix",
            "--dry-run",
            "--perf-only",
        ])
        .unwrap();
        let Command::Doctor { options, .. } = parsed.command else {
            panic!("expected doctor");
        };
        assert!(options.fix);
        assert!(options.dry_run);
        assert!(options.perf_only);

        let parsed = EntryCli::try_parse_from([
            "engine",
            "discover",
            "--project",
            ".",
            "--request-json",
            r#"{"operation":"list"}"#,
        ])
        .unwrap();
        let Command::Discover {
            request: Some(request),
            ..
        } = parsed.command
        else {
            panic!("expected discover");
        };
        assert_eq!(request.to_str().unwrap(), r#"{"operation":"list"}"#);

        let parsed =
            EntryCli::try_parse_from(["engine", "mcp", "--project", ".", "--compact-schemas"])
                .unwrap();
        assert!(matches!(
            parsed.command,
            Command::Mcp(ref args) if args.compact_schemas && !args.full_schemas
        ));

        let parsed = EntryCli::try_parse_from(["kiln", "mcp", "--project", "."]).unwrap();
        assert!(matches!(
            parsed.command,
            Command::Mcp(ref args) if !args.compact_schemas && !args.full_schemas && !args.all_tools
        ));

        let parsed =
            EntryCli::try_parse_from(["kiln", "mcp", "--project", ".", "--full-schemas"]).unwrap();
        assert!(matches!(
            parsed.command,
            Command::Mcp(ref args) if !args.compact_schemas && args.full_schemas
        ));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "scene-diff",
            "--from",
            "a.scene.json",
            "--to",
            "b.scene.json",
            "--compact",
        ])
        .unwrap();
        assert!(matches!(
            parsed.command,
            Command::SceneDiff { compact: true, .. }
        ));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "set",
            "--project",
            ".",
            "--scene",
            "scenes/main.scene.json",
            "--entity",
            "player",
            "--component",
            "engine.transform3d@1",
            "--pointer",
            "/translation/0",
            "--value",
            "5.0",
            "--dry-run",
            "--compact",
        ])
        .unwrap();
        assert!(matches!(
            parsed.command,
            Command::Set(ref args) if args.dry_run && args.compact
        ));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "see",
            "--project",
            ".",
            "--scene",
            "scenes/citadel.scene.json",
            "--tick",
            "12",
            "--width",
            "640",
            "--height",
            "360",
            "--out",
            "/tmp/frame.png",
            "--software",
            "--compact",
        ])
        .unwrap();
        assert!(matches!(
            parsed.command,
            Command::See(ref args)
                if args.tick == 12
                    && args.width == 640
                    && args.height == 360
                    && args.software
                    && args.compact
                    && args.out.is_some()
        ));

        let parsed = EntryCli::try_parse_from([
            "kiln",
            "new",
            "my-git-game",
            "--sdk-git",
            "https://github.com/alexmeckes/kiln.git",
        ])
        .unwrap();
        assert!(matches!(
            parsed.command,
            Command::New {
                sdk_path: None,
                sdk_git: Some(_),
                ..
            }
        ));

        let parsed = EntryCli::try_parse_from([
            "engine",
            "inspect",
            "scenes/main.scene.json",
            "--summary",
            "--entity-id",
            "e1,e2",
        ])
        .unwrap();
        let Command::Inspect {
            summary,
            entity_ids,
            ..
        } = parsed.command
        else {
            panic!("expected inspect");
        };
        assert!(summary);
        assert_eq!(entity_ids, vec!["e1", "e2"]);

        let parsed = EntryCli::try_parse_from(["kiln", "mcp", "--all-tools"]).unwrap();
        assert!(matches!(
            parsed.command,
            Command::Mcp(ref args) if args.all_tools && !args.full_schemas
        ));

        let parsed = EntryCli::try_parse_from(["kiln", "mcp"]).unwrap();
        assert!(matches!(
            parsed.command,
            Command::Mcp(ref args) if !args.all_tools && !args.full_schemas
        ));
    }

    #[test]
    fn command_tree_builds_on_a_one_mebibyte_stack_without_changing_descriptions() {
        // Windows gives a program's main thread 1 MiB.
        std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(|| {
                let mut cmd = crate::self_teach::apply_core_command_order(EntryCli::command());
                let abouts = |cmd: &clap::Command| {
                    cmd.get_subcommands()
                        .map(|sub| format!("{}: {:?}", sub.get_name(), sub.get_about()))
                        .collect::<Vec<_>>()
                };
                let declared = abouts(&cmd);
                // Runs every deferred builder. A doc comment on a flattened or
                // nested argument type would now replace its command's text.
                cmd.build();
                assert_eq!(abouts(&cmd)[..declared.len()], declared[..]);
                cmd.render_long_help();
                parse_entry_cli(&["kiln".to_owned(), "capabilities".to_owned()]).unwrap();
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn help_lists_core_commands_before_advanced_and_parse_errors_include_working_example() {
        let help = {
            let mut cmd = crate::self_teach::apply_core_command_order(EntryCli::command());
            cmd.render_help().to_string()
        };
        assert!(
            help.contains("Core workflow commands"),
            "expected Core workflow footer in --help:\n{help}"
        );
        let pos = |name: &str| {
            help.find(&format!("\n  {name}"))
                .unwrap_or_else(|| panic!("expected subcommand '{name}' in --help:\n{help}"))
        };
        for core in [
            "new", "context", "health", "inspect", "see", "set", "feedback", "playtest", "why",
            "play", "export", "mcp",
        ] {
            for advanced in ["ui-bitmap-font", "transact", "cloud-progress-serve"] {
                assert!(
                    pos(core) < pos(advanced),
                    "expected Core command '{core}' before Advanced command '{advanced}' in --help"
                );
            }
        }

        let raw = vec![
            "kiln".to_owned(),
            "set".to_owned(),
            "--project".to_owned(),
            ".".to_owned(),
        ];
        let clap_err = parse_entry_cli(&raw).unwrap_err();
        let enriched = crate::self_teach::enrich_cli_parse_error(&clap_err, &raw);
        assert_eq!(enriched.code, "invalid_arguments");
        assert_eq!(enriched.details["command"], "set");
        assert!(
            enriched.details["working_example"]
                .as_str()
                .unwrap()
                .contains("kiln set")
        );
        let missing = enriched.details["missing_args"].as_array().unwrap();
        assert_eq!(
            missing.len(),
            3,
            "expected separate missing_args entries for --entity, --component, --value; got {missing:?}"
        );
        assert!(!help.contains("15-tool"), "stale 15-tool mention in --help");
        assert!(!help.contains("I-7"), "internal ticket tag I-7 in --help");

        // Negative numeric JSON literals must parse cleanly on `kiln set --value`.
        let neg_set = EntryCli::try_parse_from([
            "kiln",
            "set",
            "--project",
            ".",
            "--entity",
            "Goal Crystal",
            "--component",
            "engine.transform3d@1",
            "--pointer",
            "/translation/0",
            "--value",
            "-3.5",
            "--dry-run",
            "--compact",
        ])
        .expect("kiln set must accept negative numeric --value");
        assert!(matches!(
            neg_set.command,
            Command::Set(ref args) if args.value == "-3.5" && args.dry_run && args.compact
        ));

        // Core subcommands like `feedback`, `scenario`, `discover`, `apply`, `project`, `build-status`
        // accept `--compact` after the subcommand consistently.
        let fb = EntryCli::try_parse_from([
            "kiln",
            "feedback",
            "--project",
            "/tmp/demo",
            "--request",
            "tests/smoke.scenario.json",
            "--compact",
        ])
        .expect("kiln feedback must accept --compact");
        assert!(matches!(
            fb.command,
            Command::Feedback { compact: true, .. }
        ));

        let new_compact =
            EntryCli::try_parse_from(["kiln", "new", "/tmp/demo", "--scripted", "--compact"])
                .expect("kiln new must accept --compact");
        assert!(matches!(
            new_compact.command,
            Command::New { compact: true, .. }
        ));

        let inspect_compact = EntryCli::try_parse_from([
            "kiln",
            "inspect",
            "scenes/main.scene.json",
            "--summary",
            "--compact",
        ])
        .expect("kiln inspect must accept --compact");
        assert!(matches!(
            inspect_compact.command,
            Command::Inspect { compact: true, .. }
        ));

        // Subcommand typos must never suggest running `--help` on the typo itself.
        let typo_err = EntryCli::try_parse_from(["kiln", "helth"]).unwrap_err();
        let typo_enriched =
            crate::self_teach::enrich_cli_parse_error(&typo_err, &["kiln".into(), "helth".into()]);
        let hint = typo_enriched.details["hint"].as_str().unwrap();
        assert!(
            !hint.contains("helth --help"),
            "typo hint must not tell user to run `kiln helth --help`: {hint}"
        );
        assert!(
            typo_enriched.details["suggestions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "health"),
            "expected 'health' in suggestions: {}",
            typo_enriched.details
        );
        assert!(
            typo_enriched.details["working_example"]
                .as_str()
                .unwrap()
                .contains("kiln health")
        );
    }

    #[test]
    fn feedback_resolves_project_relative_request_path_on_scripted_project() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("demo");
        let created = execute_with_application(
            Cli::try_parse_from([
                "kiln",
                "new",
                project_dir.to_str().unwrap(),
                "--scripted",
                "--3d",
            ])
            .unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(created["runtime"], "scripted");

        // Pass the exact project-relative `tests/smoke.scenario.json` path from `next_commands`
        // even though the process CWD is NOT inside `project_dir`.
        let result = execute_with_application(
            Cli::try_parse_from([
                "kiln",
                "feedback",
                "--project",
                project_dir.to_str().unwrap(),
                "--request",
                "tests/smoke.scenario.json",
                "--compact",
            ])
            .unwrap(),
            None,
        )
        .expect("kiln feedback must resolve project-relative --request path");
        assert_eq!(result["passed"], true);
        assert_eq!(result["runtime"], "scripted");
    }
}
