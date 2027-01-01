//! One opt-in monitor per open Project (shared by clones). It owns no source
//! locks between polls, and no timer, thread or worker outlives the session.
use super::*;
use crate::toolchain::operation_session::OperationSession;
use std::{
    io::Write,
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Watch {
    pub plan: Plan,
    pub interval_ms: u64,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            plan: Plan::default(),
            interval_ms: 1000,
        }
    }
}

impl Watch {
    pub(super) fn validate(&self) -> Result<(), CliError> {
        self.plan.validate()?;
        if !(100..=60_000).contains(&self.interval_ms) {
            return Err(invalid("Watch interval_ms must be between 100 and 60000"));
        }
        Ok(())
    }
}

#[derive(Default)]
struct Cursor {
    previous: BTreeMap<String, Value>,
    identity: Option<String>,
    last_error: Option<Value>,
    polls: u64,
    runs: u64,
}

// BatchSource also uses playtest_source_conflict for a manifest mismatch.
// Preserve a baseline only if we can confirm the observed scene changed to one
// that passes admission. A malformed write may be undone before the next poll.
fn scene_changed(
    project: &Project,
    cause: &CliError,
    dispatch: impl Fn(&str, Value) -> Result<Value, CliError>,
) -> Result<bool, CliError> {
    let (Some(path), Some(revision)) = (
        cause.details["path"].as_str(),
        cause.details["document_revision"].as_str(),
    ) else {
        return Ok(false);
    };
    if !engine_runtime::has_application()
        && toolchain::has_manifest(project.root())
        && !crate::scripted_runtime::is_scripted_project(project.root())
    {
        // The coordinator cannot admit custom components. The scoped doctor
        // checks the selected build on both sides of registry and asset
        // validation, without startup. Export prerequisites are unrelated.
        let report = dispatch("doctor", json!({"scenes":[path],"compact":true}))?;
        let observed = &report["observations"];
        if report["truncated"] != false
            || ["build", "scene_validation", "assets", "scenes"]
                .iter()
                .any(|stage| report["coverage"][*stage] != "passed")
            || observed["scenes"][path]
                .as_str()
                .is_none_or(|current| current == revision)
        {
            return Ok(false);
        }
        let factory = dispatch("build_identity", json!({}))?;
        let selected = toolchain::observe_current_native_build(project.root())?;
        return Ok(observed["build"]["build_id"] == selected["build_id"]
            && ["simulation", "authoring"].iter().all(|key| {
                factory[*key].is_string() && factory[*key] == selected["identities"][*key]
            }));
    }
    let (source, current) = crate::playtest::BatchSource::observe(project, Some(path))?;
    source.verify(project)?;
    Ok(current.document_revision != revision)
}

impl Cursor {
    fn next(&mut self, project: &Project, plan: &Plan) -> Option<Value> {
        self.next_with(project, |prior| {
            evaluate(project, Request::Check(plan.clone()), prior)
        })
    }

    fn next_with(
        &mut self,
        project: &Project,
        check: impl FnOnce(Prior) -> Result<Value, CliError>,
    ) -> Option<Value> {
        self.poll(project, check, |operation, args| {
            toolchain::dispatch_read_only(project.root(), operation, args)
                .ok_or_else(|| invalid("Missing selected application"))?
        })
    }

    fn poll(
        &mut self,
        project: &Project,
        check: impl FnOnce(Prior) -> Result<Value, CliError>,
        dispatch: impl Fn(&str, Value) -> Result<Value, CliError>,
    ) -> Option<Value> {
        self.polls += 1;
        let prior = self
            .previous
            .iter()
            .filter_map(|(id, row)| {
                visual::verify_cached(project, row).ok()?;
                Some((id.clone(), row["dependency_digest"].as_str()?.to_string()))
            })
            .collect();
        match check(prior).and_then(|report| self.commit(report)) {
            Ok(report) => {
                self.last_error = None;
                report
            }
            Err(cause) => {
                // Only the last committed rows can be offered to a fresh
                // evaluation. Its evidence and dependency checks still apply.
                if cause.code != "playtest_source_conflict"
                    || !scene_changed(project, &cause, dispatch).unwrap_or(false)
                {
                    self.previous.clear();
                    self.identity = None;
                }
                let error = json!({"passed":false,"error":crate::regression_suite::bound_diagnostic(cause)});
                if self.last_error.as_ref() == Some(&error) {
                    return None;
                }
                self.last_error = Some(error.clone());
                Some(error)
            }
        }
    }

