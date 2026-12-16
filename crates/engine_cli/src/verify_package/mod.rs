//! `engine verify-package`: static checks of an exported web, mobile, or desktop package.
//!
//! The report is `{"passed": bool, "checks": [{"id", "passed", "detail"}]}` (plus
//! `target`, `shell`, and `size_summary` for web packages). The command exits 1 when
//! any check fails. Checks read the package and run SDK tools on it; they never build,
//! install or sign anything.
use crate::{
    CliError,
    export::{ExportTarget, ReleaseChannel},
    store::read_bounded,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

pub(crate) mod android;
pub(crate) mod desktop;
pub mod web;
mod zip;

#[derive(Debug, Serialize)]
pub(crate) struct Check {
    pub id: String,
    pub passed: bool,
    pub detail: String,
}

impl Check {
    fn new(id: impl Into<String>, passed: bool, detail: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            passed,
            detail: detail.into(),
        }
    }
    pub(crate) fn pass(id: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::new(id, true, detail)
    }
    pub(crate) fn fail(id: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::new(id, false, detail)
    }
    /// `Ok` is the passing detail, `Err` the failing one.
    pub(crate) fn from(id: impl Into<String>, outcome: Result<String, String>) -> Self {
        match outcome {
            Ok(detail) => Self::pass(id, detail),
            Err(detail) => Self::fail(id, detail),
        }
    }
}

pub fn verify(package: &Path, expect_channel: Option<ReleaseChannel>) -> Result<Value, CliError> {
    verify_with_target(package, expect_channel, None)
}

pub fn verify_with_target(
    package: &Path,
    expect_channel: Option<ReleaseChannel>,
    target: Option<ExportTarget>,
) -> Result<Value, CliError> {
    if target == Some(ExportTarget::Web) {
        return web::verify_web_package(package);
    }
    let manifest_path = package.join("export-manifest.json");
    let (manifest_name, manifest) = if manifest_path.is_file() {
        let manifest: Value =
            serde_json::from_slice(&read_bounded(&manifest_path, 16 * 1024 * 1024)?)
                .map_err(crate::serialization_error)?;
        ("export-manifest.json", manifest)
    } else if target.is_none() && package.join("manifest.json").is_file() {
        web::load_web_manifest(package)?
    } else {
        let manifest: Value =
            serde_json::from_slice(&read_bounded(&manifest_path, 16 * 1024 * 1024)?)
                .map_err(crate::serialization_error)?;
        ("export-manifest.json", manifest)
    };

    let detected = match manifest["target"].as_str() {
        Some("android") => Some(ExportTarget::Android),
        Some("windows") => Some(ExportTarget::Windows),
        Some("macos") => Some(ExportTarget::Macos),
        Some("linux") => Some(ExportTarget::Linux),
        Some("web") => Some(ExportTarget::Web),
        None if manifest["package_kind"].as_str() == Some("standalone_player")
            || (manifest_name == "manifest.json" && package.join("index.html").is_file()) =>
        {
            Some(ExportTarget::Web)
        }
        _ => None,
    };

    if let Some(expected) = target
        && detected != Some(expected)
    {
        return Err(CliError::new(
            "verify_target_mismatch",
            "Package manifest target does not match requested --target",
            json!({"expected_target": expected, "detected_target": detected, "manifest_target": manifest["target"]}),
        ));
    }

    match detected {
        Some(ExportTarget::Web) => {
            let (checks, summary) = web::verify(package, &manifest, manifest_name);
            let shell = manifest["shell"].as_str().unwrap_or("dev");
            Ok(json!({
                "passed": checks.iter().all(|c| c.passed),
                "target": "web",
                "shell": shell,
                "size_summary": summary,
                "checks": checks,
            }))
        }
        Some(ExportTarget::Android) => {
            let checks = android::verify(package, &manifest, expect_channel);
            Ok(json!({"passed": checks.iter().all(|c| c.passed), "checks": checks}))
        }
        Some(ExportTarget::Windows | ExportTarget::Macos | ExportTarget::Linux) => {
            let checks = desktop::verify(package, &manifest);
            Ok(json!({"passed": checks.iter().all(|c| c.passed), "checks": checks}))
        }
        _ => Err(CliError::new(
            "verify_unsupported",
            "engine verify-package has no checks for this package",
            json!({"target": manifest["target"], "package_kind": manifest["package_kind"]}),
        )),
    }
}
