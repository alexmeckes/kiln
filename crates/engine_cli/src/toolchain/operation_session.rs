//! Lazy, `--parent-watch`-supervised persistent worker for `Project` operations.
//! Long-lived servers (`McpAdapter`, `ProjectService`) reuse one compiled game
//! child per `(project, build_id, native_path)` instead of paying cold process
//! startup on every call, while preserving strict build-freshness verification.
use crate::CliError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::{HashMap, HashSet},
    fs,
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Serialize)]
struct RequestEnvelope<'a> {
    operation: &'a str,
    args: &'a Value,
}

#[derive(Serialize)]
struct OkReply<'a> {
    ok: bool,
    result: &'a Value,
}

#[derive(Serialize)]
struct ErrReply<'a> {
    ok: bool,
    error: &'a CliError,
}

#[derive(Deserialize)]
struct IncomingRequest<'a> {
    #[serde(borrow, default)]
    operation: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    args: Option<&'a RawValue>,
}

const PROTOCOL_VERSION: u64 = 1;
const MAX_REQUEST_LINE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_REPLY_LINE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;
const GRACEFUL_EXIT_TIMEOUT: Duration = Duration::from_millis(200);

static IN_SUPERVISED_WORKER: AtomicBool = AtomicBool::new(false);

pub(super) fn is_supervised_worker() -> bool {
    IN_SUPERVISED_WORKER.load(Ordering::Acquire)
}

thread_local! {
    static ACTIVE_SESSION: RefCell<Option<Arc<OperationSession>>> = const { RefCell::new(None) };
}

struct ActiveSessionGuard {
    previous: Option<Arc<OperationSession>>,
}

impl Drop for ActiveSessionGuard {
    fn drop(&mut self) {
        ACTIVE_SESSION.with(|slot| {
            *slot.borrow_mut() = self.previous.take();
        });
    }
}

/// Manages lazy persistent `project-operation-worker` children and warm
/// `feedback::session::Session` workers for a long-lived server.
#[derive(Default)]
pub struct OperationSession {
    state: Mutex<SessionState>,
    feedback_sessions: Mutex<HashMap<PathBuf, Arc<Mutex<super::feedback::session::Session>>>>,
}

#[derive(Default)]
struct SessionState {
    workers: HashMap<PathBuf, WarmWorker>,
    unsupported: HashSet<(String, PathBuf)>,
}

struct WarmWorker {
    build_id: String,
    native: PathBuf,
    child: Child,
    stdin: Option<BufWriter<ChildStdin>>,
    stdout: BufReader<ChildStdout>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
    write_buf: Vec<u8>,
    read_buf: Vec<u8>,
}

