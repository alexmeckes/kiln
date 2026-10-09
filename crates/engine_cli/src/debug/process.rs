//! Process supervision is outside game callbacks, so a tight loop cannot defeat the deadline.
use super::{error, types::*};
use crate::{CliError, store::digest};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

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
pub(crate) fn invoke_with_timeout_limit(
    executable: &Path,
    expected_hash: &str,
    request: &WorkerRequest,
    timeout_ms: u64,
    maximum_timeout_ms: u64,
) -> Result<WorkerResult, CliError> {
    if !(100..=maximum_timeout_ms).contains(&timeout_ms) {
        return Err(error(
            "invalid_timeout",
            format!("Timeout must be 100–{maximum_timeout_ms} milliseconds"),
        ));
    }
    let bytes = fs::read(executable).map_err(|e| CliError::io(executable, e))?;
    if digest(&bytes) != expected_hash {
        return Err(error(
            "debug_build_changed",
            "Pinned worker executable changed; start a new session",
        ));
    }
    let input = serde_json::to_vec(request).map_err(crate::serialization_error)?;
    if input.len() as u64 > MAX_SESSION_BYTES {
        return Err(error("debug_limit", "Worker input exceeds 128 MiB"));
    }
    let mut child = Command::new(executable)
        .arg("debug-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| CliError::io(executable, e))?;
    let mut stdin = child.stdin.take().unwrap();
    thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let stdout = reader(child.stdout.take().unwrap(), MAX_SESSION_BYTES as usize);
    let stderr = reader(child.stderr.take().unwrap(), 64 * 1024);
    let start = Instant::now();
    let deadline = Duration::from_millis(timeout_ms);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < deadline => thread::sleep(Duration::from_millis(5)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(CliError::new(
                    "debug_timeout",
                    "Game worker exceeded its deadline and was terminated; last committed state is intact",
                    json!({"timeout_ms":timeout_ms}),
                ));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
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
    if !status.success() {
        return Err(CliError::new(
            "debug_worker_fault",
            "Game worker failed or panicked; last committed state is intact",
            json!({"status":status.code(),"stderr":String::from_utf8_lossy(&diagnostics)}),
        ));
    }
    let envelope: Value = serde_json::from_slice(&output)
        .map_err(|e| error("debug_worker_protocol", e.to_string()))?;
    if envelope["ok"] != true {
        return Err(CliError::new(
            "debug_worker_rejected",
            "Game worker rejected the experiment",
            envelope["error"].clone(),
        ));
    }
    serde_json::from_value(envelope["result"].clone()).map_err(crate::serialization_error)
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
    use std::os::unix::fs::PermissionsExt;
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
            ticks: 0,
            assertions: vec![],
            watch: vec![],
            replay_hashes: None,
            baseline_hash: None,
        };
        let started = Instant::now();
        let result = invoke(&executable, &digest(bytes), &request, 100);
        assert_eq!(result.unwrap_err().code, "debug_timeout");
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
            ticks: 0,
            assertions: vec![],
            watch: vec![],
            replay_hashes: None,
            baseline_hash: None,
        };
        assert_eq!(
            invoke(&executable, "wrong", &request, 100)
                .unwrap_err()
                .code,
            "debug_build_changed"
        );
    }
}
