//! Explicit, bounded request stream. Only a verified build and its supervised
//! process survive between requests; scene preparation and simulation never do.
mod process;
#[cfg(feature = "full-cli")]
pub(super) use process::Resident;
pub(crate) use process::worker;

#[cfg(feature = "full-cli")]
use super::{
    ExecutionOptions, FeedbackCase, FeedbackRequest, execute_build, validate_timeout,
    validate_validation,
};
use crate::CliError;
#[cfg(feature = "full-cli")]
use crate::{
    project::Project,
    store::MAX_DOCUMENT_BYTES,
    toolchain::{guard_build_selection, manifest, native_build},
};
#[cfg(feature = "full-cli")]
use serde::Serialize;
#[cfg(feature = "full-cli")]
use serde_json::Value;
use serde_json::json;
#[cfg(feature = "full-cli")]
use std::{
    io::{self, BufRead, BufWriter, Read, Write},
    path::Path,
    time::Instant,
};

#[cfg(feature = "full-cli")]
pub(crate) struct FeedbackCasesRequest {
    pub(crate) cases: Vec<FeedbackCase>,
    pub(crate) timeout_ms: u64,
    pub(crate) batch: bool,
    pub(crate) compact_passing: bool,
    pub(crate) captures: Vec<super::FeedbackCapture>,
    pub(crate) validation: engine_core::ValidationPolicy,
}

#[cfg(feature = "full-cli")]
#[derive(Serialize)]
struct OkReply<'a> {
    ok: bool,
    result: &'a Value,
}

#[cfg(feature = "full-cli")]
#[derive(Serialize)]
struct ErrReply<'a> {
    ok: bool,
    error: &'a CliError,
}

#[cfg(feature = "full-cli")]
const MAX_REQUESTS: usize = 64;

#[cfg(feature = "full-cli")]
pub(crate) fn run(path: &Path) -> Result<Value, CliError> {
    let project = Project::open(path)?;
    let mut session = Session::default();
    let (tx, rx) = std::sync::mpsc::sync_channel(0);
    std::thread::Builder::new()
        .name("feedback-session-input".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            loop {
                let mut line = Vec::new();
                let next = stdin
                    .by_ref()
                    .take(MAX_DOCUMENT_BYTES + 1)
                    .read_until(b'\n', &mut line)
                    .map_err(protocol)
                    .and_then(|_| {
                        if line.len() as u64 > MAX_DOCUMENT_BYTES {
                            Err(protocol("Request line exceeds 16 MiB"))
                        } else {
                            Ok(line)
                        }
                    });
                if matches!(&next, Ok(line) if line.is_empty()) {
                    break;
                }
                let failed = next.is_err();
                if tx.send(next).is_err() || failed {
                    break;
                }
            }
        })
        .map_err(protocol)?;
    let stdout = io::stdout();
    let mut stdout = BufWriter::with_capacity(64 * 1024, stdout.lock());
    for _ in 0..MAX_REQUESTS {
        let Ok(line) = rx.recv_timeout(std::time::Duration::from_secs(120)) else {
            break;
        };
        let line = line?;
        let result = serde_json::from_slice(&line)
            .map_err(|e| CliError::new("invalid_request", e.to_string(), json!({})))
            .and_then(|request| session.check(&project, request));
        match &result {
            Ok(value) => serde_json::to_writer(
                &mut stdout,
                &OkReply {
                    ok: true,
                    result: value,
                },
            ),
            Err(error) => serde_json::to_writer(&mut stdout, &ErrReply { ok: false, error }),
        }
        .map_err(crate::serialization_error)?;
        stdout
            .write_all(b"\n")
            .and_then(|()| stdout.flush())
            .map_err(protocol)?;
    }
    Ok(Value::Null)
}

fn protocol(error: impl std::fmt::Display) -> CliError {
    CliError::new("feedback_session_protocol", error.to_string(), json!({}))
}

