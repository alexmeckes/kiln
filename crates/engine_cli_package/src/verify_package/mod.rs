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

pub mod android;
pub mod desktop;
pub mod ios;
pub mod web;
mod zip;

#[derive(Debug, Serialize)]
pub struct Check {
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
    pub fn pass(id: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::new(id, true, detail)
    }
    pub fn fail(id: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::new(id, false, detail)
    }
    /// `Ok` is the passing detail, `Err` the failing one.
    pub fn from(id: impl Into<String>, outcome: Result<String, String>) -> Self {
        match outcome {
            Ok(detail) => Self::pass(id, detail),
            Err(detail) => Self::fail(id, detail),
        }
    }
}

/// Optional Steam-targeted verification policy for desktop packages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SteamVerifyOptions {
    pub require_steam: bool,
    pub expected_app_id: Option<u32>,
}

impl SteamVerifyOptions {
    pub fn is_steam_targeted(self) -> bool {
        self.require_steam || self.expected_app_id.is_some()
    }
}

pub fn verify(package: &Path, expect_channel: Option<ReleaseChannel>) -> Result<Value, CliError> {
    verify_with_options(package, expect_channel, None, SteamVerifyOptions::default())
}

pub fn verify_with_target(
    package: &Path,
    expect_channel: Option<ReleaseChannel>,
    target: Option<ExportTarget>,
) -> Result<Value, CliError> {
    verify_with_options(
        package,
        expect_channel,
        target,
        SteamVerifyOptions::default(),
    )
}

pub fn verify_with_options(
    package: &Path,
    expect_channel: Option<ReleaseChannel>,
    target: Option<ExportTarget>,
    steam: SteamVerifyOptions,
) -> Result<Value, CliError> {
    if let Some(app_id) = steam.expected_app_id
        && let Err(msg) = engine_platform_host::steam::validate_steam_appid(app_id)
    {
        return Err(CliError::new(
            "invalid_steam_appid",
            msg,
            json!({ "steam_appid": app_id }),
        ));
    }
    if target == Some(ExportTarget::Web) {
        if steam.is_steam_targeted() {
            return Err(CliError::new(
                "invalid_verify_options",
                "--require-steam and --steam-appid apply only to desktop packages",
                json!({ "target": "web" }),
            ));
        }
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
        Some("ios") => Some(ExportTarget::Ios),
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
            if steam.is_steam_targeted() {
                return Err(CliError::new(
                    "invalid_verify_options",
                    "--require-steam and --steam-appid apply only to desktop packages",
                    json!({ "target": "web" }),
                ));
            }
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
            if steam.is_steam_targeted() {
                return Err(CliError::new(
                    "invalid_verify_options",
                    "--require-steam and --steam-appid apply only to desktop packages",
                    json!({ "target": "android" }),
                ));
            }
            let checks = android::verify(package, &manifest, expect_channel);
            Ok(json!({"passed": checks.iter().all(|c| c.passed), "checks": checks}))
        }
        Some(ExportTarget::Ios) => {
            if steam.is_steam_targeted() {
                return Err(CliError::new(
                    "invalid_verify_options",
                    "--require-steam and --steam-appid apply only to desktop packages",
                    json!({ "target": "ios" }),
                ));
            }
            let checks = ios::verify(package, &manifest, expect_channel);
            Ok(
                json!({"passed": checks.iter().all(|c| c.passed), "target": "ios", "checks": checks}),
            )
        }
        Some(ExportTarget::Windows | ExportTarget::Macos | ExportTarget::Linux) => {
            let checks = desktop::verify_with_steam(package, &manifest, steam);
            Ok(json!({"passed": checks.iter().all(|c| c.passed), "checks": checks}))
        }
        _ => Err(CliError::new(
            "verify_unsupported",
            "engine verify-package has no checks for this package",
            json!({"target": manifest["target"], "package_kind": manifest["package_kind"]}),
        )),
    }
}
