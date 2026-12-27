//! Process supervision is outside game callbacks, so a tight loop cannot defeat the deadline.
use super::{error, types::*};
use crate::{CliError, store::file_digest};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// Observed supervisor progress, never an estimate of committed simulation ticks.
#[derive(Clone, Copy, Debug)]
pub struct WorkerProgress {
    pub process_id: Option<u32>,
    pub elapsed_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerControl {
    Continue,
    Cancel,
}

pub fn invoke(
    executable: &Path,
    expected_hash: &str,
    request: &WorkerRequest,
    timeout_ms: u64,
) -> Result<WorkerResult, CliError> {
    invoke_with_timeout_limit(executable, expected_hash, request, timeout_ms, 10_000)
}

/// Batch scenario evaluation can explicitly budget a longer worker lifetime.
/// Interactive debugger callers retain their shorter bound through `invoke`.
pub fn invoke_with_timeout_limit(
    executable: &Path,
    expected_hash: &str,
    request: &WorkerRequest,
    timeout_ms: u64,
    maximum_timeout_ms: u64,
) -> Result<WorkerResult, CliError> {
    invoke_supervised(
        executable,
        expected_hash,
        request,
        timeout_ms,
        maximum_timeout_ms,
        None,
    )
}

/// Controlled jobs retain an open stdin lifetime channel. The isolated worker
/// exits when this supervisor process disappears, even inside a stuck callback.
pub fn invoke_controlled(
    executable: &Path,
    expected_hash: &str,
    request: &WorkerRequest,
    timeout_ms: u64,
    maximum_timeout_ms: u64,
    control: &mut impl FnMut(WorkerProgress) -> Result<WorkerControl, CliError>,
) -> Result<WorkerResult, CliError> {
    invoke_supervised(
        executable,
        expected_hash,
        request,
        timeout_ms,
        maximum_timeout_ms,
        Some(control),
    )
}

fn invoke_supervised(
    executable: &Path,
    expected_hash: &str,
    request: &WorkerRequest,
    timeout_ms: u64,
    maximum_timeout_ms: u64,
    control: Option<&mut dyn FnMut(WorkerProgress) -> Result<WorkerControl, CliError>>,
) -> Result<WorkerResult, CliError> {
    let result = invoke_json(
        executable,
        expected_hash,
        "debug-worker",
        request,
        timeout_ms,
        maximum_timeout_ms,
        control,
    )?;
    serde_json::from_value(result).map_err(crate::serialization_error)
}

/// Shared bounded process protocol for debugger and native feedback workers.
/// A control callback enables the lifetime pipe before any trusted registration.
pub fn invoke_json<T: serde::Serialize>(
    executable: &Path,
    expected_hash: &str,
    worker_command: &str,
    request: &T,
    timeout_ms: u64,
    maximum_timeout_ms: u64,
    control: Option<&mut dyn FnMut(WorkerProgress) -> Result<WorkerControl, CliError>>,
) -> Result<Value, CliError> {
    invoke_json_inner(
        WorkerInvocation {
            executable,
            expected_hash,
            worker_command,
            request,
            timeout_ms,
            maximum_timeout_ms,
            verify_before_spawn: true,
        },
        control,
    )
}

/// Variant for callers holding `BuildSelectionGuard` that just verified
/// `expected_hash` on `executable` and rely on worker/post-exit rechecks.
pub fn invoke_json_preverified<T: serde::Serialize>(
    executable: &Path,
    expected_hash: &str,
    worker_command: &str,
    request: &T,
    timeout_ms: u64,
    maximum_timeout_ms: u64,
    control: Option<&mut dyn FnMut(WorkerProgress) -> Result<WorkerControl, CliError>>,
) -> Result<Value, CliError> {
    invoke_json_inner(
        WorkerInvocation {
            executable,
            expected_hash,
            worker_command,
            request,
            timeout_ms,
            maximum_timeout_ms,
            verify_before_spawn: false,
        },
        control,
    )
}

struct WorkerInvocation<'a, T> {
    executable: &'a Path,
    expected_hash: &'a str,
    worker_command: &'a str,
    request: &'a T,
    timeout_ms: u64,
    maximum_timeout_ms: u64,
    verify_before_spawn: bool,
}