impl Drop for WarmWorker {
    fn drop(&mut self) {
        // Close stdin first so the child's `--parent-watch` thread observes EOF
        // and exits promptly without waiting for an abrupt kill.
        drop(self.stdin.take());
        let deadline = Instant::now() + GRACEFUL_EXIT_TIMEOUT;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) if Instant::now() >= deadline => break,
                Ok(None) => thread::sleep(Duration::from_millis(5)),
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum StartError {
    Unsupported,
    Failed(CliError),
}

impl WarmWorker {
    fn start(root: &Path, build_id: &str, native: &Path) -> Result<Self, StartError> {
        let mut command = Command::new(native);
        command
            .args(["project-operation-worker", "--project"])
            .arg(root)
            .arg("--parent-watch")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        engine_cli_toolchain::dylib::apply_child_library_path(&mut command, root, native);
        let mut child = command
            .spawn()
            .map_err(|e| StartError::Failed(CliError::io(native, e)))?;
        let stdin = BufWriter::with_capacity(64 * 1024, child.stdin.take().expect("piped stdin"));
        let stdout =
            BufReader::with_capacity(64 * 1024, child.stdout.take().expect("piped stdout"));
        let stderr_pipe = child.stderr.take().expect("piped stderr");
        let stderr_tail = Arc::new(Mutex::new(Vec::new()));
        let stderr_sink = Arc::clone(&stderr_tail);
        let _ = thread::Builder::new()
            .name("operation-session-stderr".into())
            .spawn(move || drain_stderr(stderr_pipe, &stderr_sink));

        let mut worker = Self {
            build_id: build_id.to_owned(),
            native: native.to_path_buf(),
            child,
            stdin: Some(stdin),
            stdout,
            stderr_tail,
            write_buf: Vec::new(),
            read_buf: Vec::new(),
        };
        let line = match read_bounded_line(&mut worker.stdout, 4096) {
            Ok(Some(line)) => line,
            Ok(None) => {
                let stderr = worker.stderr_string();
                if is_unsupported_subcommand(&stderr) {
                    return Err(StartError::Unsupported);
                }
                return Err(StartError::Failed(CliError::new(
                    "application_protocol",
                    "Project operation worker exited before ready handshake",
                    json!({"stderr": stderr}),
                )));
            }
            Err(error) => return Err(StartError::Failed(error)),
        };
        let handshake: Value = match serde_json::from_slice(&line) {
            Ok(value) => value,
            Err(error) => {
                let stderr = worker.stderr_string();
                let line_text = String::from_utf8_lossy(&line);
                if is_unsupported_subcommand(&stderr) || is_unsupported_subcommand(&line_text) {
                    return Err(StartError::Unsupported);
                }
                return Err(StartError::Failed(CliError::new(
                    "application_protocol",
                    error.to_string(),
                    json!({"stderr": stderr}),
                )));
            }
        };
        if handshake["ready"] == true && handshake["protocol"] == PROTOCOL_VERSION {
            return Ok(worker);
        }
        // Older compiled game binaries emit `{"ok":false,"error":{"code":"invalid_arguments",...}}`
        // when they do not recognize `project-operation-worker`.
        if handshake["ok"] == false && handshake["error"]["code"] == "invalid_arguments" {
            return Err(StartError::Unsupported);
        }
        Err(StartError::Failed(CliError::new(
            "application_protocol",
            "Unexpected project operation worker handshake",
            json!({"handshake": handshake, "stderr": worker.stderr_string()}),
        )))
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn stderr_string(&self) -> String {
        let guard = self
            .stderr_tail
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        String::from_utf8_lossy(&guard).into_owned()
    }

    fn request(&mut self, operation: &str, args: &Value) -> Result<Value, CliError> {
        const SCRATCH_RETAIN_BYTES: usize = 64 * 1024;
        struct BoundedVecWriter<'a> {
            buf: &'a mut Vec<u8>,
            limit: usize,
            exceeded: bool,
        }
        impl Write for BoundedVecWriter<'_> {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                if self.buf.len().saturating_add(data.len()) > self.limit {
                    self.exceeded = true;
                    return Err(io::Error::other("request line exceeds limit"));
                }
                self.buf.extend_from_slice(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        self.write_buf.clear();
        let envelope = RequestEnvelope { operation, args };
        let mut writer = BoundedVecWriter {
            buf: &mut self.write_buf,
            limit: MAX_REQUEST_LINE_BYTES as usize,
            exceeded: false,
        };
        if let Err(error) = serde_json::to_writer(&mut writer, &envelope) {
            let exceeded = writer.exceeded;
            self.write_buf.clear();
            self.write_buf.shrink_to(SCRATCH_RETAIN_BYTES);
            if exceeded {
                return Err(CliError::new(
                    "size_limit",
                    "Operation session request exceeds 32 MiB",
                    json!({"maximum": MAX_REQUEST_LINE_BYTES}),
                ));
            }
            return Err(crate::serialization_error(error));
        }
        self.write_buf.push(b'\n');
        let stdin = self.stdin.as_mut().ok_or_else(|| {
            CliError::new(
                "application_protocol",
                "Project operation worker stdin is closed",
                json!({}),
            )
        })?;
        let write_result = stdin
            .write_all(&self.write_buf)
            .and_then(|()| stdin.flush());
        if self.write_buf.capacity() > SCRATCH_RETAIN_BYTES {
            self.write_buf.clear();
            self.write_buf.shrink_to(SCRATCH_RETAIN_BYTES);
        }
        write_result.map_err(|e| {
            CliError::new(
                "application_input",
                e.to_string(),
                json!({"stderr": self.stderr_string()}),
            )
        })?;
        if !read_bounded_line_into(&mut self.stdout, MAX_REPLY_LINE_BYTES, &mut self.read_buf)? {
            return Err(CliError::new(
                "application_protocol",
                "Project operation worker exited before replying",
                json!({"stderr": self.stderr_string()}),
            ));
        }
        let parsed = serde_json::from_slice::<Value>(&self.read_buf);
        if self.read_buf.capacity() > SCRATCH_RETAIN_BYTES {
            self.read_buf.clear();
            self.read_buf.shrink_to(SCRATCH_RETAIN_BYTES);
        }
        let mut envelope = parsed.map_err(|e| {
            CliError::new(
                "application_protocol",
                e.to_string(),
                json!({"stderr": self.stderr_string()}),
            )
        })?;
        decode_envelope(&mut envelope)
    }
}

fn decode_envelope(envelope: &mut Value) -> Result<Value, CliError> {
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

fn is_unsupported_subcommand(text: &str) -> bool {
    text.contains("project-operation-worker")
        && (text.contains("unrecognized subcommand")
            || text.contains("unexpected argument")
            || text.contains("invalid_arguments"))
}

fn drain_stderr(mut pipe: impl Read, sink: &Mutex<Vec<u8>>) {
    let mut buf = [0u8; 4096];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let mut guard = sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                let remaining = MAX_STDERR_BYTES.saturating_sub(guard.len());
                if remaining > 0 {
                    guard.extend_from_slice(&buf[..count.min(remaining)]);
                }
            }
        }
    }
}