    fn commit(&mut self, mut report: Value) -> Result<Option<Value>, CliError> {
        let identity = json_digest(&(
            &report["suite_id"],
            &report["runtime"],
            &report["visual_policy_id"],
        ))?;
        // An exact revert after an error must still replace the error event.
        if self.last_error.is_none()
            && report["executed"] == 0
            && self.identity.as_ref() == Some(&identity)
        {
            return Ok(None);
        }
        let mut current = BTreeMap::new();
        let mut bytes = 0;
        let rows = report["cases"]
            .as_array_mut()
            .ok_or_else(|| invalid("Missing watch cases"))?;
        for row in rows {
            let id = row["id"]
                .as_str()
                .ok_or_else(|| invalid("Missing watch case ID"))?
                .to_string();
            if row["status"] == "unchanged" {
                let prior = self
                    .previous
                    .get(&id)
                    .filter(|old| old["dependency_digest"] == row["dependency_digest"])
                    .ok_or_else(|| invalid("Watch result has no matching baseline"))?;
                row["result"] = prior["result"].clone();
            }
            if bytes + json_byte_len(row)? > MAX_REPORT - 128 * 1024 {
                row["result"] = json!({"passed":row["result"]["passed"],
                    "verdict":row["result"]["verdict"],"truncated":true});
            }
            bytes += json_byte_len(row)?;
            current.insert(id, row.clone());
        }
        check::summarize(&mut report);
        let report = bound_report(report)?;
        self.previous = current;
        self.identity = Some(identity);
        self.runs += 1;
        Ok(Some(report))
    }
}

#[derive(Default)]
pub(crate) struct WatchOwner(Mutex<Option<Running>>);

struct Running {
    cancel: mpsc::Sender<()>,
    state: Arc<Mutex<Value>>,
    worker: Option<JoinHandle<()>>,
}

