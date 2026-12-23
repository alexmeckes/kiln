//! One request in flight. Pipe EOF terminates the game even inside a callback.
use super::{
    super::{WorkerRequest, execute_request, register_worker},
    protocol,
};
use crate::{
    CliError,
    debug::{types::MAX_SESSION_BYTES, worker::read_parent_watched_frame},
};
use serde_json::Value;
#[cfg(feature = "full-cli")]
use serde_json::json;
use std::{
    io::{self, Write},
    sync::mpsc,
    thread,
    time::Instant,
};
#[cfg(feature = "full-cli")]
use std::{
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

fn write_frame(writer: &mut impl Write, bytes: &[u8]) -> Result<(), CliError> {
    if bytes.len() as u64 > MAX_SESSION_BYTES {
        return Err(protocol("Frame exceeds 128 MiB"));
    }
    writer
        .write_all(&(bytes.len() as u64).to_le_bytes())
        .and_then(|()| writer.write_all(bytes))
        .and_then(|()| writer.flush())
        .map_err(protocol)
}

#[cfg(feature = "full-cli")]
#[derive(Default)]
pub(in crate::toolchain::feedback) struct Resident(Option<Connection>);

#[cfg(feature = "full-cli")]
struct Connection {
    path: PathBuf,
    child: Child,
    requests: mpsc::Sender<Vec<u8>>,
    replies: mpsc::Receiver<Result<Vec<u8>, CliError>>,
}

#[cfg(feature = "full-cli")]
impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(feature = "full-cli")]
impl Resident {
    #[cfg(target_os = "macos")]
    pub(in crate::toolchain::feedback) fn path(&self) -> Option<&Path> {
        self.0.as_ref().map(|c| c.path.as_path())
    }

    pub(in crate::toolchain::feedback) fn invoke(
        &mut self,
        path: &Path,
        request: &WorkerRequest,
        timeout_ms: u64,
    ) -> Result<Value, CliError> {
        if self.0.is_none() {
            self.0 = Some(Connection::start(path)?);
        }
        let connection = self.0.as_ref().expect("started resident");
        if connection.path != path {
            return Err(protocol("Verified worker path changed"));
        }
        let bytes = serde_json::to_vec(request).map_err(crate::serialization_error)?;
        connection.requests.send(bytes).map_err(protocol)?;
        let bytes = connection
            .replies
            .recv_timeout(Duration::from_millis(timeout_ms))
            .map_err(|cause| match cause {
                mpsc::RecvTimeoutError::Timeout => CliError::new(
                    "debug_timeout",
                    "Feedback session worker exceeded its deadline",
                    json!({"timeout_ms":timeout_ms}),
                ),
                mpsc::RecvTimeoutError::Disconnected => protocol("Feedback session worker exited"),
            })??;
        let result: Result<Value, Value> = serde_json::from_slice(&bytes).map_err(protocol)?;
        result.map_err(|e| {
            CliError::new(
                "debug_worker_rejected",
                "Game worker rejected the request",
                json!(e),
            )
        })
    }
}

#[cfg(feature = "full-cli")]
impl Connection {
    fn start(path: &Path) -> Result<Self, CliError> {
        let mut command = Command::new(path);
        command
            .args(["feedback-session-worker", "--parent-watch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        engine_cli_toolchain::dylib::apply_executable_library_path(&mut command, path);
        let mut child = command.spawn().map_err(|e| CliError::io(path, e))?;
        let mut input = child.stdin.take().expect("piped stdin");
        let mut output = child.stdout.take().expect("piped stdout");
        let (requests, rx) = mpsc::channel::<Vec<u8>>();
        let (tx, replies) = mpsc::channel();
        let connection = Self {
            path: path.to_owned(),
            child,
            requests,
            replies,
        };
        thread::Builder::new()
            .name("feedback-session-io".into())
            .spawn(move || {
                for bytes in rx {
                    let reply = write_frame(&mut input, &bytes)
                        .and_then(|()| read_parent_watched_frame(&mut output));
                    let failed = reply.is_err();
                    if tx.send(reply).is_err() || failed {
                        break;
                    }
                }
            })
            .map_err(protocol)?;
        Ok(connection)
    }
}

pub(crate) fn worker(
    factory: Option<engine_runtime::ApplicationFactory>,
) -> Result<Value, CliError> {
    let (tx, rx) = mpsc::sync_channel(0);
    thread::Builder::new()
        .name("feedback-session-parent-watch".into())
        .spawn(move || {
            let mut input = io::stdin().lock();
            while let Ok(frame) = read_parent_watched_frame(&mut input) {
                if tx.send(frame).is_err() {
                    return;
                }
            }
            std::process::exit(74);
        })
        .map_err(protocol)?;
    let mut observation = None;
    let mut first = true;
    for frame in rx {
        let request: WorkerRequest = serde_json::from_slice(&frame).map_err(protocol)?;
        let reply = (|| {
            super::super::validate_worker_request(&request)?;
            let started = Instant::now();
            let registration_ms = if first {
                register_worker(factory)?;
                first = false;
                started.elapsed().as_secs_f64() * 1000.
            } else {
                0.
            };
            execute_request(&request, &mut observation, registration_ms)
        })();
        let failed = reply.is_err();
        write_frame(
            &mut io::stdout().lock(),
            &serde_json::to_vec(&reply).map_err(crate::serialization_error)?,
        )?;
        if failed {
            break;
        }
    }
    Ok(Value::Null)
}
