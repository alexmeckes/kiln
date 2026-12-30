//! Application worker dispatch, stdin/stdout bridge execution, and project test runners.
use super::*;

pub fn dispatch(root: &Path, operation: &str, args: Value) -> Option<Result<Value, CliError>> {
    dispatch_operation(root, operation, args, false)
}

/// Profiling must observe a previously selected, verified build. It may not
/// compile, select a profile, or refresh persistent build metadata as a side effect.
pub fn dispatch_read_only(
    root: &Path,
    operation: &str,
    args: Value,
) -> Option<Result<Value, CliError>> {
    dispatch_operation(root, operation, args, true)
}

/// Runs one project operation in an application worker and returns its result.
/// The worker reads `args` from stdin and answers with a JSON envelope on stdout.
pub(super) fn call_application(
    native: &Path,
    root: &Path,
    operation: &str,
    args: &Value,
) -> Result<Value, CliError> {
    let mut command = Process::new(native);
    command
        .args(["project-operation", "--project"])
        .arg(root)
        .args(["--operation", operation])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // Suite progress belongs to the outer command's stderr observer.
        .stderr(if operation == "test_scenarios" {
            Stdio::inherit()
        } else {
            Stdio::piped()
        });
    engine_cli_toolchain::dylib::apply_child_library_path(&mut command, root, native);
    let mut child = command.spawn().map_err(|e| CliError::io(native, e))?;
    {
        let mut stdin = std::io::BufWriter::with_capacity(64 * 1024, child.stdin.take().unwrap());
        serde_json::to_writer(&mut stdin, args)
            .and_then(|()| stdin.flush().map_err(serde_json::Error::io))
            .map_err(|e| CliError::new("application_input", e.to_string(), json!({})))?;
    }
    let result = child
        .wait_with_output()
        .map_err(|e| CliError::new("application_wait", e.to_string(), json!({})))?;
    let mut envelope: Value = serde_json::from_slice(&result.stdout).map_err(|e| {
        CliError::new(
            "application_protocol",
            e.to_string(),
            json!({"stderr":String::from_utf8_lossy(&result.stderr)}),
        )
    })?;
    if envelope["ok"] == true {
        Ok(envelope["result"].take())
    } else {
        let e = &envelope["error"];
        Err(CliError::new(
            e["code"].as_str().unwrap_or("application_error"),
            e["message"].as_str().unwrap_or("Application failed"),
            e["details"].clone(),
        ))
    }
}

fn current_exe_canonical() -> Option<&'static PathBuf> {
    static CURRENT_EXE: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    CURRENT_EXE
        .get_or_init(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| fs::canonicalize(p).ok())
        })
        .as_ref()
}

/// Operations whose result comes from the native application alone. They accept a
/// native-only publication and build one when `wasm-bindgen` is unavailable.
const NATIVE_SIMULATION_OPERATIONS: [&str; 2] = ["simulate", "scenario"];

