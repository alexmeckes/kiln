//! Read-only, exact-byte observations of a project's declared regression cases.
//!
//! Shared exact source pins for complete verification and bounded change plans.
//! Admission budgets belong to the consumer, not this source reader.
use crate::{CliError, scenario::ScenarioRequest};
use engine_cli_core::{confined_path, digest, read_bounded, relative_string};
use engine_cli_toolchain::{Manifest, ManifestRuntime};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::Path};

pub const MAX_SUITE_BYTES: usize = 8 * 1024 * 1024;
// Leave room for a publication conflict's nested cause and MCP's text plus
// structured envelopes within the public change-report limit.
pub const MAX_DIAGNOSTIC_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SuitePin {
    pub version: u32,
    pub suite_id: String,
    project_id: String,
    manifest: Option<PinnedSource>,
    pub scenarios: Vec<PinnedScenario>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PinnedSource {
    path: String,
    revision: String,
    source: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedScenario {
    pub name: String,
    document: PinnedSource,
    pub request: ScenarioRequest,
}

impl PinnedScenario {
    pub fn revision(&self) -> &str {
        &self.document.revision
    }

    pub fn path(&self) -> &str {
        &self.document.path
    }
}

#[derive(Serialize)]
struct SuiteIdentity<'a> {
    version: u32,
    project_id: &'a str,
    manifest: &'a Option<PinnedSource>,
    scenarios: &'a [PinnedScenario],
}

impl SuitePin {
    pub fn is_manifest(&self) -> bool {
        self.manifest.is_some()
    }

    /// Discovery omits source documents and action tapes; the complete inputs
    /// remain in the immutable plan when this observation is prepared.
    pub fn summary(&self) -> Value {
        json!({
            "suite_id": self.suite_id,
            "mode": if self.manifest.is_some() { "project" } else { "legacy" },
            "manifest_revision": self.manifest.as_ref().map(|source| &source.revision),
            "case_count": self.scenarios.len(),
            "total_ticks": self.scenarios.iter().map(|case| u64::from(case.request.ticks)).sum::<u64>(),
            "source_bytes": self.source_bytes(),
            "default_timeout_ms": crate::debug::types::timeout_default(),
            "cases": self.scenarios.iter().map(|case| json!({
                "name": case.name,
                "path": case.document.path,
                "revision": case.document.revision,
                "scene_path": case.request.path,
                "mode": case.request.mode,
                "ticks": case.request.ticks,
                "seed": case.request.seed,
                "action_frames": case.request.actions.len(),
                "device_frames": case.request.device_inputs.as_ref().map_or(0, Vec::len),
                "assertion_count": case.request.assertions.len(),
                "invariant_count": case.request.invariants.len(),
            })).collect::<Vec<_>>(),
        })
    }

    fn source_bytes(&self) -> usize {
        self.manifest.as_ref().map_or(0, |file| file.source.len())
            + self
                .scenarios
                .iter()
                .map(|case| case.document.source.len())
                .sum::<usize>()
    }
}

/// Read the declared suite without compiling, running startup, recovering
/// transactions or creating evidence directories. Call under the project's
/// observation guard when joining this data to other authored observations.
pub fn observe(root: &Path) -> Result<SuitePin, CliError> {
    observe_sources(root).map_err(bound_diagnostic)
}

pub fn observe_sources(root: &Path) -> Result<SuitePin, CliError> {
    read_suite(root, false)
}

/// Inspection can list scripted games without widening change-plan admission.
pub fn observe_declared(root: &Path) -> Result<SuitePin, CliError> {
    read_suite(root, true).map_err(bound_diagnostic)
}

fn read_suite(root: &Path, allow_scripted: bool) -> Result<SuitePin, CliError> {
    let root = fs::canonicalize(root).map_err(|error| CliError::io(root, error))?;
    let canonical_root = root
        .to_str()
        .ok_or_else(|| invalid("Project root must be Unicode", json!({"path":root})))?;
    let mut pin = SuitePin {
        version: 1,
        suite_id: String::new(),
        project_id: digest(canonical_root.as_bytes()),
        manifest: None,
        scenarios: Vec::new(),
    };
    let manifest_path = root.join("engine.toml");
    match fs::symlink_metadata(&manifest_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(CliError::io(&manifest_path, error)),
        Ok(_) => {
            let source = read_source(&root, "engine.toml", MAX_SUITE_BYTES)?;
            let manifest: Manifest = toml::from_str(&source.source).map_err(|error| {
                invalid(
                    "Invalid project manifest",
                    json!({"path":"engine.toml","cause":error.to_string()}),
                )
            })?;
            let scripted = allow_scripted && manifest.runtime == ManifestRuntime::Scripted;
            if manifest.format_version != 1
                || manifest.name.is_empty()
                || (!scripted && manifest.game_crate != "game")
                || manifest.tests.len() > 128
            {
                return Err(invalid(
                    "Expected a named version-1 project with at most 128 tests. Native suites require the game/ crate.",
                    json!({"path":"engine.toml"}),
                ));
            }
            pin.manifest = Some(source);
            let mut paths = BTreeSet::new();
            for (index, path) in manifest.tests.into_iter().enumerate() {
                if !paths.insert(path.clone()) {
                    return Err(invalid(
                        "Declared test paths must be unique",
                        json!({"path":path}),
                    ));
                }
                let document = read_source(&root, &path, MAX_SUITE_BYTES - pin.source_bytes())?;
                let value = engine_model::parse_unique_json(&document.source, MAX_SUITE_BYTES)
                    .map_err(|cause| {
                        invalid("Invalid scenario JSON", json!({"path":path,"cause":cause}))
                    })?;
                let request: ScenarioRequest = serde_json::from_value(value).map_err(|cause| {
                    invalid(
                        "Invalid scenario request",
                        json!({"path":path,"cause":cause.to_string()}),
                    )
                })?;
                require_canonical_path(&root, &request.path, true)?;
                pin.scenarios.push(PinnedScenario {
                    // Short reserved names cannot collide merely because two
                    // long paths share a truncated display suffix.
                    name: format!("project/{}", index + 1),
                    document,
                    request,
                });
            }
        }
    }
    let identity = SuiteIdentity {
        version: pin.version,
        project_id: &pin.project_id,
        manifest: &pin.manifest,
        scenarios: &pin.scenarios,
    };
    let (suite_id, len) = crate::store::json_digest_and_len(&identity)?;
    if len > MAX_SUITE_BYTES {
        return Err(CliError::new(
            "regression_suite_limit",
            "The complete pinned suite identity exceeds 8 MiB",
            json!({"bytes":len,"maximum_bytes":MAX_SUITE_BYTES}),
        ));
    }
    pin.suite_id = suite_id;
    Ok(pin)
}

fn require_canonical_path(
    root: &Path,
    relative: &str,
    allow_missing: bool,
) -> Result<std::path::PathBuf, CliError> {
    let path = confined_path(root, relative, allow_missing)?;
    if relative.contains('\\') || relative_string(root, &path)? != relative {
        return Err(invalid(
            "Suite paths must use canonical project-relative spelling",
            json!({"path":relative}),
        ));
    }
    Ok(path)
}

fn read_source(root: &Path, relative: &str, maximum: usize) -> Result<PinnedSource, CliError> {
    let path = require_canonical_path(root, relative, false)?;
    if !fs::metadata(&path)
        .map_err(|error| CliError::io(&path, error))?
        .is_file()
    {
        return Err(invalid(
            "Suite sources must be regular files",
            json!({"path":relative}),
        ));
    }
    let bytes = read_bounded(&path, maximum as u64)?;
    let revision = digest(&bytes);
    let source = String::from_utf8(bytes).map_err(|cause| {
        invalid(
            "Suite sources must be UTF-8",
            json!({"path":relative,"cause":cause.to_string()}),
        )
    })?;
    Ok(PinnedSource {
        path: relative.into(),
        revision,
        source,
    })
}

fn invalid(message: &str, details: Value) -> CliError {
    CliError::new("invalid_regression_suite", message, details)
}

/// Source parsers and filesystem helpers can echo an entire source token or
/// path. Bound every discovery failure at the boundary, keeping ordinary
/// diagnostics exact and identifying the complete omitted diagnostic by hash.
pub fn bound_diagnostic(error: CliError) -> CliError {
    let original = serde_json::to_string(&error).expect("Suite errors contain serializable JSON");
    if original.len() <= MAX_DIAGNOSTIC_BYTES {
        return error;
    }
    let mut details = json!({
        "truncated":true,
        "original_bytes":original.len(),
        "original_sha256":digest(original.as_bytes()),
        "maximum_bytes":MAX_DIAGNOSTIC_BYTES,
        "preview":original.chars().take(512).collect::<String>(),
    });
    if let Some(path) = error.details.get("path").and_then(Value::as_str)
        && path.len() <= 1024
    {
        details["path"] = json!(path);
    }
    CliError::new(
        &error.code.chars().take(128).collect::<String>(),
        error.message.chars().take(1024).collect::<String>(),
        details,
    )
}