fn invoke_json_inner<T: serde::Serialize>(
    invocation: WorkerInvocation<'_, T>,
    mut control: Option<&mut dyn FnMut(WorkerProgress) -> Result<WorkerControl, CliError>>,
) -> Result<Value, CliError> {
    let WorkerInvocation {
        executable,
        expected_hash,
        worker_command,
        request,
        timeout_ms,
        maximum_timeout_ms,
        verify_before_spawn,
    } = invocation;
    if !(100..=maximum_timeout_ms).contains(&timeout_ms) {
        return Err(error(
            "invalid_timeout",
            format!("Timeout must be 100–{maximum_timeout_ms} milliseconds"),
        ));
    }
    poll_control(&mut control, None, Duration::ZERO)?;
    if verify_before_spawn && file_digest(executable)? != expected_hash {
        return Err(error(
            "debug_build_changed",
            "Pinned worker executable changed; start a new session",
        ));
    }
    let input = serde_json::to_vec(request).map_err(crate::serialization_error)?;
    if input.len() as u64 > MAX_SESSION_BYTES {
        return Err(error("debug_limit", "Worker input exceeds 128 MiB"));
    }
    let parent_watch = control.is_some();
    let mut command = Command::new(executable);
    command.arg(worker_command);
    if parent_watch {
        command.arg("--parent-watch");
    }
    let mut child = WorkerChild {
        child: command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| CliError::io(executable, e))?,
        reaped: false,
    };
    let start = Instant::now();
    poll_control(&mut control, Some(child.child.id()), start.elapsed())?;
    let mut stdin = child.child.stdin.take().unwrap();
    // The queued handle keeps stdin open after the writer finishes. Dropping the
    // receiver closes it; process death closes every copy at the OS boundary.
    let (stdin_sender, _stdin_lifetime) = mpsc::sync_channel::<ChildStdin>(1);
    thread::spawn(move || {
        if parent_watch
            && stdin
                .write_all(&(input.len() as u64).to_le_bytes())
                .is_err()
        {
            return;
        }
        if stdin.write_all(&input).is_ok() && parent_watch {
            let _ = stdin_sender.send(stdin);
        }
    });
    let stdout = reader(
        child.child.stdout.take().unwrap(),
        MAX_SESSION_BYTES as usize,
    );
    let stderr = reader(child.child.stderr.take().unwrap(), 64 * 1024);
    let deadline = Duration::from_millis(timeout_ms);
    let mut last_progress = Instant::now();
    let status = loop {
        if last_progress.elapsed() >= Duration::from_millis(100) {
            poll_control(&mut control, Some(child.child.id()), start.elapsed())?;
            last_progress = Instant::now();
        }
        match child.child.try_wait() {
            Ok(Some(status)) => {
                child.reaped = true;
                break status;
            }
            Ok(None) if start.elapsed() < deadline => thread::sleep(Duration::from_millis(5)),
            Ok(None) => {
                return Err(CliError::new(
                    "debug_timeout",
                    "Game worker exceeded its deadline and was terminated; last committed state is intact",
                    json!({"timeout_ms":timeout_ms,"maximum_timeout_ms":maximum_timeout_ms}),
                ));
            }
            Err(e) => {
                return Err(error("debug_worker", e.to_string()));
            }
        }
    };
    // A descendant may retain a pipe. Never wait without a bound even after the worker exits.
    let output = stdout
        .recv_timeout(Duration::from_millis(100))
        .map_err(|_| error("debug_worker", "Worker stdout did not close"))??;
    let diagnostics = stderr
        .recv_timeout(Duration::from_millis(100))
        .unwrap_or_else(|_| Ok(Vec::new()))?;
    // CLI workers exit nonzero for a declared rejection as well as a panic.
    // Preserve the bounded structured cause before falling back to crash text;
    // an ok:true envelope can never override a failing process status.
    let envelope = serde_json::from_slice::<Value>(&output);
    if let Ok(envelope) = &envelope
        && envelope["ok"] == false
        && envelope["error"].is_object()
    {
        return Err(CliError::new(
            "debug_worker_rejected",
            "Game worker rejected the request",
            envelope["error"].clone(),
        ));
    }
    if !status.success() {
        return Err(CliError::new(
            "debug_worker_fault",
            "Game worker failed or panicked; last committed state is intact",
            json!({"status":status.code(),"stderr":String::from_utf8_lossy(&diagnostics)}),
        ));
    }
    let envelope = envelope.map_err(|e| error("debug_worker_protocol", e.to_string()))?;
    if envelope["ok"] != true {
        return Err(CliError::new(
            "debug_worker_rejected",
            "Game worker rejected the experiment",
            envelope["error"].clone(),
        ));
    }
    Ok(envelope["result"].clone())
}

