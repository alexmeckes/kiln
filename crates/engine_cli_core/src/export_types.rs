//! Shared export target, channel, shell, and platform enums used across
//! packaging, verification, toolchain, and CLI option parsing.

use crate::error::CliError;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "lowercase")]
pub enum ExportTarget {
    #[default]
    Web,
    Macos,
    Windows,
    Linux,
    Android,
    Ios,
}

impl ExportTarget {
    pub fn name(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Macos => "macos",
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Android => "android",
            Self::Ios => "ios",
        }
    }

    pub fn validate_host(self) -> Result<(), CliError> {
        let required = match self {
            Self::Web => return Ok(()),
            Self::Android if cfg!(any(target_os = "macos", target_os = "linux")) => return Ok(()),
            Self::Android => {
                return Err(CliError::new(
                    "export_target_unavailable",
                    "Initial Android exports require a macOS or Linux build host",
                    json!({"target":self,"host_os":std::env::consts::OS}),
                ));
            }
            Self::Macos | Self::Ios => "macos",
            Self::Windows => "windows",
            Self::Linux => "linux",
        };
        if std::env::consts::OS != required {
            return Err(CliError::new(
                "export_target_unavailable",
                "Desktop exports must be built on their target operating system",
                json!({"target":self,"host_os":std::env::consts::OS,"required_host_os":required,"cross_compilation":false}),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "lowercase")]
pub enum DesktopBackend {
    Auto,
    #[default]
    Webgl,
    Webgpu,
    Native,
}

impl DesktopBackend {
    /// Default backend of a target. Native is the primary desktop player; the
    /// WebView shell is an explicit fallback (`docs/desktop-exports.md`).
    pub fn default_for(target: ExportTarget) -> Self {
        match target {
            ExportTarget::Web => Self::Webgl,
            _ => Self::Native,
        }
    }
}

/// Which web player an export writes. `Dev` is the development player with its
/// navigation, playtest and progress panels; `Ship` is the shipping shell of
/// `docs/web-shipping.md`. Only web exports have a shell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "lowercase")]
pub enum WebShell {
    #[default]
    Dev,
    Ship,
}

impl WebShell {
    /// Dev exports keep their request and manifest bytes, so the field is omitted.
    pub fn is_dev(&self) -> bool {
        *self == Self::Dev
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "lowercase")]
pub enum IosPlatform {
    #[default]
    Simulator,
    Device,
}

impl IosPlatform {
    pub fn triple(self) -> &'static str {
        match self {
            Self::Simulator => "aarch64-apple-ios-sim",
            Self::Device => "aarch64-apple-ios",
        }
    }

    pub fn sdk(self) -> &'static str {
        match self {
            Self::Simulator => "iphonesimulator",
            Self::Device => "iphoneos",
        }
    }
}

/// Host packaging route of an export. `Dev` is the development packager; the
/// others render the engine host templates. `App`, `Archive` and `Ipa` are iOS
/// kinds and `Aab` and `Project` are Android's; a kind on the wrong target is refused.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "snake_case")]
pub enum PackageKind {
    #[default]
    Dev,
    App,
    Archive,
    Ipa,
    Aab,
    /// The rendered Gradle project of an Android template, stopped before Gradle.
    Project,
}

impl PackageKind {
    pub fn is_dev(&self) -> bool {
        *self == Self::Dev
    }
}

/// Release channel of a template package. v0 serves `Lab` and `Internal`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "snake_case")]
pub enum ReleaseChannel {
    #[default]
    Lab,
    Panel,
    Internal,
    Store,
}

impl ReleaseChannel {
    pub fn is_lab(&self) -> bool {
        *self == Self::Lab
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Lab => "lab",
            Self::Panel => "panel",
            Self::Internal => "internal",
            Self::Store => "store",
        }
    }
}

/// Android activity orientation lock (`--orientation`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Portrait,
    Landscape,
}

impl Orientation {
    pub fn name(self) -> &'static str {
        match self {
            Self::Portrait => "portrait",
            Self::Landscape => "landscape",
        }
    }
}

/// The mobile restore policy (`--restore`): the source of `DesktopConfig.restore`;
/// `release.toml` `[channels] restore` fills it and a disagreeing flag is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
#[serde(rename_all = "snake_case")]
pub enum RestoreOption {
    Exact,
    #[cfg_attr(feature = "clap", value(name = "progress_only"))]
    ProgressOnly,
}

