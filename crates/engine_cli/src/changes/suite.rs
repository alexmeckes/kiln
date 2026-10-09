//! Read-only, exact-byte observations of a project's declared regression cases.
//!
//! Scenario JSON is not ordinarily a compiled build input. Its own observation
//! must therefore survive preparation and be checked again before publication.
use super::{EvaluationCase, MAX_CASES, evaluation};
use crate::{
    CliError,
    project::{confined_path, relative_string},
    scenario::ScenarioRequest,
    store::{digest, read_bounded},
    toolchain::Manifest,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::Path};

pub(super) const MAX_SUITE_BYTES: usize = 8 * 1024 * 1024;
// Leave room for a publication conflict's nested cause and MCP's text plus
// structured envelopes within the public change-report limit.
const MAX_DIAGNOSTIC_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SuitePin {
    pub version: u32,
    pub suite_id: String,
    project_id: String,
    manifest: Option<PinnedSource>,
    scenarios: Vec<PinnedScenario>,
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
struct PinnedScenario {
    name: String,
    document: PinnedSource,
    request: ScenarioRequest,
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
                "assertion_count": case.request.assertions.len(),
            })).collect::<Vec<_>>(),
        })
    }

    /// Deadline selection can change cost, never which declared assertions or
    /// input frames execute. The enclosing candidate pins the selected deadline.
    pub fn cases(&self, timeout_ms: u64) -> Result<Vec<EvaluationCase>, CliError> {
        if !(100..=evaluation::MAX_TIMEOUT_MS).contains(&timeout_ms) {
            return Err(CliError::new(
                "invalid_timeout",
                "Each worker deadline must be 100–300000 milliseconds",
                json!({"timeout_ms":timeout_ms}),
            ));
        }
        let cases = self
            .scenarios
            .iter()
            .map(|case| EvaluationCase {
                name: case.name.clone(),
                scenario: case.request.clone(),
                invariants: Vec::new(),
                timeout_ms,
            })
            .collect::<Vec<_>>();
        // An empty declaration is legitimate; preparation must still require at
        // least one case after combining it with explicitly supplied extras.
        if !cases.is_empty() {
            evaluation::validate_cases(&cases)?;
        }
        Ok(cases)
    }

    /// Never replace a pin after a conflict. Invalid or missing current files
    /// are a changed decision basis just as much as well-formed new test data.
    pub fn verify_current(&self, root: &Path) -> Result<(), CliError> {
        match observe(root) {
            Ok(current) if current.suite_id == self.suite_id => Ok(()),
            Ok(current) => Err(CliError::new(
                "change_suite_conflict",
                "Declared regression sources changed; observe and prepare a new candidate",
                json!({"expected_suite_id":self.suite_id,"actual_suite_id":current.suite_id}),
            )),
            Err(cause) => Err(CliError::new(
                "change_suite_conflict",
                "Declared regression sources no longer match the prepared observation",
                json!({"expected_suite_id":self.suite_id,"cause":cause}),
            )),
        }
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
pub(super) fn observe(root: &Path) -> Result<SuitePin, CliError> {
    observe_sources(root).map_err(bound_diagnostic)
}

fn observe_sources(root: &Path) -> Result<SuitePin, CliError> {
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
            if manifest.format_version != 1
                || manifest.name.is_empty()
                || manifest.game_crate != "game"
                || manifest.tests.len() > 128
            {
                return Err(invalid(
                    "Expected a version-1 project manifest with a name, game/ crate and at most 128 declared tests",
                    json!({"path":"engine.toml"}),
                ));
            }
            if manifest.tests.len() > MAX_CASES {
                return Err(CliError::new(
                    "change_suite_limit",
                    "The complete declared suite exceeds the change-plan case limit; no tests were omitted",
                    json!({"declared_cases":manifest.tests.len(),"maximum_cases":MAX_CASES}),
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
    pin.cases(crate::debug::types::timeout_default())?;
    let identity = SuiteIdentity {
        version: pin.version,
        project_id: &pin.project_id,
        manifest: &pin.manifest,
        scenarios: &pin.scenarios,
    };
    let bytes = serde_json::to_vec(&identity).map_err(crate::serialization_error)?;
    if bytes.len() > MAX_SUITE_BYTES {
        return Err(CliError::new(
            "change_suite_limit",
            "The complete pinned suite identity exceeds 8 MiB",
            json!({"bytes":bytes.len(),"maximum_bytes":MAX_SUITE_BYTES}),
        ));
    }
    pin.suite_id = digest(&bytes);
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
    CliError::new("invalid_change_suite", message, details)
}

/// Source parsers and filesystem helpers can echo an entire source token or
/// path. Bound every discovery failure at the boundary, keeping ordinary
/// diagnostics exact and identifying the complete omitted diagnostic by hash.
fn bound_diagnostic(error: CliError) -> CliError {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(tests: &[&str]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("tests")).unwrap();
        write_manifest(root.path(), tests);
        for path in tests {
            fs::write(root.path().join(path), scenario(2).to_string()).unwrap();
        }
        root
    }

    fn write_manifest(root: &Path, tests: &[&str]) {
        let manifest = Manifest {
            format_version: 1,
            name: "Suite fixture".into(),
            entry_scene: "main.scene.json".into(),
            game_crate: "game".into(),
            engine_path: "../..".into(),
            tests: tests.iter().map(|path| (*path).into()).collect(),
        };
        fs::write(
            root.join("engine.toml"),
            toml::to_string(&manifest).unwrap(),
        )
        .unwrap();
    }

    fn scenario(ticks: u32) -> Value {
        json!({"path":"main.scene.json","ticks":ticks,"assertions":[{"path":"/tick","op":"eq","value":ticks}]})
    }

    #[test]
    fn discovery_is_read_only_compact_and_binds_the_canonical_project() {
        let root = fixture(&["tests/first.json", "tests/second.json"]);
        let pin = observe(root.path()).unwrap();
        let summary = pin.summary();
        assert_eq!(summary["case_count"], 2);
        assert_eq!(summary["total_ticks"], 4);
        assert_eq!(summary["cases"][0]["name"], "project/1");
        assert_eq!(summary["cases"][0]["path"], "tests/first.json");
        assert!(summary["cases"][0].get("actions").is_none());
        assert!(!root.path().join(".engine").exists());
        assert_eq!(
            observe(&root.path().join(".")).unwrap().suite_id,
            pin.suite_id
        );
        let other = fixture(&["tests/first.json", "tests/second.json"]);
        assert_ne!(observe(other.path()).unwrap().suite_id, pin.suite_id);
        pin.verify_current(root.path()).unwrap();
    }

    #[test]
    fn exact_bytes_order_and_manifest_absence_participate_in_identity() {
        let root = fixture(&["tests/first.json", "tests/second.json"]);
        let original = observe(root.path()).unwrap();
        fs::write(
            root.path().join("tests/first.json"),
            format!("{}\n", scenario(2)),
        )
        .unwrap();
        let whitespace = observe(root.path()).unwrap();
        assert_ne!(original.suite_id, whitespace.suite_id);
        assert_eq!(
            original.verify_current(root.path()).unwrap_err().code,
            "change_suite_conflict"
        );
        write_manifest(root.path(), &["tests/second.json", "tests/first.json"]);
        let reordered = observe(root.path()).unwrap();
        assert_ne!(whitespace.suite_id, reordered.suite_id);
        let manifest_path = root.path().join("engine.toml");
        let source = fs::read_to_string(&manifest_path).unwrap();
        fs::write(&manifest_path, format!("{source}\n# retained comment\n")).unwrap();
        assert_ne!(observe(root.path()).unwrap().suite_id, reordered.suite_id);
        fs::remove_file(manifest_path).unwrap();
        let legacy = observe(root.path()).unwrap();
        assert_eq!(legacy.summary()["mode"], "legacy");
        assert!(legacy.cases(5000).unwrap().is_empty());
        write_manifest(root.path(), &[]);
        let empty = observe(root.path()).unwrap();
        assert_ne!(legacy.suite_id, empty.suite_id);
        assert_eq!(empty.summary()["mode"], "project");
        assert!(empty.cases(5000).unwrap().is_empty());
    }

    #[test]
    fn invalid_current_sources_are_conflicts_and_never_refreshed_pins() {
        let root = fixture(&["tests/case.json"]);
        let pin = observe(root.path()).unwrap();
        let original_id = pin.suite_id.clone();
        fs::write(root.path().join("tests/case.json"), "{").unwrap();
        let error = pin.verify_current(root.path()).unwrap_err();
        assert_eq!(error.code, "change_suite_conflict");
        assert_eq!(error.details["cause"]["code"], "invalid_change_suite");
        fs::remove_file(root.path().join("tests/case.json")).unwrap();
        assert_eq!(
            pin.verify_current(root.path()).unwrap_err().code,
            "change_suite_conflict"
        );
        assert_eq!(pin.suite_id, original_id);
    }

    #[test]
    fn diagnostic_bounds_preserve_successful_pins_and_ordinary_errors_exactly() {
        let root = fixture(&["tests/case.json"]);
        assert_eq!(
            serde_json::to_vec(&observe_sources(root.path()).unwrap()).unwrap(),
            serde_json::to_vec(&observe(root.path()).unwrap()).unwrap(),
        );
        fs::write(root.path().join("tests/case.json"), "{").unwrap();
        let original = observe_sources(root.path()).unwrap_err();
        let project = crate::project::Project::open(root.path()).unwrap();
        let error = project
            .change(super::super::ChangeRequest::Suite)
            .unwrap_err();
        assert_eq!(
            serde_json::to_vec(&error).unwrap(),
            serde_json::to_vec(&original).unwrap(),
        );
        assert!(!root.path().join(".engine").exists());
    }

    #[test]
    fn oversized_source_diagnostics_are_bounded_through_public_and_mcp_discovery() {
        for source_kind in [
            "scenario_key",
            "manifest_key",
            "declared_path",
            "scene_path",
        ] {
            let root = fixture(&["tests/case.json"]);
            let pin = observe(root.path()).unwrap();
            let large_token = "x".repeat(300_000);
            match source_kind {
                "scenario_key" => {
                    let mut value = scenario(2);
                    value[format!("unexpected_{large_token}")] = Value::Null;
                    fs::write(root.path().join("tests/case.json"), value.to_string()).unwrap();
                }
                "manifest_key" => {
                    let path = root.path().join("engine.toml");
                    let original = fs::read_to_string(&path).unwrap();
                    fs::write(
                        path,
                        format!("{original}\nunexpected_{large_token} = true\n"),
                    )
                    .unwrap();
                }
                "declared_path" => write_manifest(root.path(), &[&format!("../{large_token}")]),
                "scene_path" => {
                    let mut value = scenario(2);
                    value["path"] = json!(format!("../{large_token}"));
                    fs::write(root.path().join("tests/case.json"), value.to_string()).unwrap();
                }
                _ => unreachable!(),
            }
            let original = observe_sources(root.path()).unwrap_err();
            let original_bytes = serde_json::to_vec(&original).unwrap();
            assert!(
                original_bytes.len() > super::super::MAX_REPORT_BYTES,
                "{source_kind}"
            );

            let project = crate::project::Project::open(root.path()).unwrap();
            let error = project
                .change(super::super::ChangeRequest::Suite)
                .unwrap_err();
            assert_eq!(error.code, original.code);
            assert_eq!(error.message, original.message);
            assert_eq!(error.details["truncated"], true);
            assert_eq!(error.details["original_bytes"], original_bytes.len());
            assert_eq!(error.details["original_sha256"], digest(&original_bytes));
            if matches!(source_kind, "scenario_key" | "manifest_key") {
                assert_eq!(error.details["path"], original.details["path"]);
            }
            assert!(serde_json::to_vec(&error).unwrap().len() <= MAX_DIAGNOSTIC_BYTES);
            let envelope = json!({"ok":false,"error":error});
            assert!(
                serde_json::to_vec_pretty(&envelope).unwrap().len()
                    < super::super::MAX_REPORT_BYTES
            );

            let mut mcp = crate::mcp::McpAdapter::new(root.path(), root.path()).unwrap();
            mcp.handle(json!({"jsonrpc":"2.0","id":1,"method":"initialize",
                "params":{"protocolVersion":"2025-11-25"}}))
                .unwrap();
            mcp.handle(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
            let reply = mcp
                .handle(json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
                "params":{"name":"engine_change","arguments":{"request":{"operation":"suite"}}}}))
                .unwrap();
            assert_eq!(reply["result"]["isError"], true);
            assert_eq!(reply["result"]["structuredContent"], envelope);
            assert!(serde_json::to_vec(&reply).unwrap().len() <= super::super::MAX_REPORT_BYTES);

            let conflict = pin.verify_current(root.path()).unwrap_err();
            assert_eq!(conflict.code, "change_suite_conflict");
            assert_eq!(conflict.details["cause"], envelope["error"]);
            assert!(serde_json::to_vec(&conflict).unwrap().len() <= super::super::MAX_REPORT_BYTES);
            assert!(!root.path().join(".engine").exists());
        }
    }

    #[test]
    fn oversized_diagnostic_fields_stay_bounded_after_unicode_and_json_escaping() {
        for character in ['界', '🦀', '\0', '"', '\\'] {
            let text = character.to_string().repeat(300_000);
            let path = "\0".repeat(1024);
            let original = CliError::new(&text, &text, json!({"path":path}));
            let original_bytes = serde_json::to_vec(&original).unwrap();
            let error = bound_diagnostic(original);
            assert_eq!(error.code, text.chars().take(128).collect::<String>());
            assert_eq!(error.message, text.chars().take(1024).collect::<String>());
            assert_eq!(error.details["path"], path);
            assert_eq!(error.details["truncated"], true);
            assert_eq!(error.details["original_bytes"], original_bytes.len());
            assert_eq!(error.details["original_sha256"], digest(&original_bytes));
            assert!(serde_json::to_vec(&error).unwrap().len() <= MAX_DIAGNOSTIC_BYTES);
        }
    }

    #[test]
    fn strict_scenario_parsing_rejects_duplicates_unknown_fields_and_invalid_inputs() {
        let root = fixture(&["tests/case.json"]);
        let path = root.path().join("tests/case.json");
        for source in [
            r#"{"path":"main.scene.json","ticks":1,"ticks":2,"assertions":[{"path":"/tick","op":"eq","value":1}]}"#.to_owned(),
            { let mut value = scenario(2); value["unknown"] = json!(true); value.to_string() },
            { let mut value = scenario(2); value["assertions"] = json!([]); value.to_string() },
            { let mut value = scenario(2); value["seed"] = json!(u64::from(u32::MAX) + 1); value.to_string() },
            { let mut value = scenario(0); value["actions"] = json!([{"actions":{}}]); value.to_string() },
            { let mut value = scenario(2); value["path"] = json!("./main.scene.json"); value.to_string() },
        ] {
            fs::write(&path, source).unwrap();
            assert!(observe(root.path()).is_err());
        }
    }

    #[test]
    fn declared_assertions_reject_json_numbers_outside_the_wire_contract() {
        let root = fixture(&["tests/case.json"]);
        let path = root.path().join("tests/case.json");
        for operand in ["9007199254740993", "1e20"] {
            // Both operands are valid JSON and fit serde_json's representation,
            // but cannot enter the engine's exact native/Wasm numeric contract.
            let mut value = scenario(2);
            value["assertions"][0]["value"] = serde_json::from_str(operand).unwrap();
            fs::write(&path, value.to_string()).unwrap();
            let error = observe(root.path()).unwrap_err();
            assert_eq!(error.code, "invalid_change", "operand {operand}: {error:?}");
            assert!(!root.path().join(".engine").exists());
        }
    }

    #[test]
    fn declared_cases_and_ticks_are_never_silently_truncated() {
        let paths = (0..9)
            .map(|index| format!("tests/{index}.json"))
            .collect::<Vec<_>>();
        let refs = paths.iter().map(String::as_str).collect::<Vec<_>>();
        let root = fixture(&refs);
        assert_eq!(observe(root.path()).unwrap_err().code, "change_suite_limit");
        write_manifest(root.path(), &["tests/0.json"]);
        fs::write(
            root.path().join("tests/0.json"),
            scenario(10_001).to_string(),
        )
        .unwrap();
        assert_eq!(observe(root.path()).unwrap_err().code, "change_tick_limit");
        write_manifest(
            root.path(),
            &["tests/0.json", "tests/1.json", "tests/2.json"],
        );
        for index in 0..3 {
            fs::write(
                root.path().join(format!("tests/{index}.json")),
                scenario(10_000).to_string(),
            )
            .unwrap();
        }
        assert_eq!(observe(root.path()).unwrap_err().code, "change_tick_limit");
    }

    #[test]
    fn deadlines_do_not_change_the_observed_suite_or_its_assertions() {
        let root = fixture(&["tests/case.json"]);
        let pin = observe(root.path()).unwrap();
        let default = pin.cases(5000).unwrap();
        let long = pin.cases(300_000).unwrap();
        assert_eq!(default[0].timeout_ms, 5000);
        assert_eq!(long[0].timeout_ms, 300_000);
        assert_eq!(
            serde_json::to_value(&default[0].scenario).unwrap(),
            serde_json::to_value(&long[0].scenario).unwrap()
        );
        assert!(pin.cases(99).is_err());
        assert!(pin.cases(300_001).is_err());
        assert_eq!(pin.suite_id, observe(root.path()).unwrap().suite_id);
    }

    #[test]
    fn aliases_duplicate_paths_and_non_files_are_rejected() {
        let root = fixture(&["tests/case.json"]);
        for paths in [
            vec!["tests/case.json", "tests/case.json"],
            vec!["tests//case.json"],
            vec!["tests/./case.json"],
            vec!["../case.json"],
            vec!["tests"],
        ] {
            write_manifest(root.path(), &paths);
            assert!(observe(root.path()).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_sources_and_manifest_are_rejected() {
        let root = fixture(&["tests/case.json"]);
        std::os::unix::fs::symlink("case.json", root.path().join("tests/link.json")).unwrap();
        write_manifest(root.path(), &["tests/link.json"]);
        assert!(observe(root.path()).is_err());
        fs::rename(
            root.path().join("engine.toml"),
            root.path().join("real.toml"),
        )
        .unwrap();
        std::os::unix::fs::symlink("real.toml", root.path().join("engine.toml")).unwrap();
        assert!(observe(root.path()).is_err());
    }

    #[test]
    fn complete_identity_payload_is_bounded_including_json_escaping() {
        let root = fixture(&["tests/case.json"]);
        // Source bytes fit the raw budget, while JSON's required escaping of
        // repeated newlines makes the pinned identity exceed its own budget.
        let source = format!("{}{}", scenario(2), "\n".repeat(MAX_SUITE_BYTES / 2));
        fs::write(root.path().join("tests/case.json"), source).unwrap();
        assert_eq!(observe(root.path()).unwrap_err().code, "change_suite_limit");
        fs::write(
            root.path().join("tests/case.json"),
            vec![b' '; MAX_SUITE_BYTES + 1],
        )
        .unwrap();
        assert_eq!(observe(root.path()).unwrap_err().code, "size_limit");
    }
}
