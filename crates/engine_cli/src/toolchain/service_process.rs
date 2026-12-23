pub(super) use engine_cli_toolchain::service_process::{
    NetworkServiceOptions, ServiceChild, ServiceMode, ServiceRequest,
};

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;
    #[cfg(unix)]
    use std::io::{self, Write};
    use std::path::Path;
    #[cfg(unix)]
    use std::process::{Command, Stdio};
    #[cfg(unix)]
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    #[cfg(unix)]
    const ISOLATED: &str = "ENGINE_SERVICE_CHILD_TEST_ISOLATED";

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
        let mut child =
            ServiceChild::spawn_command(command, ServiceMode::Serve, ReadyWriter(ready_sender))
                .unwrap();
        assert_eq!(
            ready_receiver.recv_timeout(Duration::from_secs(5)).unwrap(),
            b"service_wait_ready\n"
        );
        let (exit_sender, exit_receiver) = mpsc::channel();
        let waiter = thread::spawn(move || {
            let status = child.wait().unwrap().status();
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
}
