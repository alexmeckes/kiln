//! Overlap independent bindgen and compilation work. The staging owner
//! cannot publish or remove the directory until every worker has settled.
use super::{CliError, PhaseProgress};
use serde_json::json;

/// Run `background` on a scoped worker thread and `foreground` on the current
/// thread, always joining the worker before returning either result.
pub(super) fn join_pair<A: Send, B>(
    worker_name: &str,
    background: impl FnOnce() -> Result<A, CliError> + Send,
    foreground: impl FnOnce() -> Result<B, CliError>,
) -> (Result<A, CliError>, Result<B, CliError>) {
    std::thread::scope(|scope| {
        let worker = match std::thread::Builder::new()
            .name(worker_name.into())
            .spawn_scoped(scope, background)
        {
            Ok(handle) => handle,
            Err(error) => {
                let err = CliError::new("packaging_worker_failed", error.to_string(), json!({}));
                return (Err(err), foreground());
            }
        };
        // Retain the foreground result without `?`: even a rejected factory or a
        // compiler failure must join the background worker before staging cleanup.
        let fg_result = foreground();
        let _joining = PhaseProgress::start("package_join");
        let bg_result = worker.join().unwrap_or_else(|_| {
            Err(CliError::new(
                "packaging_worker_failed",
                "Packaging worker panicked; no publication was selected",
                json!({}),
            ))
        });
        (bg_result, fg_result)
    })
}

pub(super) fn with_native<T>(
    package: impl FnOnce() -> Result<(), CliError> + Send,
    native: impl FnOnce() -> Result<T, CliError>,
) -> Result<T, CliError> {
    let (package_result, native_result) = join_pair("build-packaging", package, native);
    // If both fail, preserve the native diagnostic and its compiler spans.
    native_result.and_then(|value| package_result.map(|()| value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    };
    use std::time::Duration;

    fn failure(code: &str) -> CliError {
        CliError::new(code, "test failure", json!({}))
    }

    #[test]
    fn native_and_packaging_make_progress_before_either_completes() {
        let (started, observed) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let value = with_native(
            move || {
                started.send(()).unwrap();
                released.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(())
            },
            || {
                observed.recv_timeout(Duration::from_secs(5)).unwrap();
                release.send(()).unwrap();
                Ok(42)
            },
        )
        .unwrap();
        assert_eq!(value, 42);
    }

    #[test]
    fn native_failure_waits_for_packaging_and_keeps_its_diagnostic() {
        let (release, released) = mpsc::channel();
        let settled = AtomicBool::new(false);
        let worker_settled = &settled;
        let error = with_native(
            move || {
                released.recv_timeout(Duration::from_secs(5)).unwrap();
                worker_settled.store(true, Ordering::SeqCst);
                Err(failure("bindgen_failed"))
            },
            || {
                release.send(()).unwrap();
                Err::<(), _>(failure("native_failed"))
            },
        )
        .unwrap_err();
        assert!(settled.load(Ordering::SeqCst));
        assert_eq!(error.code, "native_failed");
    }

    #[test]
    fn packaging_failure_and_panic_cannot_publish_native_success() {
        assert_eq!(
            with_native(|| Err(failure("bindgen_failed")), || Ok(42))
                .unwrap_err()
                .code,
            "bindgen_failed"
        );
        assert_eq!(
            with_native(|| panic!("worker fault"), || Ok(42))
                .unwrap_err()
                .code,
            "packaging_worker_failed"
        );
    }

    #[test]
    fn join_pair_runs_concurrently_and_returns_both_outcomes() {
        let (started, observed) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let (bg, fg) = join_pair(
            "test-wasm",
            move || {
                started.send(()).unwrap();
                released.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok("wasm_ok")
            },
            || {
                observed.recv_timeout(Duration::from_secs(5)).unwrap();
                release.send(()).unwrap();
                Ok("native_ok")
            },
        );
        assert_eq!(bg.unwrap(), "wasm_ok");
        assert_eq!(fg.unwrap(), "native_ok");

        let (bg_err, fg_err) = join_pair(
            "test-both-fail",
            || Err::<(), _>(failure("wasm_failed")),
            || Err::<(), _>(failure("native_failed")),
        );
        assert_eq!(bg_err.unwrap_err().code, "wasm_failed");
        assert_eq!(fg_err.unwrap_err().code, "native_failed");
    }
}