/// Largest store build number (Android `versionCode`, iOS `CFBundleVersion`).
pub const MAX_BUILD_NUMBER: u64 = 2_100_000_000;

// Transport-independent export settings. Omitted settings preserve web exports.
// Not a doc comment: with `defer`, clap would use it as `kiln export`'s description.
#[cfg(feature = "clap")]
#[derive(Clone, Debug, Default, clap::Args, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ExportOptions {
    #[arg(long, value_enum, default_value = "web")]
    pub target: ExportTarget,
    /// Web player shell: dev (default) or ship (no development chrome). Web exports only.
    #[arg(long, value_enum, default_value = "dev")]
    #[serde(skip_serializing_if = "WebShell::is_dev")]
    pub shell: WebShell,
    /// iOS destination: simulator (default) or unsigned arm64 device app.
    #[arg(long, value_enum)]
    pub ios_platform: Option<IosPlatform>,
    /// Host packaging route: `dev` (default) is the development packager; the
    /// others render the engine host templates (`hosts/native-ios`, `hosts/native-android`).
    #[arg(long, value_enum, default_value = "dev")]
    #[serde(skip_serializing_if = "PackageKind::is_dev")]
    pub package: PackageKind,
    /// Release channel of a template package. `lab` carries lab-only modules and
    /// development signing; `panel`, `internal` and `store` use store signing from named secrets.
    #[arg(long, value_enum, default_value = "lab")]
    #[serde(skip_serializing_if = "ReleaseChannel::is_lab")]
    pub channel: ReleaseChannel,
    /// Store build number of a template package (iOS `CFBundleVersion`, Android
    /// `versionCode`), 1 to 2,100,000,000; planned by `engine-release plan`.
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_number: Option<u64>,
    /// Android only: lock the activity to `portrait` or `landscape`.
    #[arg(long, value_enum)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orientation: Option<Orientation>,
    /// Android only: directory of launcher icon PNGs (`icon.png` for the dev
    /// route; `foreground.png`, `monochrome.png` and `background.txt` for aab).
    #[arg(long, value_name = "DIR")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<std::path::PathBuf>,
    /// Android only: the restore policy, `exact` (default: continue the exact checkpoint when
    /// compatible) or `progress_only` (always restore durable progress).
    #[arg(long, value_enum)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restore: Option<RestoreOption>,
    /// Android only: render the lab build type with `debuggable false` (`--package aab --channel
    /// lab`). Lab reports are then pulled from external files, not with `run-as`.
    #[arg(long)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_debuggable: bool,
    #[arg(long)]
    pub app_name: Option<String>,
    /// Stable reverse-DNS identity for packaged saves, for example com.example.game.
    #[arg(long)]
    pub app_id: Option<String>,
    #[arg(long)]
    pub app_version: Option<String>,
    /// Player backend. Omitted, desktop and mobile targets export the native Rust/wgpu
    /// player and web exports keep `webgl`. `webgl`, `webgpu` and `auto` select the
    /// opt-in WebView shell on macOS and Windows.
    #[arg(long, value_enum)]
    pub backend: Option<DesktopBackend>,
    #[arg(long)]
    pub width: Option<u32>,
    #[arg(long)]
    pub height: Option<u32>,
    /// Native desktop only: stage content with the native application and skip the web
    /// (Wasm, wasm-bindgen) build entirely. This is the default for native desktop exports
    /// unless `--include-web` is passed; `--native-only` is retained for compatibility and
    /// the receipt reports `web_build`.
    #[arg(long)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub native_only: bool,
    /// Native desktop only: also compile and pair the Wasm/web publication
    /// (`application_build.build_id`) instead of skipping Wasm by default.
    #[arg(long, conflicts_with = "native_only")]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub include_web: bool,
    /// Desktop only: write `steam_appid.txt` into the exported package root for Steamworks builds.
    #[arg(long)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steam_appid: Option<u32>,
    /// Replace an existing export output directory when it is empty or contains
    /// `export-manifest.json` or `manifest.json`; refuses arbitrary non-export directories.
    #[arg(long)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub overwrite: bool,
}

#[cfg(feature = "clap")]
impl ExportOptions {
    /// The backend an export uses: the requested one, else native for every packaged
    /// target and `webgl` for the web player. Dispatch and packaging read only this.
    pub fn resolved_backend(&self) -> DesktopBackend {
        self.backend
            .unwrap_or(DesktopBackend::default_for(self.target))
    }
}
