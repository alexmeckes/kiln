//! Durable, isolated experiments shared by CLI, HTTP and MCP.
//!
//! Sessions advance only by explicit bounded steps. A controller token plus
//! generation/tick guards prevents accidental competing writers. Each request's
//! receipt and its resulting state are published in one atomic replacement.
pub use engine_cli_sim::debug::{error, process, query, schema, types, valid_uuid};

pub mod worker {
    use crate::{
        CliError,
        debug::types::{PinnedWorld, WorkerRequest, WorkerResult, WorldSource},
        wire_value,
    };
    pub use engine_cli_sim::debug::worker::{
        read_parent_watched_frame, read_parent_watched_input, run_with_pin_world,
    };
    use serde_json::Value;

    fn pin_world(source: &WorldSource) -> Result<PinnedWorld, CliError> {
        let project = crate::project::Project::open(&source.project)?;
        let mut resolved = project.observe_world(&source.path)?;
        project.hydrate_world_rigs(&mut resolved.bundle)?;
        Ok(PinnedWorld {
            world: resolved.bundle,
            document_revision: resolved.root.document_revision,
            scene_revisions: wire_value(&resolved.observations)?,
        })
    }

    pub fn run(request: WorkerRequest) -> Result<WorkerResult, CliError> {
        engine_cli_sim::debug::worker::run_with_pin_world(request, &pin_world)
    }

    pub fn run_stdio() -> Result<Value, CliError> {
        engine_cli_sim::debug::worker::run_stdio_with_pin_world(&pin_world)
    }

    pub fn run_stdio_with_parent_watch() -> Result<Value, CliError> {
        run_stdio_with_parent_watch_and_application(None)
    }

    pub(crate) fn run_stdio_with_parent_watch_and_application(
        factory: Option<engine_runtime::ApplicationFactory>,
    ) -> Result<Value, CliError> {
        engine_cli_sim::debug::worker::run_stdio_with_parent_watch_and_pin_world(
            factory, &pin_world,
        )
    }
}

