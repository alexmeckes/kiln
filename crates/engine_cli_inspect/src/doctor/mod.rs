//! Static doctor request/report model, offline SDK/store deadline audits, and
//! zero-compile performance readiness checks.

pub mod deadlines;
pub mod mobile;
pub mod native;
pub mod performance;
pub mod platform;
pub mod prerequisites;
pub mod report;

use crate::CliError;
use clap::Args;
use engine_cli_core::{DesktopBackend, ExportTarget, IosPlatform};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const MAX_SCENES: usize = 64;

#[derive(Clone, Debug, Default, Args, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DoctorRequest {
    /// Target platform to audit (`web`, `macos`, `windows`, `linux`, `android`, or `ios`).
    /// Mobile targets (`ios` and `android`) auto-discover local SDKs, toolchains, and simulators/devices.
    #[arg(long, value_enum, default_value = "web")]
    pub target: ExportTarget,
    /// Defaults to the export default: native for desktop and mobile targets, webgl for web.
    #[arg(long, value_enum)]
    pub backend: Option<DesktopBackend>,
    /// iOS destination (`simulator` or `device`) when `--target ios` is selected.
    #[arg(long, value_enum)]
    pub ios_platform: Option<IosPlatform>,
    /// Limit scene checks to specific project-relative scene paths (repeatable or comma-separated).
    #[arg(long = "scene", value_delimiter = ',')]
    #[serde(default)]
    pub scenes: Vec<String>,
    /// Deduplicate per-stage remediations and omit static not_checked prose when passed.
    #[arg(long)]
    #[serde(default)]
    pub compact: bool,
    /// Run only the instant zero-compile static performance readiness audit (skips toolchain/SDK/browser/scene probes).
    #[arg(long)]
    #[serde(default)]
    pub perf_only: bool,
    /// Apply guarded `Cargo.toml` performance profile fixes (`perf-fix`) before running doctor checks.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fix: bool,
    /// Preview `--fix` changes without modifying project files (requires `--fix`).
    #[arg(long)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry_run: bool,
}

impl DoctorRequest {
    pub fn backend(&self) -> DesktopBackend {
        self.backend
            .unwrap_or(DesktopBackend::default_for(self.target))
    }

    pub fn mobile(&self) -> bool {
        matches!(self.target, ExportTarget::Android | ExportTarget::Ios)
    }

    pub fn native(&self) -> bool {
        self.backend() == DesktopBackend::Native
    }

    pub fn validate(&self) -> Result<(), CliError> {
        if (self.target != ExportTarget::Ios && self.ios_platform.is_some())
            || ((self.mobile() || self.target == ExportTarget::Linux) && !self.native())
            || (self.target == ExportTarget::Web && self.backend() != DesktopBackend::Webgl)
        {
            return Err(CliError::new(
                "invalid_doctor_options",
                "Linux and mobile targets require native; web uses the default webgl export option; ios_platform requires ios",
                json!({}),
            ));
        }
        if self.dry_run && !self.fix {
            return Err(CliError::new(
                "invalid_doctor_options",
                "--dry-run on `kiln doctor` requires --fix",
                json!({}),
            ));
        }
        if self.scenes.len() > MAX_SCENES {
            return Err(CliError::new(
                "doctor_scene_limit",
                "Doctor inspects at most 64 authored scenes",
                json!({"actual": self.scenes.len(), "expected": MAX_SCENES}),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{Args, Command};

    #[test]
    fn doctor_request_help_documents_ios_and_android_targets() {
        let mut cmd = DoctorRequest::augment_args(Command::new("doctor"));
        let help = cmd.render_long_help().to_string();
        assert!(help.contains("ios"), "help missing ios:\n{help}");
        assert!(help.contains("android"), "help missing android:\n{help}");
        assert!(
            help.contains("--ios-platform"),
            "help missing --ios-platform:\n{help}"
        );
    }
}
