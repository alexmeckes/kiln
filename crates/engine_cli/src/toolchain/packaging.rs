//! Overlap independent bindgen work with native compilation. The staging owner
//! cannot publish or remove the directory until the worker has settled.
use super::{CliError, PhaseProgress};
use serde_json::json;

pub(super) fn with_native<T>(
    package: impl FnOnce() -> Result<(), CliError> + Send,
    native: impl FnOnce() -> Result<T, CliError>,
) -> Result<T, CliError> {
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .name("build-packaging".into())
            .spawn_scoped(scope, package)
            .map_err(|error| {
                CliError::new("packaging_worker_failed", error.to_string(), json!({}))
            })?;
        // Retain the native result without `?`: even a rejected factory or a
        // compiler failure must join bindgen before staging cleanup can begin.
        let native_result = native();
        let _joining = PhaseProgress::start("package_join");
        let package_result = worker.join().unwrap_or_else(|_| {
            Err(CliError::new(
                "packaging_worker_failed",
                "Packaging worker panicked; no publication was selected",
                json!({}),
            ))
        });
        // If both fail, preserve the native diagnostic and its compiler spans.
        native_result.and_then(|value| package_result.map(|()| value))
    })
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
}