use crate::{
    CliError,
    project::Project,
    store::{atomic_write_json_bounded, atomic_write_new, digest, file_digest, read_bounded},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{BufReader, Read},
    path::{Path, PathBuf},
};
use types::*;
fn lock(directory: &Path) -> Result<File, CliError> {
    fs::create_dir_all(directory).map_err(|e| CliError::io(directory, e))?;
    let path = directory.join("coordinator.lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|e| CliError::io(&path, e))?;
    fs2::FileExt::lock_exclusive(&file).map_err(|e| CliError::io(&path, e))?;
    Ok(file)
}
fn read_session(path: &Path) -> Result<Session, CliError> {
    serde_json::from_slice(&read_bounded(path, MAX_SESSION_BYTES)?)
        .map_err(crate::serialization_error)
}
fn read_session_summary(path: &Path) -> Result<SessionSummaryRecord, CliError> {
    struct BoundedReader {
        inner: File,
        read: u64,
        limit: u64,
        exceeded: bool,
    }
    impl Read for BoundedReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read = self.read.saturating_add(n as u64);
            if self.read > self.limit {
                self.exceeded = true;
                return Err(std::io::Error::other("File exceeds the allowed byte limit"));
            }
            Ok(n)
        }
    }

    let file = File::open(path).map_err(|e| CliError::io(path, e))?;
    if file.metadata().map_err(|e| CliError::io(path, e))?.len() > MAX_SESSION_BYTES {
        return Err(CliError::new(
            "size_limit",
            "File exceeds the allowed byte limit",
            json!({ "path": path, "maximum": MAX_SESSION_BYTES }),
        ));
    }
    let mut reader = BufReader::with_capacity(
        64 * 1024,
        BoundedReader {
            inner: file,
            read: 0,
            limit: MAX_SESSION_BYTES,
            exceeded: false,
        },
    );
    match serde_json::from_reader(&mut reader) {
        Ok(record) => Ok(record),
        Err(error) => {
            if reader.get_ref().exceeded {
                Err(CliError::new(
                    "size_limit",
                    "File exceeds the allowed byte limit",
                    json!({ "path": path, "maximum": MAX_SESSION_BYTES }),
                ))
            } else if error.is_io() {
                Err(CliError::io(path, std::io::Error::other(error.to_string())))
            } else {
                Err(crate::serialization_error(error))
            }
        }
    }
}
fn save_session(path: &Path, session: &Session) -> Result<(), CliError> {
    atomic_write_json_bounded(path, session, MAX_SESSION_BYTES, || {
        error(
            "debug_storage_limit",
            "Session exceeds 128 MiB; start a smaller experiment",
        )
    })
}
fn worker_request(session: &Session) -> WorkerRequest {
    WorkerRequest {
        pin_world: None,
        mode: session.mode,
        world: session.world.clone(),
        session_save: session.session_save.clone(),
        scene: session.scene.clone(),
        seed: session.seed,
        checkpoint: Some(session.checkpoint.clone()),
        actions: vec![],
        device_inputs: None,
        ticks: 0,
        assertions: vec![],
        watch: vec![],
        system_watch: None,
        replay_hashes: None,
        baseline_hash: None,
        explain: None,
    }
}
pub fn execute(project: &Project, request: DebugRequest) -> Result<Value, CliError> {
    let base = project.root().join(".engine/debug");
    if let Some(id) = request.session_id() {
        valid_uuid(id)?;
    }
    let lock_dir = match &request {
        DebugRequest::Start { .. } | DebugRequest::List => base.clone(),
        _ => base.join("locks").join(request.session_id().unwrap()),
    };
    let _lock = lock(&lock_dir)?;
    let sessions = base.join("sessions");
    fs::create_dir_all(&sessions).map_err(|e| CliError::io(&sessions, e))?;
    if let DebugRequest::List = request {
        let mut results = Vec::new();
        for file in fs::read_dir(&sessions).map_err(|e| CliError::io(&sessions, e))? {
            let path = file.map_err(|e| CliError::io(&sessions, e))?.path();
            if path.extension().is_some_and(|e| e == "json") {
                results.push(read_session_summary(&path)?.summary());
            }
        }
        results.sort_by_key(|s| {
            s["identity"]["session_id"]
                .as_str()
                .unwrap_or("")
                .to_owned()
        });
        return query::bounded(json!({"sessions":results,"limits":schema::limits()}));
    }
    let id = request.session_id().unwrap();
    valid_uuid(id)?;
    let path = sessions.join(format!("{id}.json"));
    let request_digest = engine_core::canonical_hash(&request).map_err(crate::runtime_error)?;
    if let DebugRequest::Start {
        request_id,
        mode,
        path: scene_path,
        seed,
        timeout_ms,
    } = &request
    {
        if path.exists() {
            let session = read_session(&path)?;
            if session.start_digest != request_digest {
                return Err(error(
                    "request_id_conflict",
                    "Start request ID was used with another payload",
                ));
            }
            return Ok(session.start_result);
        }
        if fs::read_dir(&sessions)
            .map_err(|e| CliError::io(&sessions, e))?
            .count()
            >= 32
        {
            return Err(error(
                "debug_session_limit",
                "Project retains at most 32 debug sessions; archive old .engine/debug/sessions files before creating more",
            ));
        }
        let mut session = start(
            project,
            request_id,
            scene_path,
            *mode,
            *seed,
            *timeout_ms,
            request_digest,
        )?;
        let mut result = session.summary();
        result["control_token"] = json!(session.token);
        result["semantics"] = json!(
            "Paused between explicit steps; controller token and generation/tick guards required. Builds and authored edits never alter this experiment."
        );
        session.start_result = result.clone();
        save_session(&path, &session)?;
        return query::bounded(result);
    }
    let mut session = read_session(&path)?;
    if let Some(control) = request.control() {
        valid_uuid(&control.request_id)?;
        if control.token != session.token {
            return Err(error(
                "debug_controller",
                "Controller token does not own this session",
            ));
        }
        if let Some(receipt) = session.receipts.get(&control.request_id) {
            if receipt.digest != request_digest {
                return Err(error(
                    "request_id_conflict",
                    "Mutation request ID was used with another payload",
                ));
            }
            return Ok(receipt.result.clone());
        }
        if control.generation != session.generation || control.expected_tick != session.tick() {
            return Err(CliError::new(
                "stale_control",
                "Control generation or expected tick changed",
                session.identity(),
            ));
        }
        if session.status == "stopped" {
            return Err(error(
                "debug_stopped",
                "Session is stopped; its evidence remains readable",
            ));
        }
        if session.receipts.len() >= MAX_RECEIPTS {
            return Err(error(
                "debug_receipt_limit",
                "Session has256 retained mutations; start a fresh session",
            ));
        }
    }
    let result = match &request {
        DebugRequest::Status { .. } => session.summary(),
        DebugRequest::Query {
            generation,
            tick,
            after,
            limit,
            components,
            paths,
            ..
        } => query::query(
            &session,
            *generation,
            *tick,
            after,
            *limit,
            components,
            paths,
        )?,
        DebugRequest::Read {
            generation,
            tick,
            paths,
            ..
        } => query::read(&session, *generation, *tick, paths)?,
        DebugRequest::Trace {
            generation,
            after_tick,
            limit,
            ..
        } => {
            if *generation != session.generation {
                return Err(error("stale_observation", "Trace generation changed"));
            }
            if !(1..=100).contains(limit) {
                return Err(error("invalid_projection", "Trace page limit must be1–100"));
            }
            query::trace_page(&session, *after_tick, *limit)?
        }
        DebugRequest::Step {
            ticks,
            actions,
            assertions,
            watch,
            system_watch,
            timeout_ms,
            control,
        } => {
            if session.status == "faulted" {
                return Err(error(
                    "debug_faulted",
                    "Restore a checkpoint or start another experiment before stepping",
                ));
            }
            if *ticks == 0
                || *ticks as usize + session.actions.len() > MAX_TICKS
                || actions.len() > *ticks as usize
            {
                return Err(error(
                    "debug_limit",
                    "Step requires1–10000 ticks, at most10000 total, and no excess actions",
                ));
            }
            if !assertions.is_empty() {
                crate::scenario::validate_assertions(assertions)?;
            }
            query::validate_paths(watch)?;
            if let Some(config) = system_watch {
                let catalog = session.system_watch_catalog.as_ref().ok_or_else(|| error(
                    "system_watch_unavailable",
                    "This historical experiment has no pinned watch catalog; start a new experiment with a current executable to opt in",
                ))?;
                catalog
                    .validate(config)
                    .map_err(|message| error("invalid_system_watch", message))?;
            }
            for action in actions {
                action.validate().map_err(crate::runtime_error)?;
            }
            let mut work = worker_request(&session);
            if !(100..=10000).contains(timeout_ms) {
                return Err(error(
                    "invalid_timeout",
                    "Timeout must be100–10000 milliseconds",
                ));
            }
            session.last_attempt = Some(json!({
                "start_tick": session.tick(),
                "ticks": ticks,
                "actions": actions,
                "assertions": assertions,
                "watch": watch,
                "system_watch": system_watch,
                "timeout_ms": timeout_ms
            }));
            work.ticks = *ticks;
            work.actions = actions.clone();
            work.assertions = assertions.clone();
            work.watch = watch.clone();
            work.system_watch = system_watch.clone();
            // Admit a recoverable attempt before executing any game callback.
            // A crash or oversized final state leaves this last-good fault receipt;
            // an identical retry must never execute the admitted attempt again.
            session.status = "faulted".into();
            session.last_failure = Some(json!({
                "kind": "debug_interrupted",
                "message": "Worker result was not committed. Execution may have started; restore a checkpoint for a new experiment step.",
                "attempted_tick": session.tick(),
                "last_good_tick": session.tick()
            }));
            let mut admitted = session.summary();
            admitted["passed"] = json!(false);
            session.receipts.insert(
                control.request_id.clone(),
                Receipt {
                    digest: request_digest.clone(),
                    result: admitted,
                },
            );
            save_session(&path, &session)?;
            session.status = "paused".into();
            session.last_failure = None;
            match process::invoke(
                &session.executable,
                &session.executable_hash,
                &work,
                *timeout_ms,
            ) {
                Ok(output) => {
                    session.actions.extend(
                        (0..output.advanced).map(|i| actions.get(i).cloned().unwrap_or_default()),
                    );
                    session.hashes.extend(output.hashes);
                    session.checkpoint = output.checkpoint;
                    session.session_save = output.session_save;
                    session.snapshot = output.snapshot;
                    session.trace_dropped +=
                        output.advanced.saturating_sub(output.trace.len()) as u64;
                    session.trace.extend(output.trace);
                    while session.trace.len() > MAX_TRACE_TICKS {
                        session.trace.remove(0);
                        session.trace_dropped += 1;
                    }
                    session.last_failure = output.failure;
                    if session
                        .last_failure
                        .as_ref()
                        .is_some_and(|f| f["kind"] == "runtime_fault")
                    {
                        session.status = "faulted".into();
                    }
                }
                Err(e) => {
                    session.status = "faulted".into();
                    session.last_failure = Some(json!({
                        "kind": e.code,
                        "message": e.message,
                        "details": e.details,
                        "attempted_tick": session.tick(),
                        "last_good_tick": session.tick()
                    }));
                }
            }
            let mut result = session.summary();
            result["passed"] = json!(session.last_failure.is_none());
            result
        }
        DebugRequest::Checkpoint { name, .. } => {
            if name.is_empty() || name.len() > 64 || name.chars().any(char::is_control) {
                return Err(error(
                    "invalid_checkpoint_name",
                    "Checkpoint names require1–64 printable bytes",
                ));
            }
            if session.points.len() >= 8 || session.points.contains_key(name) {
                return Err(error(
                    "debug_checkpoint_limit",
                    "Keep at most8 uniquely named checkpoints per session",
                ));
            }
            session.points.insert(
                name.clone(),
                SavedPoint {
                    checkpoint: session.checkpoint.clone(),
                    session_save: session.session_save.clone(),
                    snapshot: session.snapshot.clone(),
                    actions: session.actions.clone(),
                    hashes: session.hashes.clone(),
                },
            );
            session.summary()
        }
        DebugRequest::Restore { name, .. } => {
            let saved =
                session.points.get(name).cloned().ok_or_else(|| {
                    error("checkpoint_not_found", "Named checkpoint does not exist")
                })?;
            session.generation += 1;
            session.checkpoint = saved.checkpoint;
            session.session_save = saved.session_save;
            session.snapshot = saved.snapshot;
            session.actions = saved.actions;
            session.hashes = saved.hashes;
            session.trace.clear();
            session.trace_dropped = 0;
            session.last_failure = None;
            session.last_attempt = None;
            session.status = "paused".into();
            session.summary()
        }
        DebugRequest::Replay { timeout_ms, .. } => {
            let mut work = worker_request(&session);
            work.checkpoint = None;
            work.session_save = None;
            work.ticks = session.actions.len() as u32;
            work.actions = session.actions.clone();
            work.replay_hashes = Some(session.hashes.clone());
            work.baseline_hash = session.points["initial"].snapshot["state_hash"]
                .as_str()
                .map(str::to_owned);
            let output = process::invoke(
                &session.executable,
                &session.executable_hash,
                &work,
                *timeout_ms,
            )?;
            json!({
                "identity": session.identity(),
                "replay": output.replay,
                "failure": output.failure,
                "passed": output.failure.is_none() && output.replay.as_ref().is_some_and(|r|r["matched"]==true)
            })
        }
        DebugRequest::Explain {
            tick,
            pointer,
            lookback,
            depth,
            timeout_ms,
            ..
        } => {
            crate::why::validate_explain_params(pointer, *lookback, *depth)?;
            if !(100..=10000).contains(timeout_ms) {
                return Err(error(
                    "invalid_timeout",
                    "Timeout must be 100–10000 milliseconds",
                ));
            }
            let target_tick = tick.unwrap_or_else(|| session.tick());
            if target_tick > session.tick() {
                return Err(error(
                    "debug_limit",
                    format!(
                        "Explain tick {target_tick} exceeds current session tick {}",
                        session.tick()
                    ),
                ));
            }
            let mut work = worker_request(&session);
            work.checkpoint = None;
            work.session_save = None;
            work.ticks = 0;
            work.actions = session.actions.clone();
            work.explain = Some(crate::why::ExplainWorkerRequest {
                playtest: None,
                tick: target_tick,
                pointer: pointer.clone(),
                lookback: *lookback,
                depth: *depth,
            });
            let output = process::invoke(
                &session.executable,
                &session.executable_hash,
                &work,
                *timeout_ms,
            )?;
            let mut report = output.explain.ok_or_else(|| {
                error(
                    "debug_worker_protocol",
                    "Worker omitted causal explanation payload",
                )
            })?;
            report["identity"] = session.identity();
            report
        }
        DebugRequest::Bundle { .. } => write_bundle(project, &session)?,
        DebugRequest::Stop { .. } => {
            session.status = "stopped".into();
            session.summary()
        }
        DebugRequest::Start { .. } | DebugRequest::List => unreachable!(),
    };
    let result = query::bounded(result)?;
    if let Some(control) = request.control() {
        session.receipts.insert(
            control.request_id.clone(),
            Receipt {
                digest: request_digest,
                result: result.clone(),
            },
        );
        save_session(&path, &session)?;
    }
    Ok(result)
}
fn start(
    project: &Project,
    id: &str,
    relative: &str,
    mode: DebugMode,
    seed: u64,
    timeout_ms: u64,
    start_digest: String,
) -> Result<Session, CliError> {
    if seed > u32::MAX as u64 {
        return Err(error("invalid_seed", "Seed must fit in unsigned32 bits"));
    }
    // Ordinary scene pinning is a neutral JSON read; campaign validation uses
    // the selected application in the deadline-supervised worker below.
    let (mut scene, mut document_revision, mut world, mut scene_revisions) =
        if mode == DebugMode::Session {
            (Value::Null, String::new(), None, Value::Null)
        } else {
            let _guard = project.observation_guard()?;
            let bytes = read_bounded(
                &project.scene_path(relative)?,
                crate::store::MAX_DOCUMENT_BYTES,
            )?;
            let scene = match serde_json::from_slice::<engine_model::Scene>(&bytes) {
                Ok(mut parsed) => {
                    project.hydrate_scene_rigs(&mut parsed)?;
                    crate::wire_value(&parsed)?
                }
                Err(_) => serde_json::from_slice(&bytes).map_err(crate::serialization_error)?,
            };
            (scene, digest(&bytes), None, Value::Null)
        };
    let (executable, build_id, web_root, executable_hash) = if crate::toolchain::has_manifest(
        project.root(),
    ) {
        let build = crate::toolchain::observe_current_build(project.root()).map_err(|cause| {
            if cause.code == "build_not_fresh" {
                error("debug_build_required", "Build the current game first; experiments pin one coherent published application")
            } else { cause }
        })?;
        let executable = PathBuf::from(build["native"].as_str().unwrap());
        let hash = file_digest(&executable)?;
        (
            executable,
            build["build_id"].as_str().unwrap().to_string(),
            Some(PathBuf::from(build["web"].as_str().unwrap())),
            hash,
        )
    } else {
        let executable =
            std::env::current_exe().map_err(|e| error("debug_executable", e.to_string()))?;
        let hash = file_digest(&executable)?;
        let directory = project.root().join(".engine/debug/bin");
        fs::create_dir_all(&directory).map_err(|e| CliError::io(&directory, e))?;
        let pinned = directory.join(&hash);
        if !pinned.exists() {
            // A failed copy must never leave a partial worker under the final hash.
            let temporary = tempfile::NamedTempFile::new_in(&directory)
                .map_err(|e| CliError::io(&directory, e))?
                .into_temp_path();
            fs::copy(&executable, &temporary).map_err(|e| CliError::io(&pinned, e))?;
            temporary
                .persist_noclobber(&pinned)
                .map_err(|e| CliError::io(&pinned, e.error))?;
        }
        // Bundled legacy projects have no coherent published browser build. A native
        // experiment works, but capture requires an independent application's build.
        // invoke verifies the pin against the original executable before launch.
        (pinned, hash.clone(), None, hash)
    };
    let request = WorkerRequest {
        pin_world: (mode == DebugMode::Session).then(|| WorldSource {
            project: project.root().to_owned(),
            path: relative.into(),
        }),
        mode,
        world: world.clone(),
        session_save: None,
        scene: scene.clone(),
        seed,
        checkpoint: None,
        actions: vec![],
        device_inputs: None,
        ticks: 0,
        assertions: vec![],
        watch: vec![],
        system_watch: None,
        replay_hashes: None,
        baseline_hash: None,
        explain: None,
    };
    let mut initial = process::invoke(&executable, &executable_hash, &request, timeout_ms)?;
    if mode == DebugMode::Session {
        let pinned = initial.pinned_world.take().ok_or_else(|| {
            error(
                "debug_worker_protocol",
                "Worker omitted pinned campaign inputs",
            )
        })?;
        scene = crate::wire_value(&pinned.world.scenes[&pinned.world.root_scene])?;
        document_revision = pinned.document_revision;
        scene_revisions = pinned.scene_revisions;
        world = Some(pinned.world);
    }
    let point = SavedPoint {
        checkpoint: initial.checkpoint.clone(),
        session_save: initial.session_save.clone(),
        snapshot: initial.snapshot.clone(),
        actions: vec![],
        hashes: vec![],
    };
    Ok(Session {
        id: id.into(),
        mode,
        world,
        session_save: initial.session_save,
        scene_revisions,
        start_digest,
        token: uuid::Uuid::new_v4().to_string(),
        generation: 0,
        status: "paused".into(),
        path: relative.into(),
        seed,
        document_revision,
        scene,
        executable,
        executable_hash,
        build_id,
        application_identity: initial.application_identity,
        web_root,
        checkpoint: initial.checkpoint,
        snapshot: initial.snapshot,
        actions: vec![],
        hashes: vec![],
        trace: vec![],
        trace_dropped: 0,
        system_watch_catalog: initial.system_watch_catalog,
        points: BTreeMap::from([("initial".into(), point)]),
        receipts: BTreeMap::new(),
        last_failure: None,
        last_attempt: None,
        start_result: Value::Null,
    })
}
fn write_bundle(project: &Project, session: &Session) -> Result<Value, CliError> {
    let bundle = json!({
        "format": "engine-debug-bundle",
        "version": if session.mode == DebugMode::Session { 2 } else { 1 },
        "mode": session.mode,
        "world": session.world,
        "session_save": session.session_save,
        "snapshot": session.snapshot,
        "scene_revisions": session.scene_revisions,
        "identity": session.identity(),
        "project_root": project.root(),
        "web_root": session.web_root,
        "scene": session.scene,
        "checkpoint": session.checkpoint,
        "seed": session.seed,
        "actions": session.actions,
        "tick_hashes": session.hashes,
        "trace": session.trace,
        "trace_dropped": session.trace_dropped,
        "failure": session.last_failure,
        "last_attempt": session.last_attempt,
        "capture_status": "not_captured",
        "reproduction": {
            "executable": session.executable,
            "sha256": session.executable_hash
        }
    });
    let bytes = serde_json::to_vec(&bundle).map_err(crate::serialization_error)?;
    if bytes.len() as u64 > MAX_SESSION_BYTES {
        return Err(error(
            "debug_storage_limit",
            "Debug bundle exceeds 128 MiB; start a smaller experiment",
        ));
    }
    let hash = digest(&bytes);
    let directory = project.root().join(".engine/debug/bundles");
    fs::create_dir_all(&directory).map_err(|e| CliError::io(&directory, e))?;
    let path = directory.join(format!("{hash}.json"));
    if !path.exists() {
        atomic_write_new(&path, &bytes)?;
    }
    Ok(json!({
        "identity": session.identity(),
        "artifact": path,
        "sha256": hash,
        "bytes": bytes.len(),
        "capture_status": "not_captured"
    }))
}

/// Explicit large artifact transfer for Studio's matching-build browser preview.
/// This does not change the session or transfer its controller token.
pub fn browser_frame(project: &Project, id: &str) -> Result<Value, CliError> {
    valid_uuid(id)?;
    let base = project.root().join(".engine/debug");
    let _lock = lock(&base.join("locks").join(id))?;
    let session = read_session(&base.join("sessions").join(format!("{id}.json")))?;
    Ok(json!({
        "mode": session.mode,
        "world": session.world,
        "session_save": session.session_save,
        "snapshot": session.snapshot,
        "scene_revisions": session.scene_revisions,
        "identity": session.identity(),
        "scene": session.scene,
        "checkpoint": session.checkpoint,
        "seed": session.seed
    }))
}
