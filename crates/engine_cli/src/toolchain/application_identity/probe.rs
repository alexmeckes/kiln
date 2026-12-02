//! A factory check owns one short-lived child and two bounded diagnostic tails.
use super::super::output::{CaptureBuffer, CapturedOutput};
use std::{
    io::{self, PipeReader, Read},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

const TAIL_BYTES: usize = 16 * 1024;
const DRAIN_AFTER_EXIT: Duration = Duration::from_millis(250);

pub(super) struct Report {
    pub status: ExitStatus,
    pub stdout: CapturedOutput,
    pub stderr: CapturedOutput,
    pub rejection: Option<&'static str>,
}

struct Stream {
    reader: PipeReader,
    tail: CaptureBuffer,
    finished: bool,
    error: Option<String>,
}

impl Stream {
    fn open() -> io::Result<(Self, Stdio)> {
        let (reader, writer) = io::pipe()?;
        #[cfg(unix)]
        {
            use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
            fcntl_setfl(&reader, fcntl_getfl(&reader)? | OFlags::NONBLOCK)?;
        }
        Ok((
            Self {
                reader,
                tail: CaptureBuffer::new(TAIL_BYTES),
                finished: false,
                error: None,
            },
            writer.into(),
        ))
    }

    /// Read one chunk so neither stream nor a continuously writing factory can
    /// starve the other pipe or postpone checking its deadline.
    fn poll(&mut self) -> bool {
        if self.finished {
            return false;
        }
        let mut bytes = [0; 8192];
        match read_available(&mut self.reader, &mut bytes) {
            Ok(0) => self.finished = true,
            Ok(count) => {
                self.tail.push(&bytes[..count]);
                return true;
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => {
                self.finished = true;
                self.error = Some(error.to_string());
            }
        }
        false
    }

    fn finish(self) -> CapturedOutput {
        self.tail.finish(self.error)
    }
}

#[cfg(unix)]
fn read_available(reader: &mut PipeReader, buffer: &mut [u8]) -> io::Result<usize> {
    reader.read(buffer)
}

#[cfg(windows)]
fn read_available(reader: &mut PipeReader, buffer: &mut [u8]) -> io::Result<usize> {
    use std::{ffi::c_void, os::windows::io::AsRawHandle, ptr::null_mut};
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn PeekNamedPipe(
            pipe: *mut c_void,
            buffer: *mut c_void,
            size: u32,
            read: *mut u32,
            available: *mut u32,
            left: *mut u32,
        ) -> i32;
    }
    let mut available = 0;
    // SAFETY: this is the sole owner/reader of the pipe handle. No synchronous
    // read can be pending on it, and the available count cannot be consumed by
    // another thread between the peek and read.
    let ok = unsafe {
        PeekNamedPipe(
            reader.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut available,
            null_mut(),
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::BrokenPipe {
            return Ok(0);
        }
        return Err(error);
    }
    if available == 0 {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    let count = buffer.len().min(available as usize);
    reader.read(&mut buffer[..count])
}

#[cfg(not(any(unix, windows)))]
fn read_available(_: &mut PipeReader, _: &mut [u8]) -> io::Result<usize> {
    Err(io::ErrorKind::Unsupported.into())
}

struct ProbeChild(Child);

impl ProbeChild {
    fn spawn(mut command: Command, stdout: Stdio, stderr: Stdio) -> io::Result<Self> {
        #[cfg(any(target_vendor = "apple", target_os = "linux"))]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        command
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .map(Self)
    }

    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    fn exited(&mut self) -> io::Result<bool> {
        use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
        let pid = Pid::from_child(&self.0);
        let flags = WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT | WaitIdOptions::EXITED;
        // Keep the leader waitable until group cleanup, so its numerical group
        // ID cannot be recycled if a descendant outlives the factory.
        match waitid(WaitId::Pid(pid), flags) {
            Ok(status) => Ok(status.is_some()),
            Err(rustix::io::Errno::INTR) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    fn exited(&mut self) -> io::Result<bool> {
        Ok(self.0.try_wait()?.is_some())
    }

    fn stop(&mut self) {
        #[cfg(any(target_vendor = "apple", target_os = "linux"))]
        {
            use rustix::process::{Pid, Signal, kill_process_group};
            let _ = kill_process_group(Pid::from_child(&self.0), Signal::KILL);
        }
        let _ = self.0.kill();
    }
}

pub(super) fn run(command: Command, timeout: Duration) -> io::Result<Report> {
    let (mut stdout, out) = Stream::open()?;
    let (mut stderr, err) = Stream::open()?;
    let mut child = ProbeChild::spawn(command, out, err)?;
    let started = Instant::now();
    let mut exit_seen = None;
    // After spawn, every exit through this loop goes through stop and wait.
    let outcome = loop {
        let out_read = stdout.poll();
        let err_read = stderr.poll();
        if stdout.error.is_some() || stderr.error.is_some() {
            break Ok(Some("read_error"));
        }
        if exit_seen.is_none() {
            match child.exited() {
                Ok(true) => exit_seen = Some(Instant::now()),
                Ok(false) => {}
                Err(error) => break Err(error),
            }
        }
        if let Some(exit) = exit_seen {
            if stdout.finished && stderr.finished {
                break Ok(None);
            }
            if exit.elapsed() >= DRAIN_AFTER_EXIT {
                break Ok(Some("output_deadline"));
            }
        } else if started.elapsed() >= timeout {
            break Ok(Some("timeout"));
        }
        if !out_read && !err_read {
            thread::sleep(Duration::from_millis(2));
        }
    };
    child.stop();
    let status = child.0.wait()?;
    Ok(Report {
        status,
        stdout: stdout.finish(),
        stderr: stderr.finish(),
        rejection: outcome?,
    })
}