pub(super) fn dispatch_operation(
    root: &Path,
    operation: &str,
    args: Value,
    read_only: bool,
) -> Option<Result<Value, CliError>> {
    if let Some(result) = native_authoring::local_dispatch(root, operation) {
        return result;
    }
    if !has_manifest(root) || crate::scripted_runtime::is_scripted_project(root) {
        return None;
    }
    // Inside a parent-verified `project-operation-worker`, the parent server has
    // already verified freshness for this exact `(root, build_id, native)` before
    // sending the request line; execute locally without re-hashing the project.
    if operation_session::is_supervised_worker()
        && operation != "export"
        && engine_runtime::has_application()
    {
        return None;
    }
    let current_executable = current_exe_canonical();
    let saved = saved_status(root);
    if !read_only
        && operation != "export"
        && engine_runtime::has_application()
        && saved["native"]
            .as_str()
            .and_then(|p| fs::canonicalize(p).ok())
            .as_ref()
            == current_executable
    {
        return None;
    }
    let result = (|| {
        let build = match if read_only {
            if matches!(
                operation,
                "export" | "dev_web_play" | "dev_web_play_package"
            ) {
                verify_current_status_inner(root, status(root)?, true)
            } else {
                observe_current_native_build(root)
            }
        } else if operation == "export" {
            production_build(root)
        } else if NATIVE_SIMULATION_OPERATIONS.contains(&operation) {
            // Fixed-tick simulation runs the native application only. Like
            // `engine test`, reuse a current paired build but never demand Wasm.
            ensure_current_native_build(root)
        } else {
            ensure_current_build(root)
        } {
            Ok(build) => build,
            Err(error) => {
                operation_session::invalidate_active(root);
                return Err(error);
            }
        };
        let native = PathBuf::from(build["native"].as_str().ok_or_else(|| {
            operation_session::invalidate_active(root);
            CliError::new(
                "build_missing",
                "Native application is unavailable",
                json!({}),
            )
        })?);
        if current_executable.is_some()
            && fs::canonicalize(&native).ok().as_ref() == current_executable
        {
            return Ok(None);
        }
        if !matches!(operation, "test_scenarios" | "export")
            && let Some(build_id) = build["build_id"].as_str()
            && let Some(outcome) = operation_session::invoke_active(
                // Background checks require an existing build. A verified
                // repair may publish through that same selected build, so
                // never retry it implicitly after a lost worker response.
                root,
                build_id,
                &native,
                operation,
                &args,
                read_only
                    && !(operation == "gameplay_loop" && args["request"]["publish"].is_object()),
            )
        {
            return outcome.map(Some);
        }
        call_application(&native, root, operation, &args).map(Some)
    })();
    match result {
        Ok(None) => None,
        Ok(Some(value)) => Some(Ok(value)),
        Err(error) => Some(Err(error)),
    }
}

pub fn execute_bridge(root: &Path, operation: &str) -> Result<Value, CliError> {
    // A compact, registration-only probe for the build publisher. It must not
    // open a project, dispatch to a previous build or execute gameplay startup.
    if operation == "build_identity" {
        let mut identity = application_identity::inspect()?;
        identity["native_capture"] = json!(cfg!(feature = "native-capture"));
        return Ok(identity);
    }
    let maximum = if operation == "discover" {
        crate::discovery::MAX_REQUEST_BYTES as u64
    } else {
        32 * 1024 * 1024
    };
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(maximum + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| CliError::new("bridge_input", e.to_string(), json!({})))?;
    if bytes.len() as u64 > maximum {
        return Err(CliError::new(
            "size_limit",
            "Bridge request too large",
            json!({}),
        ));
    }
    execute_bridge_bytes(root, operation, &bytes)
}

