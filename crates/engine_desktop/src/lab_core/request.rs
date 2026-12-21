//! `engine.lab-request@1` parsing, validation, base64url decoding, and input verification.
use super::{MAX_INPUT_FILE_BYTES, MAX_REQUEST_BYTES, REQUEST_FORMAT};
use crate::Result;
use engine_core::ValidationPolicy;
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

// ---------------------------------------------------------------------------------------------
// Request
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LabMode {
    Play,
    Soak,
    HeadlessProfile,
    Fault,
}
impl LabMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Soak => "soak",
            Self::HeadlessProfile => "headless_profile",
            Self::Fault => "fault",
        }
    }
}

/// The request's `pacing` (EN-34). `auto` is the app's own pacing; `active` holds the frame pacer
/// Active while the run records (`play` and `soak` only), through the same H17 activity hint a
/// game's `engine.presentation_activity@1` `active` hint uses.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LabPacing {
    #[default]
    Auto,
    Active,
}
impl LabPacing {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Active => "active",
        }
    }
}
fn is_auto_pacing(pacing: &LabPacing) -> bool {
    *pacing == LabPacing::Auto
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LabTrace {
    /// sha256 of the tape file.
    pub tape: String,
    pub path: String,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LabScenario {
    pub sha256: String,
    pub path: String,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LabFault {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panic_after_s: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abort_after_s: Option<u32>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LabHost {
    pub render_scale: f64,
}

/// `engine.lab-request@1` (device-lab.md v1 bounds plus the spike's `host`).
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LabRequest {
    pub format: String,
    pub run_id: String,
    pub mode: LabMode,
    pub duration_s: u32,
    #[serde(default = "default_report_interval_ms")]
    pub report_interval_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<LabTrace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario: Option<LabScenario>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault: Option<LabFault>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<LabHost>,
    /// Validation policy of the measured runs of `headless_profile` (`docs/validation-policy.md`).
    /// Absent is `"full"`; the 1 to 600 bound is `ValidationPolicy`'s own deserialization check.
    #[serde(default, skip_serializing_if = "is_full_validation")]
    pub validation: ValidationPolicy,
    /// D1, lab builds only: kinds of package resource whose first loaded instance the mobile host
    /// fails on purpose (`presentation_faults`, BETA-E5). Only `play` and `soak` take it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation_faults: Option<Vec<String>>,
    /// EN-34: `active` holds the pacer Active while the run records. Absent is `auto`, and an
    /// `auto` request serializes without the key.
    #[serde(default, skip_serializing_if = "is_auto_pacing")]
    pub pacing: LabPacing,
}
/// The resource kinds a lab request can inject a presentation fault for.
pub const PRESENTATION_FAULT_KINDS: [&str; 5] = [
    "mesh",
    "texture",
    "audio",
    "material_program",
    "instance_table",
];
fn is_full_validation(policy: &ValidationPolicy) -> bool {
    *policy == ValidationPolicy::Full
}
fn default_report_interval_ms() -> u32 {
    1_000
}

/// A fault the frame loop injects after `after_s` seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    Panic,
    Abort,
}

impl LabRequest {
    /// Parse and validate request JSON (at most 8 KiB, unknown fields rejected).
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_REQUEST_BYTES {
            return Err("Lab request exceeds 8 KiB".into());
        }
        let request: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        request.validate()?;
        Ok(request)
    }
    /// Parse the unpadded base64url transport form (intent extra or environment variable).
    pub fn from_base64url(text: &str) -> Result<Self> {
        if text.len() > MAX_REQUEST_BYTES * 4 / 3 + 4 {
            return Err("Lab request exceeds 8 KiB".into());
        }
        Self::parse(&decode_base64url(text.trim())?)
    }
    pub fn validate(&self) -> Result<()> {
        if self.format != REQUEST_FORMAT {
            return Err(format!("Lab request format must be {REQUEST_FORMAT}"));
        }
        if !(1..=64).contains(&self.run_id.len())
            || !self
                .run_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err("run_id must be 1 to 64 characters of [A-Za-z0-9_-]".into());
        }
        if !(1..=7_200).contains(&self.duration_s) {
            return Err("duration_s must be 1 to 7200".into());
        }
        if !(1_000..=60_000).contains(&self.report_interval_ms) {
            return Err("report_interval_ms must be 1000 to 60000".into());
        }
        if let Some(trace) = &self.trace {
            check_sha256(&trace.tape, "trace.tape")?;
            check_relative(&trace.path, "tapes", "trace.path")?;
            if self.mode == LabMode::HeadlessProfile {
                return Err("headless_profile takes its tape from the scenario file".into());
            }
        }
        match (&self.scenario, self.mode == LabMode::HeadlessProfile) {
            (Some(scenario), true) => {
                check_sha256(&scenario.sha256, "scenario.sha256")?;
                check_relative(&scenario.path, "scenarios", "scenario.path")?;
            }
            (None, true) => return Err("headless_profile requires a scenario".into()),
            (Some(_), false) => return Err("scenario is only valid in headless_profile".into()),
            (None, false) => {}
        }
        match (&self.fault, self.mode == LabMode::Fault) {
            (Some(fault), true) => {
                let seconds = match (fault.panic_after_s, fault.abort_after_s) {
                    (Some(s), None) | (None, Some(s)) => s,
                    _ => {
                        return Err(
                            "fault needs exactly one of panic_after_s, abort_after_s".into()
                        );
                    }
                };
                if !(1..=3_600).contains(&seconds) {
                    return Err("fault seconds must be 1 to 3600".into());
                }
            }
            (None, true) => return Err("fault mode requires a fault".into()),
            (Some(_), false) => return Err("fault is only valid in fault mode".into()),
            (None, false) => {}
        }
        if self.validation != ValidationPolicy::Full && self.mode != LabMode::HeadlessProfile {
            return Err("validation is only valid in headless_profile".into());
        }
        if let Some(kinds) = &self.presentation_faults {
            if !matches!(self.mode, LabMode::Play | LabMode::Soak) {
                return Err("presentation_faults is only valid in play and soak".into());
            }
            if !(1..=5).contains(&kinds.len()) {
                return Err("presentation_faults must list 1 to 5 kinds".into());
            }
            let mut seen = std::collections::BTreeSet::new();
            for kind in kinds {
                if !PRESENTATION_FAULT_KINDS.contains(&kind.as_str()) {
                    return Err(format!("presentation_faults: unknown kind {kind}"));
                }
                if !seen.insert(kind) {
                    return Err(format!("presentation_faults: duplicate kind {kind}"));
                }
            }
        }
        if self.pacing == LabPacing::Active && !matches!(self.mode, LabMode::Play | LabMode::Soak) {
            return Err("pacing is only valid in play and soak".into());
        }
        if let Some(host) = &self.host
            && host.render_scale != 1.0
            && host.render_scale != 0.5
        {
            return Err("host.render_scale must be 1.0 or 0.5".into());
        }
        Ok(())
    }
    pub fn render_scale(&self) -> f64 {
        self.host.as_ref().map_or(1.0, |h| h.render_scale)
    }
    pub fn pacing(&self) -> LabPacing {
        self.pacing
    }
    /// Stand-in for a request that failed validation, so its refusal report still has a run id.
    pub fn refused(run_id: Option<&str>) -> Self {
        let usable = run_id.filter(|id| {
            (1..=64).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        });
        Self {
            format: REQUEST_FORMAT.into(),
            run_id: usable.unwrap_or("invalid-request").into(),
            mode: LabMode::Play,
            duration_s: 1,
            report_interval_ms: default_report_interval_ms(),
            trace: None,
            scenario: None,
            fault: None,
            host: None,
            validation: ValidationPolicy::Full,
            presentation_faults: None,
            pacing: LabPacing::Auto,
        }
    }
    /// The injected fault and its delay in seconds, if any.
    pub fn fault_plan(&self) -> Option<(FaultKind, u32)> {
        let fault = self.fault.as_ref()?;
        match (fault.panic_after_s, fault.abort_after_s) {
            (Some(s), _) => Some((FaultKind::Panic, s)),
            (_, Some(s)) => Some((FaultKind::Abort, s)),
            _ => None,
        }
    }
}

pub(crate) fn check_sha256(value: &str, field: &str) -> Result<()> {
    if engine_model::is_lowercase_sha256(value) {
        Ok(())
    } else {
        Err(format!("{field} must be 64 lowercase hex digits"))
    }
}
/// `<directory>/<name>.json` with `name` 1 to 64 characters of `[A-Za-z0-9_-]`.
pub(crate) fn check_relative(path: &str, directory: &str, field: &str) -> Result<()> {
    let name = path
        .strip_prefix(directory)
        .and_then(|rest| rest.strip_prefix('/'))
        .and_then(|rest| rest.strip_suffix(".json"));
    match name {
        Some(name)
            if (1..=64).contains(&name.len())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') =>
        {
            Ok(())
        }
        _ => Err(format!("{field} must be {directory}/<name>.json")),
    }
}

/// Unpadded base64url (RFC 4648 section 5), canonical encodings only.
pub fn decode_base64url(text: &str) -> Result<Vec<u8>> {
    let invalid = || "Lab request is not unpadded base64url".to_string();
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut accumulator, mut bits) = (0u32, 0u32);
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return Err(invalid()),
        } as u32;
        accumulator = (accumulator << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((accumulator >> bits) as u8);
            accumulator &= (1 << bits) - 1;
        }
    }
    if bits >= 6 || accumulator != 0 {
        return Err(invalid());
    }
    Ok(out)
}

/// Read a pushed tape or scenario and check its sha256 before anything uses it. The error is the
/// report's `error` code: `<what>_missing`, `<what>_too_large` or `<what>_sha256_mismatch`.
pub fn verify_input_file(dir: &Path, relative: &str, sha256: &str, what: &str) -> Result<Vec<u8>> {
    let path = dir.join(relative);
    let metadata = fs::symlink_metadata(&path).map_err(|_| format!("{what}_missing"))?;
    if !metadata.is_file() {
        return Err(format!("{what}_missing"));
    }
    if metadata.len() > MAX_INPUT_FILE_BYTES {
        return Err(format!("{what}_too_large"));
    }
    let bytes = fs::read(&path).map_err(|_| format!("{what}_missing"))?;
    if crate::digest(&bytes) != sha256 {
        return Err(format!("{what}_sha256_mismatch"));
    }
    Ok(bytes)
}

/// sha256 of a file, read in 64 KiB chunks: `build.binary_sha256` hashes a tens-of-MB library
/// while the run measures memory, so the file must never be held in memory whole.
pub fn sha256_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            return Ok(format!("{:x}", hasher.finalize()));
        }
        hasher.update(&buffer[..read]);
    }
}