fn poll_control(
    control: &mut Option<&mut dyn FnMut(WorkerProgress) -> Result<WorkerControl, CliError>>,
    process_id: Option<u32>,
    elapsed: Duration,
) -> Result<(), CliError> {
    if let Some(control) = control
        && control(WorkerProgress {
            process_id,
            elapsed_ms: elapsed.as_millis().min(u128::from(u64::MAX)) as u64,
        })? == WorkerControl::Cancel
    {
        return Err(error(
            "debug_cancelled",
            "Game worker was cancelled; no completed result was retained",
        ));
    }
    Ok(())
}

/// Every early return and unwind terminates and reaps the owned worker. Do not
/// signal a persisted PID: the live Child handle is this process's authority.
struct WorkerChild {
    child: Child,
    reaped: bool,
}

impl Drop for WorkerChild {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn reader(
    mut stream: impl Read + Send + 'static,
    maximum: usize,
) -> mpsc::Receiver<Result<Vec<u8>, CliError>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stream
            .by_ref()
            .take(maximum as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| error("debug_worker_io", e.to_string()))
            .and_then(|_| {
                if bytes.len() > maximum {
                    Err(error(
                        "debug_worker_output_limit",
                        "Worker output exceeded its byte limit",
                    ))
                } else {
                    Ok(bytes)
                }
            });
        let _ = tx.send(result);
    });
    rx
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::store::digest;
    use std::{fs, os::unix::fs::PermissionsExt};

    // These fixtures assert wire behavior. Allow for scheduling and shell
    // startup on loaded runners. Deadline enforcement has its own tests.
    const PROTOCOL_TIMEOUT_MS: u64 = 5_000;

    #[test]
    fn shared_worker_protocol_preserves_failed_assertions_and_command_selection() {
        let temp = tempfile::tempdir().unwrap();
        let executable = temp.path().join("feedback");
        let bytes = b"#!/bin/sh\n[ \"$1\" = feedback-worker ] || exit 12\n[ \"$2\" = --parent-watch ] || exit 13\nprintf '%s' '{\"ok\":true,\"result\":{\"passed\":false,\"scope\":\"fixture\"}}'\n";
        fs::write(&executable, bytes).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let result = invoke_json(
            &executable,
            &digest(bytes),
            "feedback-worker",
            &json!({}),
            PROTOCOL_TIMEOUT_MS,
            PROTOCOL_TIMEOUT_MS,
            Some(&mut |_| Ok(WorkerControl::Continue)),
        )
        .unwrap();
        assert_eq!(result, json!({"passed":false,"scope":"fixture"}));
    }

    #[test]
    fn structured_rejections_survive_nonzero_exit_but_success_cannot_mask_a_crash() {
        let temp = tempfile::tempdir().unwrap();
        let executable = temp.path().join("reject");
        for (body, expected) in [
            (
                "printf '%s' '{\"ok\":false,\"error\":{\"code\":\"fixture_rejection\"}}'; exit 1",
                "debug_worker_rejected",
            ),
            (
                "printf '%s' '{\"ok\":true,\"result\":{\"passed\":true}}'; exit 1",
                "debug_worker_fault",
            ),
            ("exit 1", "debug_worker_fault"),
            ("printf invalid-json", "debug_worker_protocol"),
        ] {
            let bytes = format!("#!/bin/sh\n{body}\n");
            fs::write(&executable, bytes.as_bytes()).unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            let cause = invoke_json(
                &executable,
                &digest(bytes.as_bytes()),
                "feedback-worker",
                &json!({}),
                PROTOCOL_TIMEOUT_MS,
                PROTOCOL_TIMEOUT_MS,
                None,
            )
            .unwrap_err();
            assert_eq!(cause.code, expected);
            if expected == "debug_worker_rejected" {
                assert_eq!(cause.details["code"], "fixture_rejection");
            }
        }
    }

    fn request() -> WorkerRequest {
        serde_json::from_value(json!({"scene":{},"seed":1,"checkpoint":null,
            "actions":[],"ticks":0,"assertions":[],"watch":[],
            "replay_hashes":null,"baseline_hash":null}))
        .unwrap()
    }

    #[test]
    fn preflight_cancellation_does_not_open_or_spawn_the_executable() {
        let mut polls = 0;
        let cause = invoke_controlled(
            Path::new("/unused-cancelled-worker"),
            "unused",
            &request(),
            5000,
            5000,
            &mut |progress| {
                polls += 1;
                assert!(progress.process_id.is_none());
                assert_eq!(progress.elapsed_ms, 0);
                Ok(WorkerControl::Cancel)
            },
        )
        .unwrap_err();
        assert_eq!(cause.code, "debug_cancelled");
        assert_eq!(polls, 1);
    }

    #[test]
    fn cancellation_control_errors_and_unwinds_terminate_and_reap_the_active_child() {
        let temp = tempfile::tempdir().unwrap();
        let executable = temp.path().join("loop");
        let bytes = b"#!/bin/sh\nwhile :; do :; done\n";
        fs::write(&executable, bytes).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        for outcome in ["cancel", "error", "unwind"] {
            let mut process_id = None;
            let mut observed_elapsed = 0;
            let started = Instant::now();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                invoke_controlled(
                    &executable,
                    &digest(bytes),
                    &request(),
                    5000,
                    5000,
                    &mut |progress| {
                        assert!(progress.elapsed_ms >= observed_elapsed);
                        observed_elapsed = progress.elapsed_ms;
                        process_id = progress.process_id.or(process_id);
                        if progress.elapsed_ms < 100 {
                            return Ok(WorkerControl::Continue);
                        }
                        match outcome {
                            "cancel" => Ok(WorkerControl::Cancel),
                            "error" => {
                                Err(error("fixture_control_failed", "Cannot retain progress"))
                            }
                            _ => panic!("fixture coordinator unwind"),
                        }
                    },
                )
            }));
            match outcome {
                "cancel" => assert_eq!(result.unwrap().unwrap_err().code, "debug_cancelled"),
                "error" => assert_eq!(result.unwrap().unwrap_err().code, "fixture_control_failed"),
                _ => assert!(result.is_err()),
            }
            assert!(observed_elapsed >= 100);
            assert!(started.elapsed() < Duration::from_secs(2));
            let observed = Command::new("ps")
                .args(["-p", &process_id.unwrap().to_string(), "-o", "pid="])
                .output()
                .unwrap();
            assert!(
                observed.stdout.is_empty(),
                "Owned child remains alive or unreaped"
            );
        }
    }

    #[test]
    fn out_of_process_deadline_terminates_a_worker_that_never_returns() {
        let temp = tempfile::tempdir().unwrap();
        let executable = temp.path().join("loop");
        let bytes = b"#!/bin/sh\nwhile :; do :; done\n";
        fs::write(&executable, bytes).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let request = WorkerRequest {
            pin_world: None,
            mode: DebugMode::Scene,
            world: None,
            session_save: None,
            scene: json!({}),
            seed: 1,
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
        let started = Instant::now();
        let result = invoke(&executable, &digest(bytes), &request, 100);
        let error = result.unwrap_err();
        assert_eq!(error.code, "debug_timeout");
        assert_eq!(error.details["timeout_ms"], 100);
        assert_eq!(error.details["maximum_timeout_ms"], 10000);
        assert!(started.elapsed() < Duration::from_secs(2));
    }
    #[test]
    fn changed_executable_is_rejected_before_execution() {
        let temp = tempfile::tempdir().unwrap();
        let executable = temp.path().join("changed");
        fs::write(&executable, b"changed").unwrap();
        let request = WorkerRequest {
            pin_world: None,
            mode: DebugMode::Scene,
            world: None,
            session_save: None,
            scene: json!({}),
            seed: 1,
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
        assert_eq!(
            invoke(&executable, "wrong", &request, 100)
                .unwrap_err()
                .code,
            "debug_build_changed"
        );
    }
}