pub(crate) fn execute_bridge_bytes(
    root: &Path,
    operation: &str,
    bytes: &[u8],
) -> Result<Value, CliError> {
    if operation == "build_identity" {
        let mut identity = application_identity::inspect()?;
        identity["native_capture"] = json!(cfg!(feature = "native-capture"));
        return Ok(identity);
    }
    let maximum = if operation == "discover" {
        crate::discovery::MAX_REQUEST_BYTES
    } else {
        32 * 1024 * 1024
    };
    if bytes.len() > maximum {
        return Err(CliError::new(
            "size_limit",
            "Bridge request too large",
            json!({}),
        ));
    }
    // Direct-decode operations avoid allocating an intermediate `Value` DOM.
    let validate_json_syntax = |bytes: &[u8]| -> Result<(), CliError> {
        serde_json::from_slice::<serde::de::IgnoredAny>(bytes)
            .map(|_| ())
            .map_err(|e| CliError::new("invalid_request", e.to_string(), json!({})))
    };
    let decode_typed = |error: serde_json::Error| -> CliError {
        if error.is_syntax() || error.is_eof() {
            CliError::new("invalid_request", error.to_string(), json!({}))
        } else {
            crate::serialization_error(error)
        }
    };
    match operation {
        "change" => {
            let request = crate::changes::ChangeRequest::from_json(bytes)?;
            return Project::open(root)?.change(request);
        }
        "discover" => {
            let request = crate::discovery::DiscoveryRequest::from_json(bytes)?;
            return Project::open(root)?.discover(request);
        }
        "project_query" => {
            let request = crate::query::QueryRequest::from_json(bytes)?;
            return Project::open(root)?.query(request);
        }
        "project_transaction"
        | "tiles"
        | "audio"
        | "sequence"
        | "behavior"
        | "sprites"
        | "trails"
        | "effects"
        | "material"
        | "collider"
        | "navigation"
        | "navigation2d"
        | "character"
        | "world"
        | "doctor"
        | "ui_layout"
        | "ui_layout_batch"
        | "scenario"
        | "branch"
        | "playtest"
        | "explore"
        | "test_changed"
        | "gameplay_loop"
        | "asset_pipeline"
        | "progress"
        | "platform"
        | "profile" => {
            let project = match Project::open(root) {
                Ok(project) => project,
                Err(error) => {
                    validate_json_syntax(bytes)?;
                    return Err(error);
                }
            };
            return match operation {
                "project_transaction" => {
                    project.transaction(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "tiles" => project.tiles(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "audio" => project.audio(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "sequence" => {
                    project.sequence(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "behavior" => {
                    project.behavior(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "sprites" => project.sprites(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "trails" => project.trails(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "effects" => project.effects(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "material" => {
                    project.material(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "collider" => {
                    project.collider(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "navigation" => {
                    project.navigation(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "navigation2d" => {
                    project.navigation2d(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "character" => {
                    project.character(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "world" => project.world(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "doctor" => project.doctor(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "ui_layout" => {
                    project.ui_layout(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "ui_layout_batch" => {
                    project.ui_layout_batch(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "branch" => project.branch(serde_json::from_slice(bytes).map_err(decode_typed)?),
                "scenario" => {
                    project.scenario(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "test_changed" => crate::verification::incremental::selected(&project),
                "gameplay_loop" => crate::verification::gameplay::selected(
                    &project,
                    serde_json::from_slice(bytes).map_err(decode_typed)?,
                ),
                "explore" => {
                    let request = serde_json::from_slice(bytes).map_err(decode_typed)?;
                    crate::scenario::explore::validate(&request)?;
                    crate::playtest::with_selected(&project, |build| {
                        project.explore_local(request, Some(build))
                    })
                }
                "playtest" => crate::playtest::run_selected(
                    &project,
                    serde_json::from_slice(bytes).map_err(decode_typed)?,
                ),
                "asset_pipeline" => {
                    project.asset_pipeline(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "progress" => {
                    project.progress(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "platform" => {
                    project.platform(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                "profile" => {
                    project.profile_input(serde_json::from_slice(bytes).map_err(decode_typed)?)
                }
                _ => unreachable!(),
            };
        }
        _ => {}
    }
    let mut args: Value = serde_json::from_slice(bytes)
        .map_err(|e| CliError::new("invalid_request", e.to_string(), json!({})))?;
    let project = Project::open(root)?;
    fn text<'a>(args: &'a Value, name: &str) -> Result<&'a str, CliError> {
        args[name]
            .as_str()
            .ok_or_else(|| CliError::new("invalid_request", format!("Missing {name}"), json!({})))
    }
    match operation {
        "prefab" => {
            let op = text(&args, "operation")?.to_owned();
            project.prefab_operation(&op, args["arguments"].take())
        }
        "schema" => crate::schema::full_schema(),
        "project" => project.describe(),
        "inspect" => {
            let include_runtime = match args.get("include_runtime") {
                Some(value) => value.as_bool().ok_or_else(|| {
                    CliError::new(
                        "invalid_request",
                        "include_runtime must be a boolean",
                        json!({}),
                    )
                })?,
                None => true,
            };
            project.inspect_with_runtime(text(&args, "path")?, include_runtime)
        }
        "inspect_source" => project.inspect_source(text(&args, "path")?),
        "transaction" => {
            let _guard = project.authored_guard()?;
            crate::store::SceneStore::open(&project.scene_path(text(&args, "path")?)?)?
                .transaction(text(&args, "request_id")?)
        }
        "apply" => {
            let path = text(&args, "path")?.to_owned();
            let request = serde_json::from_value(args["request"].take())
                .map_err(crate::serialization_error)?;
            project.apply(&path, request)
        }
        "undo" => project.undo(
            text(&args, "path")?,
            text(&args, "transaction_id")?,
            text(&args, "request_id")?.into(),
        ),
        "create" => project.create_scene(text(&args, "path")?, text(&args, "template")?),
        "simulate" => {
            let path = text(&args, "path")?.to_owned();
            let ticks = args["ticks"].as_u64().unwrap_or(0) as u32;
            let seed = args["seed"].as_u64().unwrap_or(1);
            let paths: Vec<String> = args
                .get_mut("paths")
                .map(Value::take)
                .map(serde_json::from_value)
                .transpose()
                .map_err(crate::serialization_error)?
                .unwrap_or_default();
            let no_checkpoint = args
                .get("no_checkpoint")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let inputs = serde_json::from_value(args["inputs"].take())
                .map_err(crate::serialization_error)?;
            project.simulate_with_options(&path, ticks, seed, inputs, &paths, no_checkpoint)
        }
        "see" => {
            let request: crate::see::SeeRequest =
                serde_json::from_value(args).map_err(crate::serialization_error)?;
            project.see(request)
        }
        "test_scenarios" => test_suite::execute(&project, &args),
        "dev_web_play_package" => web_play::stage_pinned(
            &project,
            text(&args, "path")?,
            crate::project::package::Destination::DevPlay,
            text(&args, "build_id")?,
        ),
        "dev_web_play" => web_play::stage_pinned(
            &project,
            text(&args, "path")?,
            crate::project::package::Destination::Directory(Path::new(text(&args, "output")?)),
            text(&args, "build_id")?,
        ),
        "native_play_content" => native_play::execute_content(&project, &args),
        "export" => {
            let path = text(&args, "path")?.to_owned();
            let web = PathBuf::from(text(&args, "web")?);
            let output = PathBuf::from(text(&args, "output")?);
            let options = serde_json::from_value(
                args.get_mut("options")
                    .map(Value::take)
                    .unwrap_or_else(|| Value::Object(serde_json::Map::new())),
            )
            .map_err(crate::serialization_error)?;
            project.export_with_options(&path, &web, &output, options)
        }
        _ => Err(CliError::new(
            "unknown_operation",
            "Unknown application operation",
            json!({"operation":operation}),
        )),
    }
}

pub fn test_project(root: &Path) -> Result<Value, CliError> {
    test_project_with_options(root, TestOptions::default())
}

pub fn test_project_with_options(root: &Path, options: TestOptions) -> Result<Value, CliError> {
    test_project_scope(root, RustTestScope::WithScenarios, options)
}

/// Independent Rust-test evidence for coordinators that already own scenario results.
pub fn test_rust_project(root: &Path) -> Result<Value, CliError> {
    test_project_scope(root, RustTestScope::AllRust, TestOptions::default())
}

enum RustTestScope<'a> {
    WithScenarios,
    AllRust,
    IntegrationTarget(&'a str),
}

fn invalid_rust_target() -> CliError {
    CliError::new(
        "invalid_test_options",
        "rust_target must be a single Cargo integration test target name",
        json!({"field":"rust_target"}),
    )
}

/// Select one literal target. Cargo supports glob patterns for --test, which
/// could otherwise execute multiple targets under a single-target receipt.
pub fn test_rust_target(root: &Path, target: &str) -> Result<Value, CliError> {
    if target.is_empty()
        || target.starts_with('-')
        || !target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(invalid_rust_target());
    }
    test_project_scope(
        root,
        RustTestScope::IntegrationTarget(target),
        TestOptions::default(),
    )
}

pub(crate) fn test_project_request(root: &Path, args: &Value) -> Result<Value, CliError> {
    let options = TestOptions::from_args(args)?;
    match args.get("rust_target") {
        None => test_project_with_options(root, options),
        Some(target) => test_rust_target(root, target.as_str().ok_or_else(invalid_rust_target)?),
    }
}

fn test_project_scope(
    root: &Path,
    scope: RustTestScope<'_>,
    options: TestOptions,
) -> Result<Value, CliError> {
    let (root, manifest) = manifest(root)?;
    if manifest.runtime == ManifestRuntime::Scripted {
        if !matches!(scope, RustTestScope::WithScenarios) {
            return Err(CliError::new(
                "scripted_rust_tests_unsupported",
                "Scripted projects have no Rust tests. Run kiln test without a Rust scope.",
                json!({"runtime":"scripted","rust_tests":"not_run",
                "rust_target": match scope {
                    RustTestScope::IntegrationTarget(name) => Some(name),
                    _ => None
                }}),
            ));
        }
        return crate::scripted_runtime::run_test_suite(&root, options);
    }
    let native_host =
        physics_selection::supports_feature(&manifest.engine_path, "engine_cli", "physics2d")?;
    if let RustTestScope::IntegrationTarget(target) = scope {
        test_suite::check_rust_target(&root, target, native_host)?;
    }
    let build = ensure_current_native_build(&root)?;
    // Observe the complete declaration before Rust tests: neither source edits
    // nor a new selection may silently replace the suite midway through a run.
    let project = Project::open(&root)?;
    let suite = {
        let _guard = project.observation_guard()?;
        crate::regression_suite::observe(&root)?
    };
    let mut diagnostics = Vec::new();
    let rust_started = Instant::now();
    let mut arguments = vec!["test", "--locked", "-p", "game"];
    if native_host {
        // Select the wrapper too so the game tests see its runtime feature
        // union, including enabled physics features from the host.
        arguments.extend(["-p", "engine_project_native"]);
        if physics_selection::supports_feature(&manifest.engine_path, "engine_cli", "full-cli")? {
            arguments.extend(["--features", "engine_cli/full-cli"]);
        }
    }
    if let RustTestScope::IntegrationTarget(target) = scope {
        arguments.extend(["--test", target]);
    }
    let published = published_inputs(&root, &build);
    let bindings = cargo::FactoryEnvironment {
        simulation: build["identities"]["simulation"].as_str().unwrap(),
        authoring: build["identities"]["authoring"].as_str().unwrap(),
        sources: published.as_ref(),
    };
    let rust_tests = run_cargo(
        &root,
        &arguments,
        bindings,
        &mut diagnostics,
        selected_profile(&build),
        CargoPhase::RustTests,
    )
    .map_err(|mut error| {
        if let RustTestScope::IntegrationTarget(target) = scope {
            error.details["rust_target"] = json!(target);
        }
        error
    })?;
    let rust_seconds = rust_started.elapsed().as_secs_f64();
    if !matches!(scope, RustTestScope::WithScenarios) {
        // Rust test callbacks may edit sources or change the selected build.
        // This scope never substitutes a new suite for the original observation.
        let _guard = project.observation_guard()?;
        let current = observe_current_native_build(&root)?;
        let current_suite = crate::regression_suite::observe(&root)?;
        if current["build_id"] != build["build_id"] || current_suite.suite_id != suite.suite_id {
            return Err(CliError::new(
                "test_inputs_changed",
                "Build or declared suite changed during Rust tests",
                json!({}),
            ));
        }
        let mut report = json!({"passed":true,"scope":"rust_tests","scenario_tests":"not_run",
            "build_id":build["build_id"],"suite_id":suite.suite_id,"rust_tests":"passed",
            "rust_test_output":rust_tests.report.summary(),"diagnostics":diagnostics,
            "test_timings_seconds":{"rust":rust_seconds,"scenarios":0}});
        if let RustTestScope::IntegrationTarget(target) = scope {
            report["scope"] = json!("rust_target");
            report["rust_target"] = json!(target);
            report["rust_tests"] = json!("partial");
        }
        return Ok(report);
    }
    let scenario_started = Instant::now();
    let _scenarios_progress = PhaseProgress::start("scenarios");
    let mut args = json!({"build_id":build["build_id"], "suite_id":suite.suite_id});
    if options.compact {
        args["compact"] = json!(true);
    }
    // Read-only dispatch verifies the immutable selected executable and never
    // compiles. The worker prepares all authored sources before any callback.
    let result = match dispatch_read_only(&root, "test_scenarios", args.clone()) {
        Some(result) => result,
        None => test_suite::execute(&project, &args),
    };
    let mut result = match result {
        Ok(result) => result,
        Err(cause) => test_suite::failure(&args, cause),
    };
    if options.compact {
        test_suite::compact_worker_report(&mut result)?;
    }
    result["rust_tests"] = json!("passed");
    result["rust_test_output"] = json!(rust_tests.report.summary());
    result["test_timings_seconds"] =
        json!({"rust":rust_seconds,"scenarios":scenario_started.elapsed().as_secs_f64()});
    result["diagnostics"] = json!(diagnostics);
    Ok(result)
}
