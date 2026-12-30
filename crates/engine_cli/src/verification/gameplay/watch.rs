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

impl Cursor {
    fn poll(&mut self, project: &Project, plan: &Plan) -> Result<Option<Value>, CliError> {
        self.polls += 1;
        let prior = self
            .previous
            .iter()
            .filter_map(|(id, row)| {
                visual::verify_cached(project, row).ok()?;
                Some((id.clone(), row["dependency_digest"].as_str()?.to_string()))
            })
            .collect();
        let mut report = evaluate(project, Request::Check(plan.clone()), prior)?;
        let identity = json_digest(&(
            &report["suite_id"],
            &report["runtime"],
            &report["visual_policy_id"],
        ))?;
        // An idle poll should not clone or re-encode all retained witnesses.
        if report["executed"] == 0 && self.identity.as_ref() == Some(&identity) {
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

    fn next(&mut self, project: &Project, plan: &Plan) -> Option<Value> {
        match self.poll(project, plan) {
            Ok(report) => {
                self.last_error = None;
                report
            }
            Err(cause) => {
                // A transient edit or pending recovery invalidates every cached
                // result. Never leave the last green report as current.
                self.previous.clear();
                self.identity = None;
                let error = json!({"passed":false,"error":crate::regression_suite::bound_diagnostic(cause)});
                if self.last_error.as_ref() == Some(&error) {
                    return None;
                }
                self.last_error = Some(error.clone());
                Some(error)
            }
        }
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