impl Running {
    fn stop(&mut self) {
        let _ = self.cancel.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

fn locked<T>(lock: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    lock.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl WatchOwner {
    pub(super) fn start(&self, project: &Project, watch: Watch) -> Result<Value, CliError> {
        let mut slot = locked(&self.0);
        if slot.is_some() {
            return Err(CliError::new(
                "watch_active",
                "Stop this session's watch before starting another",
                json!({}),
            ));
        }
        let (cancel, rx) = mpsc::channel();
        let state = Arc::new(Mutex::new(json!({
            "running":true,"checking":true,"polls":0,"runs":0,"interval_ms":watch.interval_ms,
            "passed":null,"latest":null,
        })));
        let shared = state.clone();
        // A separate Project avoids retaining the owner through its own worker.
        let local = Project::open(project.root())?;
        let factory = engine_runtime::installed_application();
        let worker = thread::Builder::new()
            .name("kiln-watch".into())
            .spawn(move || {
                if let Some(factory) = factory
                    && let Err(reason) = engine_runtime::install_application(factory)
                {
                    *locked(&shared) = json!({"running":false,"passed":false,"error":reason});
                    return;
                }
                let mut cursor = Cursor::default();
                let session = OperationSession::new();
                loop {
                    {
                        let mut state = locked(&shared);
                        state["checking"] = json!(true);
                        state["passed"] = Value::Null;
                    }
                    let update = session.with_active(|| cursor.next(&local, &watch.plan));
                    {
                        let mut state = locked(&shared);
                        if let Some(report) = update {
                            state["latest"] = report;
                            state["last_update_poll"] = json!(cursor.polls);
                        }
                        state["checking"] = json!(false);
                        state["passed"] = state["latest"]["passed"].clone();
                        state["polls"] = json!(cursor.polls);
                        state["runs"] = json!(cursor.runs);
                    }
                    if !matches!(
                        rx.recv_timeout(Duration::from_millis(watch.interval_ms)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
            })
            .map_err(|err| CliError::io(project.root(), err))?;
        *slot = Some(Running {
            cancel,
            state,
            worker: Some(worker),
        });
        Ok(json!({"running":true,"interval_ms":watch.interval_ms,"scope":"session","passed":null}))
    }

    pub(super) fn status(&self) -> Result<Value, CliError> {
        let slot = locked(&self.0);
        let Some(running) = slot.as_ref() else {
            return Ok(json!({"running":false,"passed":null}));
        };
        let mut state = locked(&running.state).clone();
        if running.worker.as_ref().is_some_and(|w| w.is_finished()) && state["running"] == true {
            state = json!({"running":false,"passed":false,"error":"watch worker exited"});
        }
        Ok(state)
    }

    pub(super) fn stop(&self) -> Result<Value, CliError> {
        let mut slot = locked(&self.0);
        let Some(mut running) = slot.take() else {
            return Ok(json!({"running":false,"stopped":false}));
        };
        running.stop();
        let state = locked(&running.state);
        Ok(json!({"running":false,"stopped":true,"runs":state["runs"],"polls":state["polls"]}))
    }
}

/// The CLI itself owns the session and streams one JSON envelope per change.
/// MCP and HTTP keep the same cursor on their session's background thread.
pub(crate) fn foreground(
    project: &Project,
    watch: Watch,
    polls: Option<u32>,
) -> Result<Value, CliError> {
    watch.validate()?;
    if polls == Some(0) {
        return Err(invalid("Expected a positive --polls count"));
    }
    let mut cursor = Cursor::default();
    let session = OperationSession::new();
    let mut passed = false;
    loop {
        if let Some(report) = session.with_active(|| cursor.next(project, &watch.plan)) {
            passed = report["passed"] == true;
            let event = json!({"ok":true,"result":{"event":"verification","poll":cursor.polls,
                "run":cursor.runs,"passed":passed,"report":report}});
            let mut out = std::io::stdout().lock();
            writeln!(out, "{event}")
                .and_then(|_| out.flush())
                .map_err(|e| CliError::io(project.root(), e))?;
        }
        if polls.is_some_and(|n| cursor.polls >= u64::from(n)) {
            break;
        }
        thread::sleep(Duration::from_millis(watch.interval_ms));
    }
    Ok(json!({"event":"stopped","passed":passed,"runs":cursor.runs,"polls":cursor.polls}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> (tempfile::TempDir, Project, Plan) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("engine.toml"),
            r#"format_version = 1
name = "Watch"
runtime = "scripted"
entry_scene = "main.scene.json"
tests = ["main.json", "other.json"]
"#,
        )
        .unwrap();
        for (name, id) in [("main", 1), ("other", 2)] {
            let path = format!("{name}.scene.json");
            let scene = json!({"schema_version":1,"id":format!("baa00000-0000-4000-8000-00000000000{id}"),
                "label":name,"entities":{}});
            fs::write(root.join(&path), scene.to_string()).unwrap();
            let test = json!({"path":path,"ticks":2,
                "assertions":[{"path":"/scene/label","op":"eq","value":name}]});
            fs::write(root.join(format!("{name}.json")), test.to_string()).unwrap();
        }
        let project = Project::open(root).unwrap();
        (
            dir,
            project,
            Plan {
                probes: 0,
                ..Plan::default()
            },
        )
    }

    // Stage a real poll synchronously at the boundary where run() verifies
    // every observed source, including those of unchanged cases.
    fn edit_during_poll(
        cursor: &mut Cursor,
        project: &Project,
        plan: &Plan,
        edit: impl FnOnce(),
    ) -> Option<Value> {
        cursor.next_with(project, |prior| {
            let policy = visual::Policy::observe(project, &Request::Check(plan.clone()))?;
            let mut batch = Batch::observe(project, None, policy)?;
            let report = plan.clone().run(&mut batch, &prior)?;
            edit();
            batch.verify()?;
            bound_report(report)
        })
    }

    // Re-enter this test from a native-only fixture publication so the real
    // bridge can check current_exe, provenance and the registered identities.
    #[test]
    fn selected_worker_conflict_reuses_the_unaffected_case() {
        use engine_cli_core::{digest, file_digest};
        use engine_cli_toolchain::{
            BuildProfile, executable_name, identity, native_only_publication_identity, save_status,
        };
        let exe = std::env::current_exe().unwrap();
        let name = executable_name("engine_project");
        if exe.file_name().unwrap() == name.as_str() {
            let root = exe.ancestors().nth(4).unwrap();
            worker_polls(&Project::open(root).unwrap());
            return;
        }
        let (_dir, project, _) = fixture();
        let root = project.root();
        let manifest = root.join("engine.toml");
        let text = fs::read_to_string(&manifest).unwrap();
        fs::write(
            &manifest,
            text.replace(
                "runtime = \"scripted\"",
                "engine_path = \"sdk\"\ngame_crate = \"game\"",
            ),
        )
        .unwrap();
        fs::create_dir_all(root.join("sdk/web")).unwrap();
        fs::create_dir(root.join("game")).unwrap();
        let (_, manifest) = toolchain::manifest(root).unwrap();
        let inputs = identity::observe(root, &manifest, BuildProfile::Dev).unwrap();
        let bytes = serde_json::to_vec(&inputs).unwrap();
        let hash = file_digest(&exe).unwrap();
        let id =
            native_only_publication_identity(&inputs.source_hash, &digest(&bytes), &hash, false);
        let bundle = root.join(".engine/builds").join(&id);
        fs::create_dir_all(&bundle).unwrap();
        let native = bundle.join(name);
        fs::copy(exe, &native).unwrap();
        fs::write(bundle.join("inputs.json"), &bytes).unwrap();
        let provenance = json!({"format_version":2,"native_only":true,"build_id":id,
            "profile":"dev","source_hash":inputs.source_hash,"identities":inputs.identities,
            "input_hash":digest(&bytes),"payloads":{"native":hash}});
        fs::write(bundle.join("provenance.json"), provenance.to_string()).unwrap();
        save_status(
            root,
            &json!({"status":"ready","native_only":true,"profile":"dev",
            "build_id":id,"source_hash":inputs.source_hash,"identities":inputs.identities,
            "native":native,"provenance":provenance}),
        )
        .unwrap();
        let (_, module) = module_path!().split_once("::").unwrap();
        let test = format!("{module}::selected_worker_conflict_reuses_the_unaffected_case");
        let output = std::process::Command::new(native)
            .args(["--exact", &test, "--nocapture", "--color=never"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn worker_polls(project: &Project) {
        static IDS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        static EDIT: Mutex<Option<(std::path::PathBuf, String)>> = Mutex::new(None);
        fn game() -> Result<engine_core::EngineBuilder, String> {
            let mut builder = engine_core::EngineBuilder::new();
            let ids = IDS.get().unwrap();
            builder.set_application_identity(ids["simulation"].as_str().unwrap())?;
            builder.set_authoring_identity(ids["authoring"].as_str().unwrap())?;
            builder.add_checked_system(
                engine_core::SystemDescriptor::new("fixture.edit"),
                |_, _| {
                    if let Some((path, content)) = locked(&EDIT).take() {
                        fs::write(path, content).unwrap();
                    }
                    Ok(())
                },
            )?;
            Ok(builder)
        }
        let root = project.root();
        let build = toolchain::observe_current_native_build(root).unwrap();
        IDS.set(build["identities"].clone()).unwrap();
        let plan = Plan {
            probes: 0,
            ..Default::default()
        };
        let scene = root.join("main.scene.json");
        let original = fs::read_to_string(&scene).unwrap();
        // Only the worker thread has the factory. Use the real operation
        // bridge for both evaluation and re-admission, bypassing pipe I/O.
        let dispatch = |operation: &str, args: Value| {
            thread::scope(|s| {
                s.spawn(|| {
                    engine_runtime::install_application(game).unwrap();
                    toolchain::execute_bridge_bytes(
                        root,
                        operation,
                        &serde_json::to_vec(&args).unwrap(),
                    )
                })
                .join()
                .unwrap()
            })
        };
        let check = |prior| {
            dispatch(
                "gameplay_loop",
                wire_value(&Evaluation {
                    request: Request::Check(plan.clone()),
                    prior,
                })
                .unwrap(),
            )
        };
        assert!(!engine_runtime::has_application());
        let mut cursor = Cursor::default();
        let initial = cursor.poll(project, check, dispatch).unwrap();
        assert_eq!(initial["executed"], 2, "{initial}");
        // Force a real tick, then edit its already admitted scene in that tick.
        let speculative = format!("{original}\n");
        fs::write(&scene, &speculative).unwrap();
        *locked(&EDIT) = Some((scene.clone(), format!("{original}\n\n")));
        let error = cursor.poll(project, check, dispatch).unwrap();
        assert_eq!(
            error["error"]["code"], "playtest_source_conflict",
            "{error}"
        );
        assert_eq!(error["passed"], false);
        assert!(error.get("cases").is_none());
        assert_eq!((cursor.polls, cursor.runs), (2, 1));
        // Returning to the rejected input must still execute it.
        fs::write(&scene, &speculative).unwrap();
        let next = cursor.poll(project, check, dispatch).unwrap();
        assert_eq!(next["executed"], 1, "{next}");
        assert_eq!(next["cases"][0]["status"], "executed");
        assert_eq!(next["cases"][1]["status"], "unchanged");
        assert_eq!(next["cases"][1]["result"], initial["cases"][1]["result"]);

        // An exact revert still needs a successful event to replace the error.
        fs::write(&scene, &original).unwrap();
        *locked(&EDIT) = Some((scene.clone(), speculative.clone()));
        assert_eq!(
            cursor.poll(project, check, dispatch).unwrap()["passed"],
            false
        );
        let recovered = cursor.poll(project, check, dispatch).unwrap();
        assert_eq!(recovered["executed"], 0);
        assert_eq!(recovered["passed"], true);
        assert!(cursor.poll(project, check, dispatch).is_none());

        // Failed registry admission and an unbound identity probe both
        // invalidate the committed baseline, even after restoring the bytes.
        fs::write(&scene, &original).unwrap();
        *locked(&EDIT) = Some((scene.clone(), "{".into()));
        let error = cursor.poll(project, check, dispatch).unwrap();
        assert_eq!(error["error"]["code"], "playtest_source_conflict");
        fs::write(&scene, &original).unwrap();
        assert_eq!(
            cursor.poll(project, check, dispatch).unwrap()["executed"],
            2
        );
        fs::write(&scene, speculative).unwrap();
        *locked(&EDIT) = Some((scene, original));
        let unbound = |op: &str, args| match op {
            "build_identity" => toolchain::execute_bridge_bytes(root, op, b"{}"),
            _ => dispatch(op, args),
        };
        let error = cursor.poll(project, check, unbound).unwrap();
        assert_eq!(error["error"]["code"], "playtest_source_conflict");
        assert_eq!(
            cursor.poll(project, check, dispatch).unwrap()["executed"],
            2
        );
    }

    #[test]
    fn scene_conflict_reuses_only_committed_results() {
        let (dir, project, plan) = fixture();
        let mut cursor = Cursor::default();
        let initial = cursor.next(&project, &plan).unwrap();
        assert_eq!(initial["passed"], true);
        assert_eq!(initial["executed"], 2);
        let path = dir.path().join("main.scene.json");
        let original = fs::read_to_string(&path).unwrap();
        let broken = original.replace("main", "broken");
        let error = edit_during_poll(&mut cursor, &project, &plan, || {
            fs::write(&path, &broken).unwrap();
        })
        .unwrap();
        assert_eq!(error["error"]["code"], "playtest_source_conflict");
        assert_eq!(error["passed"], false);
        assert!(error.get("cases").is_none());
        assert_eq!((cursor.polls, cursor.runs), (2, 1));
        let failed = cursor.next(&project, &plan).unwrap();
        assert_eq!(failed["executed"], 1);
        assert_eq!(failed["passed"], false);
        assert_eq!(failed["cases"][1]["status"], "unchanged");
        assert_eq!(failed["cases"][1]["result"], initial["cases"][1]["result"]);

        // The speculative fix must not replace the committed failure when
        // another scene changes before the batch can be verified.
        fs::write(&path, &original).unwrap();
        let other = dir.path().join("other.scene.json");
        let source = fs::read_to_string(&other).unwrap();
        let error = edit_during_poll(&mut cursor, &project, &plan, || {
            fs::write(&other, format!("{source}\n")).unwrap();
        })
        .unwrap();
        assert_eq!(error["error"]["code"], "playtest_source_conflict");
        fs::write(&path, &broken).unwrap();
        let next = cursor.next(&project, &plan).unwrap();
        assert_eq!(next["executed"], 1);
        assert_eq!(next["passed"], false);
        assert_eq!(next["cases"][0]["status"], "unchanged");
        assert_eq!(next["cases"][0]["result"], failed["cases"][0]["result"]);
    }

    #[test]
    fn reverted_conflict_publishes_recovery_once_but_suite_conflict_forces_full_run() {
        let (dir, project, plan) = fixture();
        let mut cursor = Cursor::default();
        let initial = cursor.next(&project, &plan).unwrap();
        let scene = dir.path().join("main.scene.json");
        let original = fs::read_to_string(&scene).unwrap();
        let edit = || fs::write(&scene, format!("{original}\n")).unwrap();
        let error = edit_during_poll(&mut cursor, &project, &plan, edit).unwrap();
        assert_eq!(error["error"]["code"], "playtest_source_conflict");
        fs::write(&scene, &original).unwrap();
        assert!(edit_during_poll(&mut cursor, &project, &plan, edit).is_none());
        fs::write(&scene, &original).unwrap();
        let recovered = cursor.next(&project, &plan).unwrap();
        assert_eq!(recovered["executed"], 0);
        assert_eq!(recovered["unchanged"], 2);
        assert_eq!(recovered["passed"], true);
        assert_eq!(recovered["summary"], initial["summary"]);
        assert!(cursor.next(&project, &plan).is_none());
        assert_eq!((cursor.polls, cursor.runs), (5, 2));

        let test = dir.path().join("main.json");
        let source = fs::read_to_string(&test).unwrap();
        let error = edit_during_poll(&mut cursor, &project, &plan, || {
            fs::write(&test, format!("{source}\n")).unwrap();
        })
        .unwrap();
        assert_eq!(error["error"]["code"], "test_suite_conflict");
        fs::write(&test, source).unwrap();
        assert_eq!(cursor.next(&project, &plan).unwrap()["executed"], 2);
    }

    #[test]
    fn malformed_edit_conflict_invalidates_every_case() {
        let (dir, project, plan) = fixture();
        let mut cursor = Cursor::default();
        assert_eq!(cursor.next(&project, &plan).unwrap()["executed"], 2);
        let scene = dir.path().join("other.scene.json");
        let original = fs::read_to_string(&scene).unwrap();
        let error = edit_during_poll(&mut cursor, &project, &plan, || {
            fs::write(&scene, "{").unwrap();
        })
        .unwrap();
        assert_eq!(error["error"]["code"], "playtest_source_conflict");
        // Restored before the next poll, so no parse error is ever observed.
        fs::write(&scene, original).unwrap();
        assert_eq!(cursor.next(&project, &plan).unwrap()["executed"], 2);
    }

    #[test]
    fn manifest_only_source_conflict_invalidates_every_case() {
        let (dir, project, plan) = fixture();
        let mut cursor = Cursor::default();
        assert_eq!(cursor.next(&project, &plan).unwrap()["executed"], 2);
        let manifest = dir.path().join("engine.toml");
        let original = fs::read_to_string(&manifest).unwrap();
        let error = cursor
            .next_with(&project, |prior| {
                let policy = visual::Policy::observe(&project, &Request::Check(plan.clone()))?;
                let mut batch = Batch::observe(&project, None, policy)?;
                // Only the per-scene guards observe the temporary manifest.
                fs::write(&manifest, format!("{original}\n")).unwrap();
                let report = plan.clone().run(&mut batch, &prior)?;
                fs::write(&manifest, original).unwrap();
                batch.verify()?;
                bound_report(report)
            })
            .unwrap();
        assert_eq!(error["error"]["code"], "playtest_source_conflict");
        assert_eq!(error["passed"], false);
        assert_eq!(cursor.next(&project, &plan).unwrap()["executed"], 2);
    }
}