fn read_bounded_line_into(
    reader: &mut impl BufRead,
    maximum: u64,
    bytes: &mut Vec<u8>,
) -> Result<bool, CliError> {
    bytes.clear();
    let count = Read::by_ref(reader)
        .take(maximum.saturating_add(1))
        .read_until(b'\n', bytes)
        .map_err(|e| CliError::new("application_protocol", e.to_string(), json!({})))?;
    if count == 0 {
        return Ok(false);
    }
    if bytes.len() as u64 > maximum {
        return Err(CliError::new(
            "size_limit",
            "Project operation worker message exceeds its size bound",
            json!({"maximum": maximum}),
        ));
    }
    Ok(true)
}

fn read_bounded_line(reader: &mut impl BufRead, maximum: u64) -> Result<Option<Vec<u8>>, CliError> {
    let mut bytes = Vec::new();
    if read_bounded_line_into(reader, maximum, &mut bytes)? {
        Ok(Some(bytes))
    } else {
        Ok(None)
    }
}

fn canonical_key(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

impl OperationSession {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Activate this session on the current thread for the duration of `f`.
    pub fn with_active<R>(self: &Arc<Self>, f: impl FnOnce() -> R) -> R {
        let previous = ACTIVE_SESSION.with(|slot| slot.borrow_mut().replace(Arc::clone(self)));
        let _guard = ActiveSessionGuard { previous };
        f()
    }

    /// Return the active worker's OS PID for `root`, if a warm worker is cached.
    pub fn worker_pid(&self, root: &Path) -> Option<u32> {
        let key = canonical_key(root);
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.workers.get(&key).map(|worker| worker.child.id())
    }

    /// Terminate and reap any cached operation or feedback worker for `root`.
    pub fn invalidate(&self, root: &Path) {
        let key = canonical_key(root);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.workers.remove(&key);
        drop(state);
        let mut feedback = self
            .feedback_sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        feedback.remove(&key);
    }

    /// Return whether a warm feedback session slot exists for `root`.
    #[cfg(test)]
    pub fn has_feedback_session(&self, root: &Path) -> bool {
        let key = canonical_key(root);
        let feedback = self
            .feedback_sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        feedback.contains_key(&key)
    }

    /// Run single or batched native feedback through a lazily-created warm
    /// `feedback::session::Session` keyed per canonical project root.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_feedback(
        &self,
        project: &crate::project::Project,
        cases: Vec<super::feedback::FeedbackCase>,
        timeout_ms: u64,
        batch: bool,
        compact_passing: bool,
        captures: Vec<super::feedback::FeedbackCapture>,
        validation: engine_core::ValidationPolicy,
    ) -> Result<Value, CliError> {
        let key = canonical_key(project.root());
        let entry = {
            let mut feedback = self
                .feedback_sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            Arc::clone(feedback.entry(key).or_insert_with(|| {
                Arc::new(Mutex::new(super::feedback::session::Session::default()))
            }))
        };
        let mut session = entry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        session.check_cases(
            project,
            cases,
            timeout_ms,
            batch,
            compact_passing,
            captures,
            validation,
        )
    }

    /// Execute `operation` on a warm worker pinned to `(build_id, native)`.
    /// Reused workers that die mid-call retry at most once for `read_only`
    /// calls; mutating calls never auto-retry.
    pub fn invoke(
        &self,
        root: &Path,
        build_id: &str,
        native: &Path,
        operation: &str,
        args: &Value,
        read_only: bool,
    ) -> Result<Value, CliError> {
        let root_key = canonical_key(root);
        let native_key = canonical_key(native);
        let unsupported_key = (build_id.to_owned(), native_key.clone());

        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.unsupported.contains(&unsupported_key) {
            drop(state);
            return super::call_application(native, root, operation, args);
        }

        let needs_restart = match state.workers.get_mut(&root_key) {
            Some(worker) => {
                worker.build_id != build_id || worker.native != native_key || !worker.is_alive()
            }
            None => false,
        };
        if needs_restart {
            state.workers.remove(&root_key);
        }

        let reused = state.workers.contains_key(&root_key);
        if !reused {
            match WarmWorker::start(root, build_id, &native_key) {
                Ok(worker) => {
                    state.workers.insert(root_key.clone(), worker);
                }
                Err(StartError::Unsupported) => {
                    state.unsupported.insert(unsupported_key);
                    drop(state);
                    return super::call_application(native, root, operation, args);
                }
                Err(StartError::Failed(error)) => return Err(error),
            }
        }

        let outcome = state
            .workers
            .get_mut(&root_key)
            .expect("started warm worker")
            .request(operation, args);

        match outcome {
            Ok(value) => Ok(value),
            Err(error) if is_transport_failure(&error) => {
                state.workers.remove(&root_key);
                if reused && read_only {
                    match WarmWorker::start(root, build_id, &native_key) {
                        Ok(mut fresh) => {
                            let retry = fresh.request(operation, args);
                            match retry {
                                Ok(value) => {
                                    state.workers.insert(root_key, fresh);
                                    Ok(value)
                                }
                                Err(retry_err) if is_transport_failure(&retry_err) => {
                                    drop(fresh);
                                    Err(retry_err)
                                }
                                Err(app_err) => {
                                    state.workers.insert(root_key, fresh);
                                    Err(app_err)
                                }
                            }
                        }
                        Err(StartError::Unsupported) => {
                            state.unsupported.insert(unsupported_key);
                            drop(state);
                            super::call_application(native, root, operation, args)
                        }
                        Err(StartError::Failed(start_err)) => Err(start_err),
                    }
                } else {
                    Err(error)
                }
            }
            Err(app_error) => Err(app_error),
        }
    }
}

