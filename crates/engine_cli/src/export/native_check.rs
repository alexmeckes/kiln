//! Run trusted startup during export without unbounded output or a stuck child.
use crate::CliError;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const CAPTURE_LIMIT: u64 = 64 * 1024;

struct OwnedCheck(Child);
impl Drop for OwnedCheck {
    fn drop(&mut self) {
        // Kill the owned group before reaping. File-backed capture does not wait
        // for a descendant to close an inherited pipe on any supported host.
        #[cfg(unix)]
        if let Some(pid) = rustix::process::Pid::from_raw(self.0.id() as i32) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        #[cfg(windows)]
        {
            let _ = Command::new("taskkill")
                .args(["/PID", &self.0.id().to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn capture(file: &mut File) -> std::io::Result<Value> {
    let total = file.metadata()?.len();
    file.seek(SeekFrom::Start(total.saturating_sub(CAPTURE_LIMIT)))?;
    let mut bytes = Vec::new();
    file.take(CAPTURE_LIMIT).read_to_end(&mut bytes)?;
    Ok(json!({
        "text":String::from_utf8_lossy(&bytes), "total_bytes":total,
        "retained_bytes":bytes.len(), "truncated":total > CAPTURE_LIMIT,
        "invalid_utf8":std::str::from_utf8(&bytes).is_err()
    }))
}

fn run(mut command: Command, timeout: Duration) -> Result<Value, CliError> {
    let directory = tempfile::tempdir().map_err(|e| CliError::io(Path::new("native-check"), e))?;
    let stdout_path = directory.path().join("stdout");
    let stderr_path = directory.path().join("stderr");
    let mut stdout = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&stdout_path)
        .map_err(|e| CliError::io(&stdout_path, e))?;
    let mut stderr = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&stderr_path)
        .map_err(|e| CliError::io(&stderr_path, e))?;
    command
        .stdin(Stdio::null())
        .stdout(
            stdout
                .try_clone()
                .map_err(|e| CliError::io(&stdout_path, e))?,
        )
        .stderr(
            stderr
                .try_clone()
                .map_err(|e| CliError::io(&stderr_path, e))?,
        );
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0000_0200); // CREATE_NEW_PROCESS_GROUP
    }
    let mut child = OwnedCheck(
        command
            .spawn()
            .map_err(|e| CliError::new("native_check_start", e.to_string(), json!({})))?,
    );
    let start = Instant::now();
    let (status, rejection) = loop {
        let excessive = stdout
            .metadata()
            .map_err(|e| CliError::io(&stdout_path, e))?
            .len()
            > CAPTURE_LIMIT
            || stderr
                .metadata()
                .map_err(|e| CliError::io(&stderr_path, e))?
                .len()
                > CAPTURE_LIMIT;
        if excessive {
            break (None, Some("output_limit"));
        }
        if start.elapsed() >= timeout {
            break (None, Some("timeout"));
        }
        if let Some(status) = child
            .0
            .try_wait()
            .map_err(|e| CliError::new("native_check_wait", e.to_string(), json!({})))?
        {
            break (Some(status), None);
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    drop(child);
    let stdout = capture(&mut stdout).map_err(|e| CliError::io(&stdout_path, e))?;
    let stderr = capture(&mut stderr).map_err(|e| CliError::io(&stderr_path, e))?;
    let response = if stdout["truncated"] == false && stdout["invalid_utf8"] == false {
        serde_json::from_str::<Value>(stdout["text"].as_str().unwrap_or("")).ok()
    } else {
        None
    };
    if rejection.is_none()
        && status.is_some_and(|s| s.success())
        && stderr["truncated"] == false
        && response
            .as_ref()
            .is_some_and(|v| v["ok"] == true && v["result"]["verified"] == true)
    {
        return Ok(response.unwrap());
    }
    Err(CliError::new(
        "native_factory_mismatch",
        "Native player rejected exported content, exceeded its output limit, or failed to finish startup",
        json!({"reason":rejection,"exit_code":status.and_then(|s|s.code()),"stdout":stdout,"stderr":stderr}),
    ))
}

pub(super) fn verify(executable: &Path, resources: &Path) -> Result<Value, CliError> {
    let mut command = Command::new(executable);
    command.arg("--resources").arg(resources).arg("--verify");
    run(command, Duration::from_secs(30))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }
    #[test]
    fn accepts_verified_startup_and_bounds_noisy_or_stuck_children() {
        assert!(
            run(
                shell("printf '%s' '{\"ok\":true,\"result\":{\"verified\":true}}'"),
                Duration::from_secs(2)
            )
            .is_ok()
        );
        let noisy = run(
            shell("while :; do printf 'too much output\\n'; done"),
            Duration::from_secs(2),
        )
        .unwrap_err();
        assert_eq!(noisy.details["reason"], "output_limit");
        assert!(noisy.details["stdout"]["retained_bytes"].as_u64().unwrap() <= CAPTURE_LIMIT);
        let stuck = run(shell("sleep 30 & wait"), Duration::from_millis(50)).unwrap_err();
        assert_eq!(stuck.details["reason"], "timeout");
    }
}
