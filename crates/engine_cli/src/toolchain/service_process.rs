//! Owned application-service children with live progress and bounded diagnostics.
//!
//! stdout belongs to the CLI JSON protocol. Keep it private until exit; forwarding
//! it would corrupt the supervisor's own envelope. stderr remains a live progress
//! channel while a bounded tail is retained for the final failure report.
//! Unix readers stop draining 250ms after direct-child exit even if descendants
//! retain the pipes. On Apple targets std marks new pipes close-on-exec only
//! after creating them, so a process another thread spawns at that moment also
//! keeps them and is reported like a descendant. The CLI starts services while
//! no other thread spawns processes. A blocked external stderr consumer can still delay live
//! forwarding. Other platforms retain inherited stderr and exit-status-only
//! supervision, explicitly reporting structured capture as unsupported.

use super::output::{CaptureBuffer, CapturedOutput};
use crate::CliError;
use serde::Deserialize;
use serde_json::{Value, json};
#[cfg(any(unix, test))]
use std::io::Read;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
#[cfg(any(unix, test))]
use std::thread;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const OUTPUT_LIMIT: usize = 128 * 1024;
const POST_EXIT_DRAIN: Duration = Duration::from_millis(250);
#[cfg(any(unix, test))]
const READ_POLL: Duration = Duration::from_millis(10);

struct DrainSignal {
    active: AtomicBool,
    deadline: Mutex<Option<Instant>>,
}

impl DrainSignal {
    fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            deadline: Mutex::new(None),
        }
    }

    fn set(&self, deadline: Instant) {
        *self
            .deadline
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(deadline);
        self.active.store(true, Ordering::Release);
    }

    #[cfg(any(unix, test))]
    fn is_expired(&self) -> bool {
        if !self.active.load(Ordering::Acquire) {
            return false;
        }
        self.deadline
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_some_and(|deadline| Instant::now() >= deadline)
    }
}

type DrainDeadline = Arc<DrainSignal>;

#[derive(Clone, Copy)]
pub(super) enum ServiceMode {
    Serve,
    Dev,
}

impl ServiceMode {
    fn start_code(self) -> &'static str {
        match self {
            Self::Serve => "server_start",
            Self::Dev => "dev_start",
        }
    }

    fn wait_code(self) -> &'static str {
        match self {
            // The former Command::status path also used server_start for wait
            // failures. Preserve that boundary along with the public exit codes.
            Self::Serve => "server_start",
            Self::Dev => "dev_wait",
        }
    }

    fn stop_code(self) -> &'static str {
        match self {
            Self::Serve => "server_stop",
            Self::Dev => "dev_stop",
        }
    }
}

pub(super) struct ServiceRequest<'a> {
    pub native: &'a Path,
    pub project: &'a Path,
    pub web: &'a Path,
    pub port: u16,
}

struct StreamCapture {
    output: CapturedOutput,
    forward_error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChildError {
    code: String,
    message: String,
    details: Value,
}

pub(super) struct ServiceExit {
    capture_supported: bool,
    status: ExitStatus,
    stdout: StreamCapture,
    stderr: StreamCapture,
    child_error: Option<ChildError>,
    child_protocol_error: Option<String>,
}

impl ServiceExit {
    pub(super) fn success(&self) -> bool {
        self.status.success()
            && (!self.capture_supported
                || (self.child_error.is_none()
                    && self.child_protocol_error.is_none()
                    && self.stderr.output.read_error.is_none()
                    && self.stderr.forward_error.is_none()))
    }