#[cfg(feature = "full-cli")]
#[derive(Default)]
pub(crate) struct Session {
    artifact: Option<(native_build::NativeArtifact, native_build::NativeUse)>,
    resident: Resident,
}

#[cfg(feature = "full-cli")]
impl Session {
    #[cfg(test)]
    pub(crate) fn has_cached_artifact(&self) -> bool {
        self.artifact.is_some()
    }

    fn check(&mut self, project: &Project, request: FeedbackRequest) -> Result<Value, CliError> {
        validate_validation(request.validation, [&request.scenario])?;
        validate_timeout(request.timeout_ms)?;
        crate::scenario::validate_request(&request.scenario)?;
        super::capture::validate(&request.captures, request.scenario.ticks)?;
        let mut result = self.check_cases(
            project,
            FeedbackCasesRequest {
                cases: vec![FeedbackCase {
                    id: "scenario".into(),
                    scenario: request.scenario,
                }],
                timeout_ms: request.timeout_ms,
                batch: false,
                compact_passing: false,
                captures: request.captures,
                validation: request.validation,
            },
        )?;
        result["scope"] = json!("native_feedback_session");
        Ok(result)
    }

    pub(crate) fn check_cases(
        &mut self,
        project: &Project,
        request: FeedbackCasesRequest,
    ) -> Result<Value, CliError> {
        let FeedbackCasesRequest {
            cases,
            timeout_ms,
            batch,
            compact_passing,
            captures,
            validation,
        } = request;
        super::require_manifest(project)?;
        let purpose = if !captures.is_empty() {
            native_build::NativeUse::Capture
        } else if cases.iter().any(|case| case.scenario.platform.is_some()) {
            native_build::NativeUse::FeedbackPlatform
        } else {
            native_build::NativeUse::Feedback
        };
        let started = Instant::now();
        let guard = guard_build_selection(project.root())?;
        let current = match &self.artifact {
            Some((pin, admitted))
                if (purpose == native_build::NativeUse::Feedback
                    || (purpose == native_build::NativeUse::FeedbackPlatform
                        && matches!(
                            admitted,
                            native_build::NativeUse::FeedbackPlatform
                                | native_build::NativeUse::Capture
                        ))
                    || *admitted == purpose)
                    && pin.sources.inputs.boundary.fallback_reasons.is_empty() =>
            {
                let (manifest_root, manifest) = manifest(project.root())?;
                pin.root == manifest_root
                    && pin.sources.same_sdk(&manifest)
                    && super::verify_build_boundary(
                        pin.publication_id.is_some(),
                        || pin.sources.verify(),
                        || pin.verify_publication(),
                    )
                    .is_ok()
            }
            _ => false,
        };
        // A pre-admission change goes through normal Cargo resolution. An error
        // after callbacks start must never cause a transparent second execution.
        let (_guard, artifact, admitted) = if current {
            let (mut pin, admitted) = self.artifact.take().expect("verified build");
            pin.resolution_ms = 0.;
            pin.native_ms = 0.;
            pin.integrity_ms = started.elapsed().as_secs_f64() * 1000.;
            pin.cargo_output = Value::Null;
            pin.build_cache_seed =
                json!({"status":"not_needed","reason":"verified_session_reused"});
            (guard, pin, admitted)
        } else {
            self.artifact = None;
            self.resident = Resident::default();
            let build = native_build::prepare_with_guard(project.root(), None, guard, purpose)?;
            (build._selection, build.artifact, purpose)
        };
        let result = execute_build(
            &artifact,
            cases,
            ExecutionOptions {
                batch,
                compact_passing,
                captures,
                timeout_ms,
                validation,
            },
            started,
            Some(&mut self.resident),
        );
        match result {
            Ok(mut result) => {
                if current {
                    result["build_route"] = json!("reused");
                }
                if batch && compact_passing {
                    result["cases"] = super::compact_passing_cases(&result["cases"]);
                }
                self.artifact = Some((artifact, admitted));
                Ok(result)
            }
            Err(error) => {
                self.resident = Resident::default();
                Err(error)
            }
        }
    }
}
