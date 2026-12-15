//! `engine verify-package`: static checks of an exported mobile or desktop package.
//!
//! The report is `{"passed": bool, "checks": [{"id", "passed", "detail"}]}`. The
//! command exits 1 when any check fails. Checks read the package and run SDK
//! tools on it; they never build, install or sign anything.
use crate::{CliError, export::ReleaseChannel, store::read_bounded};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::Path;

pub(crate) mod android;
pub(crate) mod desktop;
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
    let manifest_path = package.join("export-manifest.json");
    let manifest: Value = serde_json::from_slice(&read_bounded(&manifest_path, 16 * 1024 * 1024)?)
        .map_err(crate::serialization_error)?;
    let checks = match manifest["target"].as_str() {
        Some("android") => android::verify(package, &manifest, expect_channel),
        Some("windows") | Some("macos") | Some("linux") => desktop::verify(package, &manifest),
        target => {
            return Err(CliError::new(
                "verify_unsupported",
                "engine verify-package has no checks for this package",
                json!({"target":target,"package_kind":manifest["package_kind"]}),
            ));
        }
    };
    Ok(json!({"passed":checks.iter().all(|c| c.passed),"checks":checks}))
}