fn is_transport_failure(error: &CliError) -> bool {
    matches!(
        error.code.as_str(),
        "application_input" | "application_protocol"
    )
}

pub(super) fn active_session() -> Option<Arc<OperationSession>> {
    ACTIVE_SESSION.with(|slot| slot.borrow().clone())
}

pub(super) fn invoke_active(
    root: &Path,
    build_id: &str,
    native: &Path,
    operation: &str,
    args: &Value,
    read_only: bool,
) -> Option<Result<Value, CliError>> {
    let session = ACTIVE_SESSION.with(|slot| slot.borrow().clone())?;
    Some(session.invoke(root, build_id, native, operation, args, read_only))
}

pub(super) fn invalidate_active(root: &Path) {
    if let Some(session) = ACTIVE_SESSION.with(|slot| slot.borrow().clone()) {
        session.invalidate(root);
    }
}

enum IncomingLine {
    Bytes(Vec<u8>),
    TooLarge,
}

/// Child-side line-delimited JSON loop for `project-operation-worker --parent-watch`.
/// Stdin EOF terminates the worker immediately even if a request is in flight.
pub(crate) fn worker(
    root: &Path,
    factory: Option<engine_runtime::ApplicationFactory>,
) -> Result<Value, CliError> {
    let (tx, rx) = mpsc::sync_channel::<IncomingLine>(0);
    thread::Builder::new()
        .name("operation-session-parent-watch".into())
        .spawn(move || {
            let stdin = io::stdin();
            let mut input = stdin.lock();
            loop {
                let mut bytes = Vec::new();
                let count = match Read::by_ref(&mut input)
                    .take(MAX_REQUEST_LINE_BYTES.saturating_add(1))
                    .read_until(b'\n', &mut bytes)
                {
                    Ok(0) | Err(_) => std::process::exit(74),
                    Ok(count) => count,
                };
                let message = if count as u64 > MAX_REQUEST_LINE_BYTES {
                    if !bytes.ends_with(b"\n") {
                        loop {
                            let mut discard = Vec::new();
                            match Read::by_ref(&mut input)
                                .take(64 * 1024)
                                .read_until(b'\n', &mut discard)
                            {
                                Ok(0) | Err(_) => std::process::exit(74),
                                Ok(_) if discard.ends_with(b"\n") => break,
                                Ok(_) => {}
                            }
                        }
                    }
                    IncomingLine::TooLarge
                } else {
                    IncomingLine::Bytes(bytes)
                };
                if tx.send(message).is_err() {
                    return;
                }
            }
        })
        .map_err(|e| CliError::new("operation_session_protocol", e.to_string(), json!({})))?;

    if let Some(factory) = factory {
        engine_runtime::install_application(factory).map_err(crate::runtime_error)?;
    }
    IN_SUPERVISED_WORKER.store(true, Ordering::Release);

    let stdout = io::stdout();
    let mut output = BufWriter::with_capacity(64 * 1024, stdout.lock());
    writeln!(
        output,
        "{}",
        json!({"ready": true, "protocol": PROTOCOL_VERSION})
    )
    .and_then(|()| output.flush())
    .map_err(|e| CliError::new("operation_session_protocol", e.to_string(), json!({})))?;

    for message in rx {
        let reply = match message {
            IncomingLine::TooLarge => Err(CliError::new(
                "size_limit",
                "Bridge request too large",
                json!({"maximum": MAX_REQUEST_LINE_BYTES}),
            )),
            IncomingLine::Bytes(line) => handle_request_line(root, &line),
        };
        let encoded_len = match &reply {
            Ok(result) => crate::store::json_byte_len(&OkReply { ok: true, result })?,
            Err(error) => crate::store::json_byte_len(&ErrReply { ok: false, error })?,
        };
        let write_result = if encoded_len as u64 > MAX_REPLY_LINE_BYTES {
            let oversize = CliError::new(
                "size_limit",
                "Project operation response exceeds 128 MiB",
                json!({"maximum": MAX_REPLY_LINE_BYTES}),
            );
            serde_json::to_writer(
                &mut output,
                &ErrReply {
                    ok: false,
                    error: &oversize,
                },
            )
            .map_err(io::Error::other)
            .and_then(|()| output.write_all(b"\n"))
            .and_then(|()| output.flush())
        } else {
            let write_json = match &reply {
                Ok(result) => serde_json::to_writer(&mut output, &OkReply { ok: true, result }),
                Err(error) => serde_json::to_writer(&mut output, &ErrReply { ok: false, error }),
            };
            write_json
                .map_err(io::Error::other)
                .and_then(|()| output.write_all(b"\n"))
                .and_then(|()| output.flush())
        };
        if write_result.is_err() {
            break;
        }
    }
    Ok(Value::Null)
}