    pub(super) fn error(&self, mode: ServiceMode) -> CliError {
        let (code, noun) = match mode {
            ServiceMode::Serve => ("server_exit", "service"),
            ServiceMode::Dev => ("dev_server_exit", "server"),
        };
        CliError::new(
            code,
            format!("Application {noun} exited: {}", self.status),
            json!({
                "capture_supported": self.capture_supported,
                "exit_code": self.status.code(),
                "exit_status": self.status.to_string(),
                "child_error": self.child_error.as_ref().map(|error| json!({
                    "code": error.code,
                    "message": error.message,
                    "details": error.details,
                })),
                "child_protocol_error": self.child_protocol_error,
                "stdout": output_json(&self.stdout.output),
                "stderr": output_json(&self.stderr.output),
                "stderr_forward_error": self.stderr.forward_error,
            }),
        )
    }
}

fn output_json(output: &CapturedOutput) -> Value {
    json!({
        "text": output.text,
        "total_bytes": output.total_bytes,
        "retained_bytes": output.retained_bytes,
        "truncated": output.truncated,
        "read_error": output.read_error,
        "invalid_utf8": output.invalid_utf8,
    })
}

/// Own the process and both pipe readers together. A reload must terminate and
/// reap this child before replacing it; early returns retain the same Drop guard.
/// This supervises a direct trusted application, not an arbitrary process tree.
pub(super) struct ServiceChild {
    child: Child,
    // Child::wait closes Child.stdin before blocking. Keep the parent-watch
    // writer outside Child so waiting cannot revoke our own service's lifetime.
    // Process death still closes this sole writer, including a hard parent kill.
    parent_lifetime: Option<ChildStdin>,
    mode: ServiceMode,
    stdout: Option<JoinHandle<StreamCapture>>,
    stderr: Option<JoinHandle<StreamCapture>>,
    exit: Option<ServiceExit>,
    drain_deadline: DrainDeadline,
    capture_supported: bool,
}

impl ServiceChild {
    pub(super) fn spawn(request: ServiceRequest<'_>, mode: ServiceMode) -> Result<Self, CliError> {
        let mut command = Command::new(request.native);
        command
            .args(["serve", "--parent-watch", "--project"])
            .arg(request.project)
            .args(["--port", &request.port.to_string(), "--web"])
            .arg(request.web)
            .stdin(Stdio::piped());
        Self::spawn_command(command, mode, io::stderr())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_network(
        request: ServiceRequest<'_>,
        scene: &str,
        tickets: &Path,
        view: Option<&Path>,
        proxy: Option<&Path>,
        native_bind: Option<&str>,
        udp_bind: Option<&str>,
        ws_bind: Option<&str>,
    ) -> Result<Self, CliError> {
        let mut command = Command::new(request.native);
        command
            .args(["network-serve", "--project"])
            .arg(request.project)
            .args([
                "--scene",
                scene,
                "--port",
                &request.port.to_string(),
                "--web",
            ])
            .arg(request.web)
            .arg("--tickets")
            .arg(tickets);
        if let Some(view) = view {
            command.arg("--view").arg(view);
        }
        if let Some(proxy) = proxy {
            command.arg("--proxy").arg(proxy);
        }
        if let Some(native_bind) = native_bind {
            command.arg("--native-bind").arg(native_bind);
        }
        if let Some(udp_bind) = udp_bind {
            command.arg("--udp-bind").arg(udp_bind);
        }
        if let Some(ws_bind) = ws_bind {
            command.arg("--ws-bind").arg(ws_bind);
        }
        Self::spawn_command(command, ServiceMode::Serve, io::stderr())
    }
    fn spawn_command<W: Write + Send + 'static>(
        mut command: Command,
        mode: ServiceMode,
        forward_stderr: W,
    ) -> Result<Self, CliError> {
        let program = command.get_program().to_string_lossy().into_owned();
        #[cfg(unix)]
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        // Preserve the earlier behavior on targets without cancellable pipe
        // readers. Diagnostics explicitly report that capture is unavailable;
        // never introduce an unbounded pipe join on these platforms.
        #[cfg(not(unix))]
        command.stdout(Stdio::null()).stderr(Stdio::inherit());
        let mut child = command.spawn().map_err(|error| {
            CliError::new(
                mode.start_code(),
                error.to_string(),
                json!({"program": program}),
            )
        })?;
        // Install ownership before starting readers: a thread-start failure must
        // still kill/reap the child and join whichever reader did start.
        let owned = Self {
            parent_lifetime: child.stdin.take(),
            child,
            mode,
            stdout: None,
            stderr: None,
            exit: None,
            drain_deadline: Arc::new(DrainSignal::new()),
            capture_supported: cfg!(unix),
        };
        #[cfg(not(unix))]
        {
            let _ = forward_stderr;
            Ok(owned)
        }
        #[cfg(unix)]
        {
            let mut owned = owned;
            let stdout = owned.child.stdout.take().expect("stdout was piped");
            owned.stdout = Some(
                spawn_reader(
                    "service-stdout",
                    stdout,
                    None::<io::Sink>,
                    owned.drain_deadline.clone(),
                )
                .map_err(|error| {
                    CliError::new(
                        mode.start_code(),
                        error.to_string(),
                        json!({"stream": "stdout"}),
                    )
                })?,
            );
            let stderr = owned.child.stderr.take().expect("stderr was piped");
            owned.stderr = Some(
                spawn_reader(
                    "service-stderr",
                    stderr,
                    Some(forward_stderr),
                    owned.drain_deadline.clone(),
                )
                .map_err(|error| {
                    CliError::new(
                        mode.start_code(),
                        error.to_string(),
                        json!({"stream": "stderr"}),
                    )
                })?,
            );
            Ok(owned)
        }
    }

