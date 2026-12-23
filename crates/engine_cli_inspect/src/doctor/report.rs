use crate::CliError;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const MAX_FINDINGS: usize = 256;
#[derive(Serialize)]
pub struct Finding {
    pub code: String,
    pub severity: &'static str,
    pub stage: String,
    pub scene: Option<String>,
    pub entity: Option<String>,
    pub component: Option<String>,
    pub pointer: String,
    pub message: String,
    pub expected: Value,
    pub actual: Value,
    pub details: Value,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub remediation: Value,
}
struct FindingInput<'a> {
    stage: &'a str,
    scene: Option<&'a str>,
    severity: &'static str,
    code: &'a str,
    pointer: &'a str,
    message: &'a str,
    details: Value,
}

#[derive(Serialize)]
pub struct Report {
    pub passed: bool,
    pub read_only: bool,
    pub scope: &'static str,
    pub target: crate::export::ExportTarget,
    pub backend: crate::export::DesktopBackend,
    pub ios_platform: Option<crate::export::IosPlatform>,
    pub coverage: BTreeMap<String, &'static str>,
    pub findings: Vec<Finding>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub remediations_by_stage: BTreeMap<String, Value>,
    pub truncated: bool,
    pub observations: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_checked: Vec<&'static str>,
    #[serde(skip)]
    compact: bool,
}
impl Report {
    pub fn new(request: &super::DoctorRequest) -> Self {
        let mut not_checked = vec![
            "game startup and runtime-created content",
            "composed world and uninstantiated prefab sources",
            "GPU/audio devices, actual input and lifecycle",
            "packaging, signing, tool versions and SDK usability",
            "scenario execution and native/Wasm save parity",
            "runtime-created audio residency and GPU capability admission",
            "viewport layout, mobile input usability and paged residency",
        ];
        if !request.scenes.is_empty() {
            not_checked.push("unselected authored scenes excluded by request.scenes filter");
        }
        Self {
            passed: false,
            read_only: true,
            scope: "static authored-scene and local prerequisite check; not export or game acceptance",
            target: request.target,
            backend: request.backend(),
            ios_platform: (request.target == crate::export::ExportTarget::Ios)
                .then(|| request.ios_platform.unwrap_or_default()),
            coverage: BTreeMap::new(),
            findings: vec![],
            remediations_by_stage: BTreeMap::new(),
            truncated: false,
            observations: BTreeMap::new(),
            not_checked,
            compact: request.compact,
        }
    }
    pub fn finish(mut self, root: &std::path::Path) -> Result<Value, CliError> {
        let display_root = crate::toolchain::display_path(root);
        for finding in &mut self.findings {
            if let Some(command) = finding.remediation["command"].as_array_mut() {
                for argument in command {
                    if argument == "PROJECT" {
                        *argument = json!(&display_root);
                    }
                }
            }
        }
        self.passed = !self.truncated
            && !self.coverage.values().any(|status| *status == "blocked")
            && !self.findings.iter().any(|f| f.severity == "error");
        if self.compact {
            for finding in &mut self.findings {
                let Some(obj) = finding.remediation.as_object_mut() else {
                    continue;
                };
                let mut shared = serde_json::Map::new();
                if let Some(summary) = obj.remove("summary") {
                    shared.insert("summary".into(), summary);
                }
                if let Some(guide) = obj.remove("guide") {
                    shared.insert("guide".into(), guide);
                }
                if !shared.is_empty() {
                    self.remediations_by_stage
                        .entry(finding.stage.clone())
                        .or_insert(Value::Object(shared));
                }
                if obj.is_empty() {
                    finding.remediation = Value::Null;
                }
            }
            if self.passed {
                self.not_checked.clear();
            }
        }
        // Keep the full transport report bounded, including suite observations.
        // Never turn omitted evidence into a passing report.
        loop {
            let value = crate::wire_value(&self)?;
            if crate::scenario::response::encoded_bytes(&value)? <= 1024 * 1024 {
                return Ok(value);
            }
            self.truncated = true;
            self.passed = false;
            if !self.observations.is_empty() {
                self.observations.clear();
            } else {
                self.findings.pop();
            }
        }
    }
    pub fn error(&mut self, stage: &str, scene: Option<&str>, error: CliError) {
        self.coverage.insert(stage.into(), "blocked");
        if let Some(rows) = error.details.get("diagnostics").and_then(Value::as_array) {
            for row in rows {
                self.finding(
                    stage,
                    scene,
                    row["code"].as_str().unwrap_or(&error.code),
                    row["path"].as_str().unwrap_or(""),
                    row["message"].as_str().unwrap_or(&error.message),
                    row.clone(),
                );
            }
        } else {
            let reference = error.details.get("reference").unwrap_or(&error.details);
            self.finding(
                stage,
                scene,
                &error.code,
                reference["path"].as_str().unwrap_or(""),
                &error.message,
                error.details.clone(),
            );
        }
    }
    pub fn finding(
        &mut self,
        stage: &str,
        scene: Option<&str>,
        code: &str,
        pointer: &str,
        message: &str,
        details: Value,
    ) {
        self.coverage.insert(stage.into(), "blocked");
        self.push(FindingInput {
            stage,
            scene,
            severity: "error",
            code,
            pointer,
            message,
            details,
        });
    }
    /// A finding that neither blocks its stage nor fails the report.
    pub fn warning(
        &mut self,
        stage: &str,
        code: &str,
        pointer: &str,
        message: &str,
        details: Value,
    ) {
        self.push(FindingInput {
            stage,
            scene: None,
            severity: "warning",
            code,
            pointer,
            message,
            details,
        });
    }
    fn push(&mut self, input: FindingInput<'_>) {
        let FindingInput {
            stage,
            scene,
            severity,
            code,
            pointer,
            message,
            details,
        } = input;
        if self.findings.len() >= MAX_FINDINGS {
            self.truncated = true;
            return;
        }
        if [code, pointer, message]
            .iter()
            .any(|text| text.chars().count() > 1024)
            || crate::scenario::response::encoded_bytes(&details).is_ok_and(|bytes| bytes > 4096)
        {
            self.truncated = true;
        }
        let segments: Vec<_> = pointer
            .split('/')
            .skip(1)
            .map(|p| p.replace("~1", "/").replace("~0", "~"))
            .collect();
        let entity = (segments.first().map(String::as_str) == Some("entities"))
            .then(|| segments.get(1).cloned())
            .flatten();
        let component = (segments.get(2).map(String::as_str) == Some("components"))
            .then(|| segments.get(3).cloned())
            .flatten();
        let reference = details.get("reference").unwrap_or(&details);
        let remediation = match stage {
            "build" => {
                json!({"summary":"Build explicitly, then rerun doctor; no bundled fallback was used.","command":["engine","build","--project","PROJECT","--profile","dev"],"guide":"docs/architecture/build-identities.md"})
            }
            "prerequisites" if code == "build_storage_low" => {
                json!({"summary":"Free disk space (at least 12 GiB required for build headroom; clean stale exports or Cargo target directories), then rerun doctor.","guide":"README.md"})
            }
            "prerequisites" => {
                let mut rem = json!({
                    "summary": "Install/configure the reported prerequisite for this target, then rerun doctor.",
                    "guide": match self.target {
                        crate::export::ExportTarget::Ios => "docs/guides/ios-exports.md",
                        crate::export::ExportTarget::Android => "docs/guides/mobile-exports.md",
                        _ => "README.md",
                    }
                });
                if let Some(fix) = details.get("fix").and_then(Value::as_str) {
                    rem["fix"] = json!(fix);
                }
                rem
            }
            "target" => {
                json!({"summary":"Use supported content or choose a compatible export host; rerun the original validators after a guarded edit.","command":["engine","inspect","--source-only","--project","PROJECT",scene.unwrap_or("SCENE")],"guide":"docs/guides/project-doctor.md"})
            }
            "platform" => {
                json!({"summary":"Fix platform.toml or the game's platform manifest, run engine build (a bindings edit changes the source hash), then rerun doctor.","guide":"docs/guides/project-doctor.md"})
            }
            _ => {
                json!({"summary":"Inspect the original source and component contract, then prepare a guarded repair; do not refresh guards blindly.","command":["engine","inspect","--source-only","--project","PROJECT",scene.unwrap_or("SCENE")],"discover":component.as_ref().map(|name|json!({"operation":"get","kind":"component","name":name})),"guide":"docs/guides/agent-quickstart.md"})
            }
        };
        self.findings.push(Finding {
            code: clip(code),
            severity,
            stage: stage.into(),
            scene: scene.map(str::to_owned),
            entity,
            component,
            pointer: clip(pointer),
            message: clip(message),
            expected: bounded(
                reference
                    .get("expected")
                    .or_else(|| reference.get("expected_kind"))
                    .unwrap_or(&Value::Null),
            ),
            actual: bounded(&reference["actual"]),
            details: bounded(&details),
            remediation,
        });
    }
    pub fn passed_stage(&mut self, stage: &str) {
        self.coverage.entry(stage.into()).or_insert("passed");
    }
}
fn clip(text: &str) -> String {
    text.chars().take(1024).collect()
}
fn bounded(value: &Value) -> Value {
    if crate::scenario::response::encoded_bytes(value).is_ok_and(|bytes| bytes <= 4096) {
        value.clone()
    } else {
        json!({"omitted":"detail exceeds 4096 bytes; use the indicated source operation"})
    }
}