fn handle_request_line(root: &Path, line: &[u8]) -> Result<Value, CliError> {
    let request: IncomingRequest<'_> = serde_json::from_slice(line)
        .map_err(|e| CliError::new("invalid_request", e.to_string(), json!({})))?;
    let operation = request
        .operation
        .ok_or_else(|| CliError::new("invalid_request", "Missing operation", json!({})))?;
    let raw_args = request.args.map_or(&b"{}"[..], |raw| raw.get().as_bytes());
    super::execute_bridge_bytes(root, &operation, raw_args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_bounded_line_enforces_size_limit_and_eof() {
        let mut empty = io::Cursor::new(Vec::<u8>::new());
        assert!(read_bounded_line(&mut empty, 16).unwrap().is_none());

        let mut ok = io::Cursor::new(b"{\"ok\":true}\n".to_vec());
        assert_eq!(
            read_bounded_line(&mut ok, 16).unwrap().unwrap(),
            b"{\"ok\":true}\n"
        );

        let mut too_big = io::Cursor::new(b"01234567890123456789\n".to_vec());
        let err = read_bounded_line(&mut too_big, 10).unwrap_err();
        assert_eq!(err.code, "size_limit");
    }

    #[test]
    fn with_active_restores_previous_session_on_unwind() {
        let outer = OperationSession::new();
        let inner = OperationSession::new();
        assert!(ACTIVE_SESSION.with(|slot| slot.borrow().is_none()));
        outer.with_active(|| {
            assert!(ACTIVE_SESSION.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .is_some_and(|s| Arc::ptr_eq(s, &outer))
            }));
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                inner.with_active(|| {
                    assert!(ACTIVE_SESSION.with(|slot| {
                        slot.borrow()
                            .as_ref()
                            .is_some_and(|s| Arc::ptr_eq(s, &inner))
                    }));
                    panic!("simulated failure");
                });
            }));
            assert!(panicked.is_err());
            assert!(ACTIVE_SESSION.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .is_some_and(|s| Arc::ptr_eq(s, &outer))
            }));
        });
        assert!(ACTIVE_SESSION.with(|slot| slot.borrow().is_none()));
    }

    #[test]
    fn transport_failure_classification_excludes_application_errors() {
        assert!(is_transport_failure(&CliError::new(
            "application_protocol",
            "eof",
            json!({})
        )));
        assert!(is_transport_failure(&CliError::new(
            "application_input",
            "broken pipe",
            json!({})
        )));
        assert!(!is_transport_failure(&CliError::new(
            "revision_conflict",
            "stale",
            json!({})
        )));
        assert!(!is_transport_failure(&CliError::new(
            "unknown_operation",
            "bad op",
            json!({})
        )));
    }

    #[test]
    fn active_session_feedback_preflights_manifest_and_invalidate_clears_slot() {
        let dir = tempfile::tempdir().unwrap();
        let project = crate::project::Project::open(dir.path()).unwrap();
        let session = OperationSession::new();
        let scenario: crate::scenario::ScenarioRequest = serde_json::from_value(json!({
            "path": "main.scene.json",
            "ticks": 1,
            "assertions": [{"path": "/tick", "op": "eq", "value": 1}]
        }))
        .unwrap();
        let err = session
            .with_active(|| {
                crate::toolchain::feedback::run(
                    &project,
                    crate::toolchain::feedback::FeedbackRequest {
                        scenario: scenario.clone(),
                        captures: vec![],
                        timeout_ms: 1000,
                        validation: engine_core::ValidationPolicy::Full,
                    },
                )
            })
            .unwrap_err();
        assert_eq!(err.code, "feedback_requires_manifest");
        assert!(!dir.path().join(".engine").exists());
        assert!(!session.has_feedback_session(dir.path()));

        let batch_err = session
            .with_active(|| {
                crate::toolchain::feedback::run_batch(
                    &project,
                    crate::toolchain::feedback::FeedbackBatchRequest {
                        cases: vec![crate::toolchain::feedback::FeedbackCase {
                            id: "case-1".into(),
                            scenario: scenario.clone(),
                        }],
                        timeout_ms: 1000,
                        validation: engine_core::ValidationPolicy::Full,
                        compact_passing: true,
                    },
                )
            })
            .unwrap_err();
        assert_eq!(batch_err.code, "feedback_requires_manifest");
        assert!(!dir.path().join(".engine").exists());

        // Populate a feedback session slot and verify invalidate() removes it cleanly.
        {
            let key = canonical_key(dir.path());
            let mut feedback = session.feedback_sessions.lock().unwrap();
            let entry = Arc::new(Mutex::new(
                super::super::feedback::session::Session::default(),
            ));
            assert!(!entry.lock().unwrap().has_cached_artifact());
            feedback.insert(key, entry);
        }
        assert!(session.has_feedback_session(dir.path()));
        session.invalidate(dir.path());
        assert!(!session.has_feedback_session(dir.path()));
    }

    #[test]
    fn incoming_request_borrows_raw_args_without_dom_roundtrip() {
        let line = br#"{"operation":"project_query","args":{"kind":"entities","limit":10}}"#;
        let parsed: IncomingRequest<'_> = serde_json::from_slice(line).unwrap();
        assert_eq!(parsed.operation.as_deref(), Some("project_query"));
        assert_eq!(
            parsed.args.unwrap().get(),
            r#"{"kind":"entities","limit":10}"#
        );

        let missing_args = br#"{"operation":"schema"}"#;
        let parsed: IncomingRequest<'_> = serde_json::from_slice(missing_args).unwrap();
        assert_eq!(parsed.operation.as_deref(), Some("schema"));
        assert!(parsed.args.is_none());
    }
}