    pub(super) fn wait(&mut self) -> Result<&ServiceExit, CliError> {
        if self.exit.is_none() {
            let status = self.child.wait().map_err(|error| {
                CliError::new(self.mode.wait_code(), error.to_string(), json!({}))
            })?;
            self.capture_exit(status);
        }
        Ok(self.exit.as_ref().expect("exit was captured"))
    }

    pub(super) fn try_wait(&mut self) -> Result<Option<&ServiceExit>, CliError> {
        if self.exit.is_none()
            && let Some(status) = self.child.try_wait().map_err(|error| {
                CliError::new(self.mode.wait_code(), error.to_string(), json!({}))
            })?
        {
            self.capture_exit(status);
        }
        Ok(self.exit.as_ref())
    }

    pub(super) fn terminate(&mut self) -> Result<(), CliError> {
        if self.exit.is_some() {
            return Ok(());
        }
        if self
            .child
            .try_wait()
            .map_err(|error| CliError::new(self.mode.wait_code(), error.to_string(), json!({})))?
            .is_none()
        {
            self.child.kill().map_err(|error| {
                CliError::new(self.mode.stop_code(), error.to_string(), json!({}))
            })?;
        }
        self.wait()?;
        Ok(())
    }

    fn capture_exit(&mut self, status: ExitStatus) {
        // The child is already reaped; its lifetime fence is no longer needed.
        drop(self.parent_lifetime.take());
        // Both streams are drained concurrently before either is joined. Waiting
        // for only stdout while the child fills stderr would deadlock on a pipe.
        // A descendant may have inherited a write end. Reaping our direct
        // child does not imply EOF, so cancel draining after a short absolute
        // deadline. Nonblocking readers stop and are joined; none are detached,
        // and we never signal a process we do not own.
        self.drain_deadline.set(Instant::now() + POST_EXIT_DRAIN);
        let stdout = join_reader(self.stdout.take(), self.capture_supported);
        let stderr = join_reader(self.stderr.take(), self.capture_supported);
        let (child_error, child_protocol_error) = match parse_child_error(&stdout.output) {
            Ok(error) => (error, None),
            Err(error) => (None, Some(error)),
        };
        self.exit = Some(ServiceExit {
            capture_supported: self.capture_supported,
            status,
            stdout,
            stderr,
            child_error,
            child_protocol_error,
        });
    }
}

impl Drop for ServiceChild {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

#[cfg(unix)]
fn spawn_reader<R, W>(
    name: &str,
    reader: R,
    forward: Option<W>,
    deadline: DrainDeadline,
) -> io::Result<JoinHandle<StreamCapture>>
where
    R: Read + std::os::fd::AsFd + Send + 'static,
    W: Write + Send + 'static,
{
    // The read and write ends have separate file descriptions. Only our parent
    // read end becomes nonblocking; the application's stdout/stderr semantics
    // stay unchanged. rustix owns the platform-specific fcntl interface.
    let flags = rustix::fs::fcntl_getfl(&reader)?;
    rustix::fs::fcntl_setfl(&reader, flags | rustix::fs::OFlags::NONBLOCK)?;
    thread::Builder::new()
        .name(name.into())
        .spawn(move || capture_stream_until(reader, forward, OUTPUT_LIMIT, Some(deadline)))
}

#[cfg(test)]
fn capture_stream<R: Read, W: Write>(reader: R, forward: Option<W>, limit: usize) -> StreamCapture {
    capture_stream_until(reader, forward, limit, None)
}

#[cfg(any(unix, test))]
fn capture_stream_until<R: Read, W: Write>(
    mut reader: R,
    mut forward: Option<W>,
    limit: usize,
    deadline: Option<DrainDeadline>,
) -> StreamCapture {
    let mut buffer = CaptureBuffer::new(limit);
    let mut chunk = [0; 8192];
    let mut forward_error = None;
    let read_error = loop {
        // Check before every read, including repeated EINTR or a descendant
        // continuously writing. Neither can extend the post-exit drain window.
        if deadline
            .as_ref()
            .is_some_and(|deadline| deadline.is_expired())
        {
            break Some(
                "Service output did not reach EOF within 250ms after direct child exit".into(),
            );
        }
        match reader.read(&mut chunk) {
            Ok(0) => break None,
            Ok(count) => {
                buffer.push(&chunk[..count]);
                if forward_error.is_none()
                    && let Some(writer) = forward.as_mut()
                    && let Err(error) = writer
                        .write_all(&chunk[..count])
                        .and_then(|()| writer.flush())
                {
                    // Failed presentation must not prevent draining the child's
                    // pipe. The diagnostic distinguishes forwarding from reading.
                    forward_error = Some(error.to_string());
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(READ_POLL);
            }
            Err(error) => break Some(error.to_string()),
        }
    };
    StreamCapture {
        output: buffer.finish(read_error),
        forward_error,
    }
}

fn join_reader(
    reader: Option<JoinHandle<StreamCapture>>,
    capture_supported: bool,
) -> StreamCapture {
    match reader.map(JoinHandle::join) {
        Some(Ok(captured)) => captured,
        failed => StreamCapture {
            output: CaptureBuffer::new(OUTPUT_LIMIT).finish(Some(
                if !capture_supported {
                    "Structured service output capture is unavailable on this platform"
                } else if failed.is_some() {
                    "Service output reader panicked"
                } else {
                    "Service output reader did not start"
                }
                .into(),
            )),
            forward_error: None,
        },
    }
}

fn parse_child_error(output: &CapturedOutput) -> Result<Option<ChildError>, String> {
    if output.truncated {
        return Err("Child stdout was truncated; no complete error envelope is available".into());
    }
    if output.read_error.is_some() {
        return Err("Child stdout could not be read completely".into());
    }
    if output.invalid_utf8 {
        return Err("Child stdout is not valid UTF-8".into());
    }
    if output.text.trim().is_empty() {
        return Err("Child exited without a stdout envelope".into());
    }
    let mut envelope: Value = serde_json::from_str(&output.text)
        .map_err(|error| format!("Child stdout is not one JSON envelope: {error}"))?;
    match envelope.get("ok").and_then(Value::as_bool) {
        Some(true)
            if envelope.get("result") == Some(&Value::Null) && envelope.get("error").is_none() =>
        {
            Ok(None)
        }
        Some(true) => {
            Err("Successful service envelope must contain result:null and no error".into())
        }
        Some(false) => serde_json::from_value::<ChildError>(envelope["error"].take())
            .map(Some)
            .map_err(|error| format!("Child error envelope is malformed: {error}")),
        None => Err("Child stdout envelope has no boolean ok field".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    fn capture(bytes: &[u8], limit: usize) -> CapturedOutput {
        capture_stream(bytes, None::<io::Sink>, limit).output
    }

    #[test]
    fn only_complete_valid_error_envelopes_are_promoted() {
        let source = br#"{"ok":false,"error":{"code":"server_bind","message":"address in use","details":{"port":4180}}}"#;
        let error = parse_child_error(&capture(source, OUTPUT_LIMIT))
            .unwrap()
            .unwrap();
        assert_eq!(error.code, "server_bind");
        assert_eq!(error.details["port"], 4180);
        for malformed in [
            b"panic: bind failed".as_slice(),
            br#"{"ok":false,"error":{"code":2}}"#,
            b"\xff",
        ] {
            assert!(parse_child_error(&capture(malformed, OUTPUT_LIMIT)).is_err());
        }
        let oversized = capture(source, 16);
        assert!(oversized.truncated);
        assert!(
            parse_child_error(&oversized)
                .unwrap_err()
                .contains("truncated")
        );
        assert!(
            parse_child_error(&capture(br#"{"ok":true,"result":null}"#, OUTPUT_LIMIT))
                .unwrap()
                .is_none()
        );
    }

    struct FailingReader {
        delivered: bool,
    }
    impl Read for FailingReader {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.delivered {
                return Err(io::Error::other("deliberate read failure"));
            }
            buffer[..4].copy_from_slice(b"part");
            self.delivered = true;
            Ok(4)
        }
    }
    struct FailingWriter;
    impl Write for FailingWriter {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("deliberate forwarding failure"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn read_and_forward_failures_are_distinct_and_do_not_erase_captured_bytes() {
        let result = capture_stream(FailingReader { delivered: false }, Some(FailingWriter), 64);
        assert_eq!(result.output.text, "part");
        assert_eq!(result.output.total_bytes, 4);
        assert!(result.output.read_error.unwrap().contains("read failure"));
        assert!(result.forward_error.unwrap().contains("forwarding failure"));
        let result = capture_stream(&b"complete despite failed tee"[..], Some(FailingWriter), 64);
        assert_eq!(result.output.total_bytes, 27);
        assert!(result.output.read_error.is_none());
        assert!(result.forward_error.is_some());
    }

    #[test]
    fn oversized_unbroken_output_keeps_only_bounded_tail() {
        let size = OUTPUT_LIMIT * 4;
        let result = capture_stream(
            io::repeat(b'x').take(size as u64),
            None::<io::Sink>,
            OUTPUT_LIMIT,
        );
        assert_eq!(result.output.total_bytes, size as u64);
        assert_eq!(result.output.text.len(), OUTPUT_LIMIT);
        assert!(result.output.truncated);
    }

    #[test]
    fn deadline_is_checked_before_reads_even_when_data_or_interruptions_never_stop() {
        struct RepeatingReader {
            interrupt: bool,
            deadline: DrainDeadline,
            reads: usize,
        }
        impl Read for RepeatingReader {
            fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
                self.reads += 1;
                assert_eq!(self.reads, 1, "No read may start after drain cancellation");
                self.deadline.set(Instant::now());
                if self.interrupt {
                    Err(io::ErrorKind::Interrupted.into())
                } else {
                    bytes.fill(b'x');
                    Ok(bytes.len())
                }
            }
        }
        for interrupt in [false, true] {
            let deadline = Arc::new(DrainSignal::new());
            let reader = RepeatingReader {
                interrupt,
                deadline: deadline.clone(),
                reads: 0,
            };
            let capture = capture_stream_until(reader, None::<io::Sink>, 64, Some(deadline));
            assert!(capture.output.read_error.unwrap().contains("EOF"));
            assert_eq!(capture.output.total_bytes, if interrupt { 0 } else { 8192 });
        }
    }

    /// Set only in the child test process that `isolated` starts.
    #[cfg(unix)]
    const ISOLATED: &str = "ENGINE_SERVICE_CHILD_TEST_ISOLATED";

    /// Runs a ServiceChild test's body in a test process of its own with one
    /// thread, and returns true inside that process. In the shared libtest
    /// process it starts that process, asserts that exactly this test passed
    /// there, and returns false.
    ///
    /// These tests need the supervisor's pipes to have no other holder. In the
    /// shared process another test can spawn a process while std is creating
    /// them. On Apple targets std calls pipe() and marks the ends close-on-exec
    /// only afterwards, so a process spawned in between (such as the `sleep 2`
    /// the descendant test starts) keeps both ends for its whole life, and EOF
    /// or EPIPE never arrives (EI-252).
    #[cfg(unix)]
    fn isolated(test: &str) -> bool {
        if std::env::var_os(ISOLATED).is_some() {
            return true;
        }
        let (_, module) = module_path!().split_once("::").unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("{module}::{test}")])
            .args(["--test-threads=1", "--color=never"])
            .env(ISOLATED, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("test result: ok. 1 passed;"),
            "isolated {test} did not pass alone:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        false
    }

    #[cfg(unix)]
    fn spawn_isolated<W: Write + Send + 'static>(
        command: Command,
        mode: ServiceMode,
        forward_stderr: W,
    ) -> ServiceChild {
        assert!(
            std::env::var_os(ISOLATED).is_some(),
            "A ServiceChild test must start with `if !isolated(..) {{ return; }}` (EI-252)"
        );
        ServiceChild::spawn_command(command, mode, forward_stderr).unwrap()
    }

    #[cfg(unix)]
    fn shell(script: &str, mode: ServiceMode) -> ServiceChild {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        spawn_isolated(command, mode, io::sink())
    }

    #[test]
    #[cfg(unix)]
    #[should_panic(expected = "EI-252")]
    fn service_child_tests_cannot_spawn_in_the_shared_test_process() {
        shell("exit 0", ServiceMode::Serve);
    }

    #[test]
    #[cfg(unix)]
    fn failed_child_preserves_outer_contract_and_actual_bind_error() {
        if !isolated("failed_child_preserves_outer_contract_and_actual_bind_error") {
            return;
        }
        for mode in [ServiceMode::Serve, ServiceMode::Dev] {
            let mut child = shell(
                r#"printf '%s' '{"ok":false,"error":{"code":"server_bind","message":"address in use","details":{"port":4180}}}'; exit 1"#,
                mode,
            );
            let exit = child.wait().unwrap();
            assert!(!exit.success());
            let error = exit.error(mode);
            assert_eq!(
                error.code,
                if matches!(mode, ServiceMode::Serve) {
                    "server_exit"
                } else {
                    "dev_server_exit"
                }
            );
            assert_eq!(error.details["child_error"]["code"], "server_bind");
            assert_eq!(error.details["child_error"]["details"]["port"], 4180);
            assert_eq!(error.details["stdout"]["truncated"], false);
            assert!(error.details["child_protocol_error"].is_null());
            assert_eq!(error.details["exit_code"], 1);
        }
    }

    #[test]
    #[cfg(unix)]
    fn zero_exit_cannot_hide_an_error_or_malformed_protocol() {
        if !isolated("zero_exit_cannot_hide_an_error_or_malformed_protocol") {
            return;
        }
        for script in [
            "printf 'not-json'",
            r#"printf '%s' '{"ok":false,"error":{"code":"server_bind","message":"conflict","details":{}}}'"#,
            r#"printf '%s' '{"ok":true,"error":null}'"#,
        ] {
            let mut child = shell(script, ServiceMode::Serve);
            let exit = child.wait().unwrap();
            assert_eq!(exit.status.code(), Some(0));
            assert!(!exit.success());
            let error = exit.error(ServiceMode::Serve);
            assert!(
                error.details["child_error"].is_object()
                    || error.details["child_protocol_error"].is_string()
            );
        }
        let mut child = shell(
            r#"printf '%s' '{"ok":true,"result":null}'"#,
            ServiceMode::Serve,
        );
        assert!(child.wait().unwrap().success());
    }

    #[test]
    #[cfg(unix)]
    fn malformed_and_large_child_output_still_reaps_with_diagnostics() {
        if !isolated("malformed_and_large_child_output_still_reaps_with_diagnostics") {
            return;
        }
        let mut plain = shell("printf 'not-json'; exit 7", ServiceMode::Serve);
        let error = plain.wait().unwrap().error(ServiceMode::Serve);
        assert_eq!(error.details["exit_code"], 7);
        assert_eq!(error.details["stdout"]["text"], "not-json");
        assert!(error.details["child_error"].is_null());
        assert!(
            error.details["child_protocol_error"]
                .as_str()
                .unwrap()
                .contains("JSON")
        );
        let mut large = shell(
            "printf '%524288s' x; printf '%524288s' y >&2; exit 9",
            ServiceMode::Dev,
        );
        let error = large.wait().unwrap().error(ServiceMode::Dev);
        for stream in ["stdout", "stderr"] {
            assert_eq!(error.details[stream]["total_bytes"], 524288);
            assert_eq!(error.details[stream]["truncated"], true);
            assert_eq!(
                error.details[stream]["text"].as_str().unwrap().len(),
                OUTPUT_LIMIT
            );
        }
        assert_eq!(error.details["exit_code"], 9);
    }

    #[test]
    #[cfg(unix)]
    fn descendant_held_pipes_have_a_drain_deadline_without_killing_descendant() {
        if !isolated("descendant_held_pipes_have_a_drain_deadline_without_killing_descendant") {
            return;
        }
        let mut child = shell(
            r#"sleep 2 & printf '%s\n' "$!" >&2; printf '%s' '{"ok":false,"error":{"code":"server_bind","message":"conflict","details":{}}}'; exit 1"#,
            ServiceMode::Serve,
        );
        let started = Instant::now();
        let exit = child.wait().unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(!exit.success());
        let error = exit.error(ServiceMode::Serve);
        assert_eq!(error.details["exit_code"], 1);
        assert!(
            error.details["stdout"]["text"]
                .as_str()
                .unwrap()
                .contains("server_bind")
        );
        for stream in ["stdout", "stderr"] {
            assert!(
                error.details[stream]["read_error"]
                    .as_str()
                    .unwrap()
                    .contains("EOF")
            );
        }
        assert!(
            error.details["child_error"].is_null(),
            "No incomplete stream is promoted to an authentic envelope"
        );
        assert!(
            error.details["child_protocol_error"]
                .as_str()
                .unwrap()
                .contains("completely")
        );
        let descendant = error.details["stderr"]["text"].as_str().unwrap().trim();
        assert!(descendant.parse::<u32>().is_ok());
        assert!(
            Command::new("kill")
                .args(["-0", descendant])
                .status()
                .unwrap()
                .success(),
            "The supervisor must not terminate an unowned descendant"
        );
        assert!(
            child.stdout.is_none() && child.stderr.is_none(),
            "Both reader handles were joined"
        );
    }

    #[cfg(unix)]
    struct ReadyWriter(mpsc::Sender<Vec<u8>>);
    #[cfg(unix)]
    impl Write for ReadyWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.send(bytes.to_vec()).map_err(io::Error::other)?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    #[cfg(unix)]
    fn readiness_is_forwarded_before_exit_and_early_drop_reaps_direct_child() {
        if !isolated("readiness_is_forwarded_before_exit_and_early_drop_reaps_direct_child") {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let mut command = Command::new("sh");
        // The shell itself waits on stdin; no descendant inherits the capture
        // pipes. Dropping the supervisor must terminate this direct child.
        command.args(["-c", "printf 'server_ready\\n' >&2; read value"]);
        command.stdin(Stdio::piped());
        let mut child = spawn_isolated(command, ServiceMode::Dev, ReadyWriter(sender));
        let ready = receiver.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(ready, b"server_ready\n");
        assert!(child.try_wait().unwrap().is_none());
        let stdin = child.parent_lifetime.take().unwrap();
        let started = Instant::now();
        drop(child);
        assert!(started.elapsed() < Duration::from_secs(2));
        // EOF on the writer's peer proves that the waiting child was stopped.
        let mut stdin = stdin;
        assert!(stdin.write_all(b"after-drop\n").is_err());
    }

    #[test]
    #[cfg(unix)]
    fn blocking_wait_retains_the_parent_lifetime_channel() {
        if !isolated("blocking_wait_retains_the_parent_lifetime_channel") {
            return;
        }
        let temporary = tempfile::tempdir().unwrap();
        let release = temporary.path().join("release-service");
        let (ready_sender, ready_receiver) = mpsc::channel();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "toolchain::service_process::tests::parent_watch_wait_fixture",
                "--ignored",
                "--nocapture",
            ])
            .env("ENGINE_SERVICE_WAIT_RELEASE", &release)
            .stdin(Stdio::piped());
        let mut child = spawn_isolated(command, ServiceMode::Serve, ReadyWriter(ready_sender));
        assert_eq!(
            ready_receiver.recv_timeout(Duration::from_secs(5)).unwrap(),
            b"service_wait_ready\n"
        );
        let (exit_sender, exit_receiver) = mpsc::channel();
        let waiter = thread::spawn(move || {
            let status = child.wait().unwrap().status;
            exit_sender.send(status).unwrap();
        });
        // wait() must not revoke the parent's lifetime authority. Only the
        // independent release lets this service finish normally.
        let early_exit = exit_receiver.recv_timeout(Duration::from_millis(150));
        std::fs::write(&release, b"release").unwrap();
        let status = early_exit
            .as_ref()
            .copied()
            .unwrap_or_else(|_| exit_receiver.recv_timeout(Duration::from_secs(5)).unwrap());
        waiter.join().unwrap();
        assert!(
            early_exit.is_err(),
            "wait closed the lifetime pipe: {status}"
        );
        assert!(status.success(), "service exited unexpectedly: {status}");
    }

    #[test]
    #[ignore = "Subprocess fixture; the wait regression supplies its lifetime pipe"]
    fn parent_watch_wait_fixture() {
        if std::env::var_os("ENGINE_SERVICE_WAIT_RELEASE").is_none() {
            return;
        }
        fn application() -> Result<engine_core::EngineBuilder, String> {
            let release = std::env::var_os("ENGINE_SERVICE_WAIT_RELEASE").unwrap();
            eprintln!("service_wait_ready");
            let deadline = Instant::now() + Duration::from_secs(5);
            while !Path::new(&release).exists() {
                assert!(Instant::now() < deadline, "Service was never released");
                thread::sleep(Duration::from_millis(5));
            }
            Err("Fixture service released".into())
        }
        // Exercise the actual entrypoint fence, including registration before
        // service bind. The deliberate registration error ends the fixture.
        let cause = crate::entry::execute_with_application(
            crate::Cli {
                command: crate::Command::Serve {
                    project: Path::new(".").to_owned(),
                    port: 0,
                    web: Path::new(".").to_owned(),
                    parent_watch: true,
                },
            },
            Some(application),
        )
        .unwrap_err();
        assert!(cause.message.contains("Fixture service released"));
    }

    #[test]
    fn successful_forwarding_does_not_wait_for_a_newline() {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        struct SharedWriter(Arc<Mutex<Vec<u8>>>);
        impl Write for SharedWriter {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let result = capture_stream(
            &b"partial progress"[..],
            Some(SharedWriter(bytes.clone())),
            64,
        );
        assert_eq!(*bytes.lock().unwrap(), b"partial progress");
        assert!(result.forward_error.is_none());
    }
}
