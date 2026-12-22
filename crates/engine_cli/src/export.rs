//! Desktop packaging around shared, admitted standalone content.
//!
//! Native shells own a window and local content transport. They never reimplement
//! gameplay, select a different application build or admit authoring routes. The
//! native backend links the project's Rust factory and the shared renderer.

use crate::{
    CliError,
    project::Project,
    store::{atomic_write_new, bounded_file_digest, digest, read_bounded},
};
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;
mod android;
pub(crate) mod disclosures;
mod ios;
mod modules;
mod native_check;
mod notices;
pub(crate) mod platform;
mod release_manifest;
pub(crate) mod web_platform;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, ValueEnum)]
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
    #[cfg(test)]
    fn name(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Macos => "macos",
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Android => "android",
            Self::Ios => "ios",
        }
    }

    pub(crate) fn validate_host(self) -> Result<(), CliError> {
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum DesktopBackend {
    Auto,
    #[default]
    Webgl,
    Webgpu,
    Native,
}

/// Which web player an export writes. `Dev` is the development player with its
/// navigation, playtest and progress panels; `Ship` is the shipping shell of
/// `docs/web-shipping.md`. Only web exports have a shell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum WebShell {
    #[default]
    Dev,
    Ship,
}
impl WebShell {
    /// Dev exports keep their request and manifest bytes, so the field is omitted.
    fn is_dev(&self) -> bool {
        *self == Self::Dev
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum IosPlatform {
    #[default]
    Simulator,
    Device,
}
impl IosPlatform {
    pub(crate) fn triple(self) -> &'static str {
        match self {
            Self::Simulator => "aarch64-apple-ios-sim",
            Self::Device => "aarch64-apple-ios",
        }
    }
    pub(crate) fn sdk(self) -> &'static str {
        match self {
            Self::Simulator => "iphonesimulator",
            Self::Device => "iphoneos",
        }
    }
}

/// Host packaging route of an export. `Dev` is the development packager; the
/// others render the engine host templates. `App`, `Archive` and `Ipa` are iOS
/// kinds and `Aab` and `Project` are Android's; a kind on the wrong target is refused.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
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

/// Release channel of a template package. v0 serves `Lab` and `Internal`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseChannel {
    #[default]
    Lab,
    Panel,
    Internal,
    Store,
}

impl PackageKind {
    fn is_dev(&self) -> bool {
        *self == Self::Dev
    }
}
impl ReleaseChannel {
    fn is_lab(&self) -> bool {
        *self == Self::Lab
    }
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Lab => "lab",
            Self::Panel => "panel",
            Self::Internal => "internal",
            Self::Store => "store",
        }
    }
}

/// Android activity orientation lock (`--orientation`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Portrait,
    Landscape,
}

impl Orientation {
    fn name(self) -> &'static str {
        match self {
            Self::Portrait => "portrait",
            Self::Landscape => "landscape",
        }
    }
}

/// The mobile restore policy (`--restore`): the source of `DesktopConfig.restore`;
/// `release.toml` `[channels] restore` fills it and a disagreeing flag is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum RestoreOption {
    Exact,
    #[value(name = "progress_only")]
    ProgressOnly,
}

/// Largest store build number (Android `versionCode`, iOS `CFBundleVersion`).
const MAX_BUILD_NUMBER: u64 = 2_100_000_000;

/// Transport-independent export settings. Omitted settings preserve web exports.
#[derive(Clone, Debug, Default, Args, Deserialize, Serialize)]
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
    pub icon: Option<PathBuf>,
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
}

impl ExportOptions {
    /// The backend an export uses: the requested one, else native for every packaged
    /// target and `webgl` for the web player. Dispatch and packaging read only this.
    pub fn resolved_backend(&self) -> DesktopBackend {
        self.backend
            .unwrap_or(DesktopBackend::default_for(self.target))
    }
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

pub fn targets() -> Value {
    static TARGETS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    TARGETS
        .get_or_init(|| {
            let host = std::env::consts::OS;
            json!({
                "default":"web", "host":{"os":host,"arch":std::env::consts::ARCH},
                "targets":[
                    {"target":"ios","label":"iOS native app","available":host == "macos","runtime_requirement":"iOS 16+, arm64 Metal; single scene","signing":"ad-hoc Simulator app or unsigned device app; device installation requires Apple signing"},
                    {"target":"android","label":"Android development APK","available":cfg!(any(target_os = "macos", target_os = "linux")),"reason":"Requires Android SDK 35, NDK 29, Java 17 and the Rust arm64 Android target","runtime_requirement":"Android API 26+, Vulkan; initial single-scene native player","signing":"local development key; not store distribution"},
                    {"target":"web","label":"Web","available":true,"reason":null,"runtime_requirement":"Browser with WebGL2 or WebGPU"},
                    {"target":"macos","label":"macOS app","available":host == "macos","reason":if host == "macos" {None} else {Some("Build this target on macOS")},"runtime_requirement":"macOS 13 or later; native GPU/audio or system WKWebView"},
                    {"target":"windows","label":"Windows app","available":host == "windows","reason":if host == "windows" {None} else {Some("Build this target on Windows")},"runtime_requirement":"Windows 10 or later; native GPU/audio or WebView2 Runtime"},
                    {"target":"linux","label":"Linux native app","available":host == "linux","reason":if host == "linux" {None} else {Some("Build this target on Linux")},"runtime_requirement":"Linux (x86_64/arm64) with Vulkan GPU and ALSA/PulseAudio; no WebView"}
                ],
                "desktop":{"signing":"unsigned","backend_default":"native","webview_backends":["webgl","webgpu","auto"],"app_id_required":true,"cross_compilation":false,"architecture":"host","backends":["webgl","webgpu","auto","native"],"native_runtime":"Rust simulation and wgpu; bounded native device capabilities"}
            })
        })
        .clone()
}

pub fn options_schema() -> Value {
    static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    SCHEMA
        .get_or_init(|| {
            json!({"type":"object","additionalProperties":false,"properties":{
                "target":{"type":"string","enum":["web","macos","windows","linux","android","ios"],"default":"web"},
                "shell":{"type":"string","enum":["dev","ship"],"default":"dev","description":"Web only. ship writes the shipping player: no development navigation, playtest or progress panels."},
                "ios_platform":{"type":"string","enum":["simulator","device"],"description":"iOS only; defaults to simulator. Device app is unsigned."},
                "package":{"type":"string","enum":["dev","app","archive","ipa","aab","project"],"default":"dev","description":"Host packaging route. dev is the development packager; aab renders the Android Gradle template (android only); project writes the rendered Gradle project with both variants (lab and internal) and stops before Gradle (android only)."},
                "channel":{"type":"string","enum":["lab","panel","internal","store"],"default":"lab","description":"Release channel of a template package."},
                "build_number":{"type":"integer","minimum":1,"maximum":2100000000,"description":"Store build number of a template package (Android versionCode). Refused on --package dev; default 1."},
                "orientation":{"type":"string","enum":["portrait","landscape"],"description":"Android only: lock the activity orientation."},
                "restore":{"type":"string","enum":["exact","progress_only"],"description":"Android only: the mobile restore policy. exact (default) continues the exact checkpoint when compatible; progress_only always restores durable progress."},
                "no_debuggable":{"type":"boolean","default":false,"description":"Android only, with package aab and channel lab: render the lab build type with debuggable false. Lab reports are pulled from external files."},
                "icon":{"type":"string","description":"Android only: directory of launcher icon PNGs (project-relative over MCP and HTTP; the CLI accepts any path). Dev route reads icon.png (192-1024 px square); aab and project read foreground.png and monochrome.png (432-1024 px square) and background.txt (#RRGGBB)."},
                "app_name":{"type":"string","minLength":1,"maxLength":80,"description":"Optional packaged app display and bundle name. ASCII letters, digits, spaces, periods, hyphens and underscores."},
                "app_id":{"type":"string","minLength":3,"maxLength":200,"description":"Required for packaged apps: stable lowercase reverse-DNS identity. Android segments cannot contain hyphens. Changing it changes local save storage."},
                "app_version":{"type":"string","maxLength":32,"default":"0.1.0","description":"Three nonnegative numeric components, for example 1.0.0."},
                "backend":{"type":"string","enum":["auto","webgl","webgpu","native"],"description":"Omitted: native for macos, windows, linux, android and ios; webgl for web. webgl, webgpu and auto select the opt-in WebView shell on macos and windows."},
                "width":{"type":"integer","minimum":320,"maximum":8192,"default":1280},
                "height":{"type":"integer","minimum":240,"maximum":8192,"default":720},
                "native_only":{"type":"boolean","default":false,"description":"Native desktop exports only: stage content with the native application and skip the Wasm/wasm-bindgen build. Default for native desktop exports unless include_web is set; retained for compatibility and the result reports web_build."},
                "include_web":{"type":"boolean","default":false,"description":"Native desktop exports only: also build and pair the Wasm/web publication (application_build.build_id) instead of skipping Wasm by default."},
                "steam_appid":{"type":"integer","minimum":1,"description":"Desktop only: write steam_appid.txt for Steamworks packaging."}
            }})
        })
        .clone()
}

/// JSON Schemas of `engine.release@1`, `engine.module@1` and `engine.declared-disclosures@1`.
pub(crate) fn release_schemas() -> Value {
    release_manifest::schemas()
}

/// `engine android-gradle-warmup`: the one online build that fills the Gradle cache.
pub fn android_gradle_warmup() -> Result<Value, CliError> {
    let sdk = fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .map_err(|error| CliError::io(Path::new(env!("CARGO_MANIFEST_DIR")), error))?;
    android::warm_gradle_cache(&sdk)
}

pub(crate) fn mcp_properties(path: Value) -> Value {
    let mut properties = options_schema()["properties"].clone();
    properties["path"] = path.clone();
    properties["output"] = path;
    properties
}

pub(crate) fn resolve_export_scene(
    project_root: &Path,
    explicit: Option<&str>,
) -> Result<String, CliError> {
    if let Some(raw) = explicit {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CliError::new(
                "invalid_export_options",
                "scene must be a non-empty project-relative path",
                json!({ "scene": raw }),
            ));
        }
        return Ok(trimmed.to_owned());
    }
    if crate::toolchain::has_manifest(project_root) {
        let (_, manifest) = crate::toolchain::manifest(project_root)?;
        if !manifest.entry_scene.trim().is_empty() {
            return Ok(manifest.entry_scene);
        }
    }
    if project_root.join("scene.json").is_file() {
        return Ok("scene.json".to_owned());
    }
    Err(CliError::new(
        "missing_scene",
        "No --scene provided and no entry_scene found in engine.toml",
        json!({ "hint": "Pass --scene <relative-scene-path> (for example --scene scenes/main.scene.json)." }),
    ))
}

impl Project {
    pub fn export_with_options(
        &self,
        relative: &str,
        web: &Path,
        output: &Path,
        mut options: ExportOptions,
    ) -> Result<Value, CliError> {
        // Cheap rejection precedes dispatch: unsupported targets and existing
        // output never trigger an expensive application or shell build.
        if options.target != ExportTarget::Web && options.shell != WebShell::Dev {
            return Err(CliError::new(
                "invalid_export_options",
                "--shell ship requires --target web",
                json!({"target":options.target}),
            ));
        }
        if let Some(app_id) = options.steam_appid {
            if !matches!(
                options.target,
                ExportTarget::Windows | ExportTarget::Macos | ExportTarget::Linux
            ) {
                return Err(CliError::new(
                    "invalid_export_options",
                    "--steam-appid requires a desktop export target (windows, macos, or linux)",
                    json!({"target":options.target,"steam_appid":app_id}),
                ));
            }
            if let Err(message) = engine_platform_host::steam::validate_steam_appid(app_id) {
                return Err(CliError::new(
                    "invalid_steam_appid",
                    message,
                    json!({"steam_appid":app_id}),
                ));
            }
        }
        options.target.validate_host()?;
        // Resolve the default once, before validation and dispatch, so a project's own
        // toolchain worker receives the same explicit backend this process validated.
        let backend = options.resolved_backend();
        options.backend = Some(backend);
        if options.target != ExportTarget::Ios && options.ios_platform.is_some() {
            return Err(CliError::new(
                "invalid_export_options",
                "ios_platform requires --target ios",
                json!({}),
            ));
        }
        if matches!(options.target, ExportTarget::Android | ExportTarget::Ios)
            && backend != DesktopBackend::Native
        {
            return Err(CliError::new(
                "invalid_export_options",
                "Mobile exports require --backend native",
                json!({}),
            ));
        }
        if options.target == ExportTarget::Linux && backend != DesktopBackend::Native {
            return Err(CliError::new(
                "invalid_export_options",
                "Linux exports require --backend native",
                json!({"target":"linux","backend":backend}),
            ));
        }

        let desktop_target = matches!(
            options.target,
            ExportTarget::Macos | ExportTarget::Windows | ExportTarget::Linux
        );
        if options.native_only && options.include_web {
            return Err(CliError::new(
                "invalid_export_options",
                "--include-web cannot be combined with --native-only",
                json!({"target":options.target,"backend":backend}),
            ));
        }
        if options.native_only && !(desktop_target && backend == DesktopBackend::Native) {
            return Err(CliError::new(
                "invalid_export_options",
                "--native-only requires a macos, windows, or linux target with the native backend",
                json!({"target":options.target,"backend":backend}),
            ));
        }
        if options.include_web && !(desktop_target && backend == DesktopBackend::Native) {
            return Err(CliError::new(
                "invalid_export_options",
                "--include-web requires a macos, windows, or linux target with the native backend",
                json!({"target":options.target,"backend":backend}),
            ));
        }

        validate_packaging(&options)?;

        // `release/release.toml` supplies the identity of a template package; a flag that
        // disagrees with it is refused here, before anything is built.
        let release = if options.target == ExportTarget::Android
            && matches!(options.package, PackageKind::Aab | PackageKind::Project)
        {
            release_manifest::load(self.root())?.map(|(release, _)| release)
        } else {
            None
        };
        if let Some(release) = &release {
            release.apply_identity(&mut options)?;
        }

        require_fresh_output(output)?;
        // An independent project's export is dispatched to its own toolchain, whose worker
        // starts with a cargo build; the release refusals (release.toml, history freeze, module
        // merge, declared disclosures) therefore run here first.
        let is_scripted = crate::scripted_runtime::is_scripted_project(self.root());
        if release.is_some() && crate::toolchain::has_manifest(self.root()) && !is_scripted {
            let sdk = crate::toolchain::manifest(self.root())?.1.engine_path;
            android::preflight(self, release.as_ref(), options.channel, &sdk)?;
        }
        let desktop = if options.target == ExportTarget::Web {
            if options.app_name.is_some()
                || options.app_id.is_some()
                || options.app_version.is_some()
                || options.width.is_some()
                || options.height.is_some()
                || backend != DesktopBackend::Webgl
            {
                return Err(CliError::new(
                    "invalid_export_options",
                    "Desktop settings require a macos, windows, or linux export target",
                    json!({"target":"web"}),
                ));
            }
            None
        } else {
            Some(desktop_config(self, &options)?)
        };
        // A native desktop package contains no browser runtime, so it does not need the
        // web build. Stage it with the native application alone when asked to, or when
        // this host cannot produce the paired Wasm build (`docs/desktop-exports.md`).
        // Inside a compiled application worker the parent has already decided.
        if let Some(config) = &desktop
            && desktop_target
            && backend == DesktopBackend::Native
            && !engine_runtime::has_application()
            && let Some(reason) =
                native_only_reason(self, web, options.native_only, options.include_web)
        {
            return self.export_native_only(relative, output, &options, config.clone(), reason);
        }
        if let Some(result) = crate::toolchain::dispatch(
            self.root(),
            "export",
            json!({"path":relative,"web":web,"output":output,"options":options}),
        ) {
            return result;
        }
        let Some(config) = desktop else {
            return self.export_web_shell(relative, web, output, options.shell);
        };
        let sdk = resolve_sdk_root(self.root())?;
        if options.target == ExportTarget::Ios {
            return ios::package(
                self,
                relative,
                web,
                output,
                config,
                &sdk,
                options.ios_platform.unwrap_or_default(),
            );
        }
        if options.target == ExportTarget::Android {
            android::validate_id(&config.app_id)?;
            let request = android::Request {
                options: &options,
                release: release.as_ref(),
            };
            return android::package(self, relative, web, output, config, &sdk, &request);
        }
        package_desktop_with_steam(
            self,
            output,
            options.target,
            config,
            options.steam_appid,
            |project, player| project.export_web_payload(relative, web, player),
            |project| {
                if backend == DesktopBackend::Native {
                    crate::toolchain::build_native_player(
                        project.root(),
                        &sdk,
                        crate::toolchain::BuildProfile::Release,
                        None,
                    )
                } else {
                    crate::toolchain::build_shell(project.root(), &sdk)
                }
            },
        )
    }
}

/// Why a native desktop export skips the web build, or `None` to keep the paired route.
/// Native desktop packages contain no browser runtime, so they skip Wasm by default
/// (`native_backend_default`) unless `--include-web` (`include_web: true`) opts back
/// into the paired native/Wasm publication route.
fn native_only_reason(
    project: &Project,
    web: &Path,
    requested: bool,
    include_web: bool,
) -> Option<&'static str> {
    if requested {
        return Some("requested");
    }
    if !include_web {
        return Some("native_backend_default");
    }
    if crate::toolchain::has_manifest(project.root())
        && !crate::scripted_runtime::is_scripted_project(project.root())
    {
        let manifest = crate::toolchain::manifest(project.root()).ok()?.1;
        crate::toolchain::web_build_prerequisite_missing(&manifest)
            .then_some("wasm_bindgen_unavailable")
    } else {
        // The bundled player's generated Wasm lives in `web/pkg` (`scripts/build-web.sh`).
        let effective_web = crate::project::effective_scripted_web_dir(project.root(), web);
        (!effective_web.join("pkg").is_dir()).then_some("web_build_missing")
    }
}

impl Project {
    /// Native desktop packaging without the web build. An independent project compiles
    /// the same private worker and player as `engine play` for the release profile and
    /// publishes nothing; the bundled application stages its content in this process.
    fn export_native_only(
        &self,
        relative: &str,
        output: &Path,
        options: &ExportOptions,
        config: engine_desktop::DesktopConfig,
        reason: &'static str,
    ) -> Result<Value, CliError> {
        use crate::toolchain::{BuildProfile, native_play};
        let profile = BuildProfile::Release;
        let mut exported = if crate::toolchain::has_manifest(self.root())
            && !crate::scripted_runtime::is_scripted_project(self.root())
        {
            let sdk = crate::toolchain::manifest(self.root())?.1.engine_path;
            let (build, selection) = native_play::native_play_build(self.root(), profile)?;
            let expected = build.expected();
            let root = self.root().to_path_buf();
            package_desktop_with_steam(
                self,
                output,
                options.target,
                config,
                options.steam_appid,
                |_, player| {
                    // The build guard keeps the worker artifact in place until it has staged.
                    let _selection = selection;
                    native_play::stage_content(
                        &root,
                        &build,
                        relative,
                        player,
                        native_play::ContentPurpose::Export,
                    )
                },
                |project| {
                    crate::toolchain::build_native_player(
                        project.root(),
                        &sdk,
                        profile,
                        Some(&expected),
                    )
                },
            )?
        } else {
            let sdk = resolve_sdk_root(self.root())?;
            package_desktop_with_steam(
                self,
                output,
                options.target,
                config,
                options.steam_appid,
                |project, player| project.export_bundled_native_content(relative, player),
                |project| {
                    crate::toolchain::build_native_player(project.root(), &sdk, profile, None)
                },
            )?
        };
        exported["web_build"] = json!({"status":"skipped","reason":reason});
        Ok(exported)
    }
}

/// Cheap rejection of packaging flags on targets that cannot honour them, before
/// any build starts. Later packages add kinds; none renames these.
fn validate_packaging(options: &ExportOptions) -> Result<(), CliError> {
    let served = match (options.package, options.target) {
        (PackageKind::Dev, _) => true,
        (PackageKind::Aab | PackageKind::Project, ExportTarget::Android) => true,
        (PackageKind::App | PackageKind::Archive | PackageKind::Ipa, ExportTarget::Ios) => {
            return Err(CliError::new(
                "package_unsupported",
                "iOS template packaging is not available in this engine build",
                json!({"package":options.package,"target":options.target}),
            ));
        }
        _ => false,
    };
    if !served {
        return Err(CliError::new(
            "package_unsupported",
            "This packaging route does not exist for the export target",
            json!({"package":options.package,"target":options.target}),
        ));
    }
    if options.no_debuggable
        && !(options.package == PackageKind::Aab
            && options.channel == ReleaseChannel::Lab
            && options.target == ExportTarget::Android)
    {
        return Err(CliError::new(
            "debuggable_channel",
            "--no-debuggable requires --target android --package aab --channel lab",
            json!({"package":options.package,"channel":options.channel,"target":options.target}),
        ));
    }
    if options.target != ExportTarget::Android
        && (options.orientation.is_some() || options.icon.is_some() || options.restore.is_some())
    {
        return Err(CliError::new(
            "invalid_export_options",
            "--orientation, --icon and --restore require --target android",
            json!({"target":options.target}),
        ));
    }
    if options.package.is_dev() {
        if options.build_number.is_some() || !options.channel.is_lab() {
            return Err(CliError::new(
                "invalid_export_options",
                "--channel and --build-number require a template --package",
                json!({"package":options.package}),
            ));
        }
        return Ok(());
    }
    if options.package == PackageKind::Project
        && !matches!(
            options.channel,
            ReleaseChannel::Lab | ReleaseChannel::Internal
        )
    {
        return Err(CliError::new(
            "channel_unsupported",
            "--package project serves the lab and internal channels",
            json!({"channel":options.channel}),
        ));
    }
    if options
        .build_number
        .is_some_and(|n| !(1..=MAX_BUILD_NUMBER).contains(&n))
    {
        return Err(CliError::new(
            "invalid_export_options",
            "--build-number must be 1 to 2100000000",
            json!({"build_number":options.build_number}),
        ));
    }
    Ok(())
}

pub(crate) fn desktop_config(
    project: &Project,
    options: &ExportOptions,
) -> Result<engine_desktop::DesktopConfig, CliError> {
    let name = match &options.app_name {
        Some(name) => name.clone(),
        None if crate::toolchain::has_manifest(project.root()) => {
            crate::toolchain::manifest(project.root())?.1.name
        }
        None => project
            .root()
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    };
    let id: String = match options.app_id.as_deref() {
        Some(explicit) => explicit.to_owned(),
        None if crate::scripted_runtime::is_scripted_project(project.root()) => {
            default_scripted_app_id(&name)
        }
        None => {
            return Err(CliError::new(
                "invalid_export_options",
                "Desktop export requires an explicit stable app_id",
                json!({"field":"app_id","example":"com.example.my-game"}),
            ));
        }
    };
    validate_bundle_name(&name)?;
    let config = engine_desktop::DesktopConfig {
        format: "engine-desktop".into(),
        version: 1,
        app_name: name,
        app_id: id,
        app_version: options
            .app_version
            .clone()
            .unwrap_or_else(|| "0.1.0".into()),
        backend: match options.resolved_backend() {
            DesktopBackend::Auto => engine_desktop::RendererBackend::Auto,
            DesktopBackend::Webgl => engine_desktop::RendererBackend::Webgl,
            DesktopBackend::Webgpu => engine_desktop::RendererBackend::Webgpu,
            DesktopBackend::Native => engine_desktop::RendererBackend::Native,
        },
        width: options.width.unwrap_or(1280),
        height: options.height.unwrap_or(720),
        ui_raster: engine_desktop::UiRaster::default(),
        restore: match options.restore {
            Some(RestoreOption::ProgressOnly) => engine_desktop::RestorePolicy::ProgressOnly,
            Some(RestoreOption::Exact) | None => engine_desktop::RestorePolicy::Exact,
        },
        payloads: Vec::new(),
    };
    // Payload membership is checked after staging. Validate metadata here using
    // the shared contract rather than letting Cargo run for a malformed request.
    validate_metadata(&config)?;
    Ok(config)
}

fn resolve_sdk_root(project_root: &Path) -> Result<PathBuf, CliError> {
    if crate::toolchain::has_manifest(project_root) {
        let path = crate::toolchain::manifest(project_root)?.1.engine_path;
        if !path.as_os_str().is_empty() {
            return Ok(path);
        }
    }
    fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .map_err(|error| CliError::io(project_root, error))
}

fn default_scripted_app_id(name: &str) -> String {
    let mut slug = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        }
    }
    if slug.is_empty() || !slug.as_bytes()[0].is_ascii_lowercase() {
        slug.insert_str(0, "game");
    }
    slug.truncate(60);
    format!("dev.kiln.{slug}")
}

fn validate_bundle_name(name: &str) -> Result<(), CliError> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ]
    .contains(&stem.as_str());
    if name.is_empty()
        || name.len() > 80
        || !name.as_bytes()[0].is_ascii_alphanumeric()
        || name.ends_with(['.', ' '])
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b" ._-".contains(&byte))
        || reserved
    {
        return Err(CliError::new(
            "invalid_export_options",
            "App name must be a portable filename of 1–80 ASCII letters, digits, spaces, periods, hyphens or underscores",
            json!({"field":"app_name","actual":name}),
        ));
    }
    Ok(())
}

fn validate_metadata(config: &engine_desktop::DesktopConfig) -> Result<(), CliError> {
    config.validate_metadata().map_err(|message| {
        CliError::new(
            "invalid_export_options",
            message,
            json!({"schema":options_schema()}),
        )
    })
}

fn require_fresh_output(output: &Path) -> Result<(), CliError> {
    match fs::symlink_metadata(output) {
        Ok(_) => Err(CliError::new(
            "output_exists",
            "Export directory already exists",
            json!({"path":output}),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CliError::io(output, error)),
    }
}

/// Packages one desktop player. `stage_payload` admits the content into the
/// package's `player` directory and returns its export (`manifest`); export
/// stages the web payload, native play stages content only. The final source
/// check follows the profile that export's `application_build` names.
pub(crate) fn package_desktop(
    project: &Project,
    output: &Path,
    target: ExportTarget,
    config: engine_desktop::DesktopConfig,
    stage_payload: impl FnOnce(&Project, &Path) -> Result<Value, CliError>,
    build_shell: impl FnOnce(&Project) -> Result<Value, CliError>,
) -> Result<Value, CliError> {
    package_desktop_with_steam(
        project,
        output,
        target,
        config,
        None,
        stage_payload,
        build_shell,
    )
}

pub(crate) fn package_desktop_with_steam(
    project: &Project,
    output: &Path,
    target: ExportTarget,
    mut config: engine_desktop::DesktopConfig,
    steam_appid: Option<u32>,
    stage_payload: impl FnOnce(&Project, &Path) -> Result<Value, CliError>,
    build_shell: impl FnOnce(&Project) -> Result<Value, CliError>,
) -> Result<Value, CliError> {
    if let Some(app_id) = steam_appid
        && let Err(message) = engine_platform_host::steam::validate_steam_appid(app_id)
    {
        return Err(CliError::new(
            "invalid_steam_appid",
            message,
            json!({"steam_appid": app_id}),
        ));
    }
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| CliError::io(parent, error))?;
    let staging = parent.join(format!(".engine-desktop-{}", Uuid::new_v4()));
    fs::create_dir(&staging).map_err(|error| CliError::io(&staging, error))?;
    let attempt = (|| {
        let app_name = config.app_name.clone();
        let (resources, executable, launch_path) = match target {
            ExportTarget::Macos => {
                let bundle = PathBuf::from(format!("{app_name}.app"));
                (
                    bundle.join("Contents/Resources"),
                    bundle.join("Contents/MacOS/engine-game"),
                    bundle,
                )
            }
            ExportTarget::Windows => (
                PathBuf::new(),
                PathBuf::from("engine-game.exe"),
                PathBuf::from("engine-game.exe"),
            ),
            ExportTarget::Linux => (
                PathBuf::new(),
                PathBuf::from("engine-game"),
                PathBuf::from("engine-game"),
            ),
            ExportTarget::Web | ExportTarget::Android | ExportTarget::Ios => {
                unreachable!("desktop packaging requires a desktop target")
            }
        };
        let resources_path = staging.join(&resources);
        fs::create_dir_all(&resources_path)
            .map_err(|error| CliError::io(&resources_path, error))?;
        let player = resources_path.join("player");
        let web_export = stage_payload(project, &player)?;
        // Staging has returned and dropped its authored guard. Cargo
        // runs against this private immutable snapshot, never under scene locks.
        let mut shell = build_shell(project)?;
        let prepared_payloads = if config.backend == engine_desktop::RendererBackend::Native {
            Some(prepare_native_content(&player, &web_export)?)
        } else {
            None
        };

        let source = PathBuf::from(shell["executable"].as_str().ok_or_else(|| {
            CliError::new(
                "desktop_build_missing",
                "Shell build returned no executable",
                shell.clone(),
            )
        })?);
        let profile = serde_json::from_value(shell["profile"].clone()).unwrap_or_default();
        let executable_limit = crate::toolchain::executable_limit(profile);
        let expected_sha = shell["sha256"].as_str();
        let executable_path = staging.join(&executable);
        fs::create_dir_all(executable_path.parent().expect("executable parent"))
            .map_err(|error| CliError::io(&executable_path, error))?;
        let (actual_sha, _) = crate::store::atomic_copy_and_hash_new(
            &source,
            &executable_path,
            executable_limit,
            expected_sha,
            || {
                CliError::new(
                    "desktop_build_changed",
                    "Shell executable changed after compilation",
                    json!({"path": source}),
                )
            },
        )?;
        if shell["sha256"] != actual_sha {
            return Err(CliError::new(
                "desktop_build_changed",
                "Shell executable changed after compilation",
                json!({"path": source}),
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&executable_path, fs::Permissions::from_mode(0o755))
                .map_err(|error| CliError::io(&executable_path, error))?;
        }
        config.payloads = match prepared_payloads {
            Some(payloads) => payloads,
            None => payload_index(&player)?,
        };
        config
            .validate()
            .map_err(|message| CliError::new("invalid_desktop_package", message, json!({})))?;
        let config_path = resources_path.join("desktop.json");
        atomic_write_new(
            &config_path,
            &serde_json::to_vec_pretty(&config).map_err(crate::serialization_error)?,
        )?;
        if target == ExportTarget::Macos {
            let plist = macos_plist(&config);
            atomic_write_new(
                &staging.join(&launch_path).join("Contents/Info.plist"),
                plist.as_bytes(),
            )?;
        }
        if config.backend == engine_desktop::RendererBackend::Native {
            native_check::verify(&executable_path, &resources_path)?;
        }
        if let Some(expected) = web_export["manifest"]["application_build"]["source_hash"].as_str()
        {
            let status = crate::toolchain::status(project.root())?;
            let profile = web_export["manifest"]["application_build"]["profile"]
                .as_str()
                .unwrap_or("release");
            let current = &status["retained_profiles"][profile]["current_source_hash"];
            if current.as_str() != Some(expected) {
                return Err(CliError::new(
                    "build_inputs_changed",
                    "Application source changed during desktop packaging; retry export",
                    json!({"expected":expected,"actual":current}),
                ));
            }
        }
        if let Some(app_id) = steam_appid {
            engine_platform_host::steam::write_steam_appid_file(&staging, app_id).map_err(
                |message| {
                    CliError::new(
                        "steam_appid_write_failed",
                        message,
                        json!({"steam_appid": app_id}),
                    )
                },
            )?;
        }
        let payloads = package_index(&staging, Some((&executable, executable_limit)))?;
        // The package records stable build evidence, not this machine's private
        // Cargo cache location. The delivered executable has its own relative
        // manifest address and payload hash below.
        if let Some(provenance) = shell.as_object_mut() {
            provenance.remove("executable");
        }
        let mut manifest = json!({
            "format_version":1,"engine_version":env!("CARGO_PKG_VERSION"),"package_kind":"desktop_player",
            "target":target,"target_arch":shell["target_arch"],"target_triple":shell["target_triple"],"app_name":app_name,
            "app_id":config.app_id,"app_version":config.app_version,"backend":config.backend,
            "launch_path":portable_path(&launch_path),"executable":portable_path(&executable),
            "web_manifest":portable_path(&resources.join("player/export-manifest.json")),
            "content_manifest":portable_path(&resources.join("player/export-manifest.json")),
            "desktop_config":portable_path(&resources.join("desktop.json")),
            "scene_revision":web_export["manifest"]["scene_revision"],
            "application_build":web_export["manifest"]["application_build"],
            "shell_build":shell,"payloads":payloads,
            "signing":{"status":"unsigned","notarized":false},
            "runtime_requirement": if target == ExportTarget::Linux {"Linux Vulkan GPU and audio devices; no WebView"} else if config.backend == engine_desktop::RendererBackend::Native {"Native OS GPU and audio devices; no WebView"} else if target == ExportTarget::Windows {"Windows 10 or later with WebView2 Runtime"} else {"macOS 13 or later; system WKWebView"},
            "development_service_required":false,"studio_included":false,"service_routes":[],
            "storage":{"scope":"per_user_app_id","app_id":config.app_id,"survives_relaunch":true},
            "build_scope":if config.backend == engine_desktop::RendererBackend::Native {"native Rust application factory and shared wgpu renderer for host OS and architecture"} else {"native shell for the host OS and architecture; unchanged Wasm simulation"}
        });
        if let Some(app_id) = steam_appid
            && let Some(obj) = manifest.as_object_mut()
        {
            obj.insert("steam_appid".into(), json!(app_id));
        }
        atomic_write_new(
            &staging.join("export-manifest.json"),
            &serde_json::to_vec_pretty(&manifest).map_err(crate::serialization_error)?,
        )?;
        publish_desktop(&staging, output)?;
        let mut result = json!({
            "output": fs::canonicalize(output).map_err(|error| CliError::io(output, error))?,
            "manifest": manifest,
            "launch_path": fs::canonicalize(output.join(&launch_path)).map_err(|error| CliError::io(output, error))?,
        });
        if let Some(app_id) = steam_appid
            && let Some(obj) = result.as_object_mut()
        {
            obj.insert("steam_appid".into(), json!(app_id));
        }
        Ok(result)
    })();
    if attempt.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    attempt
}

fn portable_path(path: &Path) -> String {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn prepare_native_content(
    player: &Path,
    web_export: &Value,
) -> Result<Vec<engine_desktop::DesktopPayload>, CliError> {
    // The common exporter has already admitted the complete content and
    // application. Native delivery retains content, not a browser runtime.
    for entry in fs::read_dir(player).map_err(|e| CliError::io(player, e))? {
        let entry = entry.map_err(|e| CliError::io(player, e))?;
        if ![
            "assets",
            "assets.index.json",
            "scene.json",
            "world.json",
            "export-manifest.json",
            "CREDITS.md",
            "platform.json",
        ]
        .contains(&entry.file_name().to_string_lossy().as_ref())
        {
            let path = entry.path();
            if entry
                .file_type()
                .map_err(|e| CliError::io(&path, e))?
                .is_dir()
            {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            }
            .map_err(|e| CliError::io(&path, e))?;
        }
    }
    let mut all_payloads = payload_index(player)?;
    let mut content = web_export["manifest"].clone();
    content["package_kind"] = json!("native_content");
    content.as_object_mut().unwrap().remove("entrypoint");
    content["payloads"] = serde_json::to_value(
        all_payloads
            .iter()
            .filter(|p| p.path != "export-manifest.json")
            .collect::<Vec<_>>(),
    )
    .map_err(crate::serialization_error)?;
    let manifest_bytes = serde_json::to_vec_pretty(&content).map_err(crate::serialization_error)?;
    crate::store::atomic_write(&player.join("export-manifest.json"), &manifest_bytes)?;
    let manifest_entry = engine_desktop::DesktopPayload {
        path: "export-manifest.json".into(),
        sha256: digest(&manifest_bytes),
        bytes: manifest_bytes.len() as u64,
    };
    if let Some(existing) = all_payloads
        .iter_mut()
        .find(|p| p.path == "export-manifest.json")
    {
        *existing = manifest_entry;
    } else {
        let pos = all_payloads.partition_point(|p| p.path.as_str() < "export-manifest.json");
        all_payloads.insert(pos, manifest_entry);
    }
    Ok(all_payloads)
}

/// Per-file bound for every package file except the player executable, and the
/// bound on `player/` content (`docs/desktop-exports.md`).
const PAYLOAD_FILE_LIMIT: u64 = 128 * 1024 * 1024;
const PLAYER_CONTENT_LIMIT: u64 = 256 * 1024 * 1024;

fn payload_index(root: &Path) -> Result<Vec<engine_desktop::DesktopPayload>, CliError> {
    package_index(root, None)
}

/// Indexes every file under `root`. `executable` names the player executable,
/// relative to `root`, and its profile's read bound
/// (`crate::toolchain::executable_limit`); the whole package may then hold that
/// executable plus the player content bound. Without it every file keeps the
/// payload bound and the total stays 384 MiB.
fn package_index(
    root: &Path,
    executable: Option<(&Path, u64)>,
) -> Result<Vec<engine_desktop::DesktopPayload>, CliError> {
    struct Bounds {
        executable: Option<(PathBuf, u64)>,
        total: u64,
    }
    fn collect(
        root: &Path,
        directory: &Path,
        bounds: &Bounds,
        pending: &mut Vec<(PathBuf, String, u64)>,
    ) -> Result<(), CliError> {
        let mut entries = fs::read_dir(directory)
            .map_err(|error| CliError::io(directory, error))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| CliError::io(directory, error))?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let kind = entry
                .file_type()
                .map_err(|error| CliError::io(&entry.path(), error))?;
            if kind.is_symlink() || (!kind.is_dir() && !kind.is_file()) {
                return Err(CliError::new(
                    "desktop_payload_invalid",
                    "Desktop packages may contain only regular files and directories",
                    json!({"path":entry.path()}),
                ));
            }
            if kind.is_dir() {
                collect(root, &entry.path(), bounds, pending)?;
            } else {
                let path = entry.path();
                if pending.len() >= 4096 {
                    return Err(CliError::new(
                        "size_limit",
                        "Desktop package exceeds its bounded file or byte limit",
                        json!({"maximum_files":4096,"maximum_bytes":bounds.total}),
                    ));
                }
                let maximum = match &bounds.executable {
                    Some((executable, limit)) if *executable == path => *limit,
                    _ => PAYLOAD_FILE_LIMIT,
                };
                let rel = portable_path(path.strip_prefix(root).expect("walked payload root"));
                pending.push((path, rel, maximum));
            }
        }
        Ok(())
    }
    let bounds = Bounds {
        total: PLAYER_CONTENT_LIMIT + executable.map_or(PAYLOAD_FILE_LIMIT, |(_, limit)| limit),
        executable: executable.map(|(path, limit)| (root.join(path), limit)),
    };
    let mut pending = Vec::new();
    collect(root, root, &bounds, &mut pending)?;

    let hashed: Vec<Result<(String, String, u64), CliError>> = if pending.len() >= 16 {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .min(8)
            .min(pending.len());
        if workers <= 1 {
            pending
                .into_iter()
                .map(|(path, rel, maximum)| {
                    let (sha256, size) = bounded_file_digest(&path, maximum)?;
                    Ok((rel, sha256, size))
                })
                .collect()
        } else {
            let chunk_size = pending.len().div_ceil(workers);
            std::thread::scope(|scope| {
                let handles: Vec<_> = pending
                    .chunks(chunk_size)
                    .map(|chunk| {
                        scope.spawn(move || {
                            chunk
                                .iter()
                                .map(|(path, rel, maximum)| {
                                    let (sha256, size) = bounded_file_digest(path, *maximum)?;
                                    Ok((rel.clone(), sha256, size))
                                })
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                let mut out = Vec::with_capacity(pending.len());
                for handle in handles {
                    out.extend(handle.join().expect("package_index worker panicked"));
                }
                out
            })
        }
    } else {
        pending
            .into_iter()
            .map(|(path, rel, maximum)| {
                let (sha256, size) = bounded_file_digest(&path, maximum)?;
                Ok((rel, sha256, size))
            })
            .collect()
    };

    let mut files = Vec::with_capacity(hashed.len());
    let mut total_bytes = 0u64;
    for item in hashed {
        let (path, sha256, size) = item?;
        total_bytes = total_bytes.saturating_add(size);
        if total_bytes > bounds.total {
            return Err(CliError::new(
                "size_limit",
                "Desktop package exceeds its bounded file or byte limit",
                json!({"maximum_files":4096,"maximum_bytes":bounds.total}),
            ));
        }
        files.push(engine_desktop::DesktopPayload {
            path,
            sha256,
            bytes: size,
        });
    }
    Ok(files)
}

fn macos_plist(config: &engine_desktop::DesktopConfig) -> String {
    // All interpolated metadata has already passed the portable ASCII contract.
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleExecutable</key><string>engine-game</string>
<key>CFBundleName</key><string>{}</string>
<key>CFBundleDisplayName</key><string>{}</string>
<key>CFBundleIdentifier</key><string>{}</string>
<key>CFBundleShortVersionString</key><string>{}</string>
<key>CFBundleVersion</key><string>{}</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
"#,
        config.app_name, config.app_name, config.app_id, config.app_version, config.app_version
    )
}

fn publish_desktop(staging: &Path, output: &Path) -> Result<(), CliError> {
    // create_dir is the no-overwrite reservation. Another concurrent exporter,
    // including an empty directory or dangling symlink, wins rather than loses.
    fs::create_dir(output).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            CliError::new(
                "output_exists",
                "Export directory already exists",
                json!({"path":output}),
            )
        } else {
            CliError::io(output, error)
        }
    })?;
    let mut moved = Vec::new();
    let attempt = (|| {
        for entry in fs::read_dir(staging).map_err(|error| CliError::io(staging, error))? {
            let entry = entry.map_err(|error| CliError::io(staging, error))?;
            let name = entry.file_name();
            fs::rename(entry.path(), output.join(&name))
                .map_err(|error| CliError::io(output, error))?;
            moved.push(name);
        }
        fs::remove_dir(staging).map_err(|error| CliError::io(staging, error))
    })();
    if attempt.is_err() {
        // Roll back only entries we moved. Never remove an unrelated race winner.
        for name in moved.iter().rev() {
            let _ = fs::rename(output.join(name), staging.join(name));
        }
        let _ = fs::remove_dir(output);
    }
    attempt
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::sync::mpsc;
    use std::time::Duration;

    fn fixture() -> (tempfile::TempDir, Project, PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        fs::create_dir(&root).unwrap();
        let project = Project::open(&root).unwrap();
        project.create_scene("scene.json", "empty").unwrap();
        fs::write(root.join("CREDITS.md"), "Original fixture attribution").unwrap();
        let web = directory.path().join("web");
        fs::create_dir_all(web.join("pkg")).unwrap();
        fs::create_dir_all(web.join("ship")).unwrap();
        for file in [
            "player.html",
            "ship/index.html",
            "ship/ship.js",
            "ship/ship.css",
            "ship/persistence.js",
            "ship/platform-slice.js",
            "ship/analytics-uploader.js",
            "player.js",
            "player.css",
            "player-runtime.js",
            "renderer-recovery.js",
            "playtest-recorder.js",
            "playtest-panel.js",
            "playtest.css",
            "game-host.js",
            "controller-device.js",
            "game-host-audio.js",
            "audio-reverb.js",
            "audio-stretch.js",
            "game-host-ui.js",
            "game-host-ui-masks.js",
            "game-host-ui-stylized.js",
            "game-host-ui-images.js",
            "game-host-widgets.js",
            "desktop-storage.js",
            "progress-storage.js",
            "progress-panel.js",
            "progress-cloud.js",
            "progress-cloud-panel.js",
            "package.json",
            "pkg/engine_web.js",
            "pkg/engine_web_bg.wasm",
        ] {
            fs::write(web.join(file), format!("fixture {file}")).unwrap();
        }
        (directory, project, web)
    }

    /// Shell-layout fixtures: these tests package a placeholder WebView shell, so they
    /// request that route explicitly now that an omitted backend means native.
    fn options(target: ExportTarget) -> ExportOptions {
        ExportOptions {
            target,
            backend: Some(DesktopBackend::Webgl),
            app_name: Some("Example Game".into()),
            app_id: Some("com.example.test-game".into()),
            ..ExportOptions::default()
        }
    }

    #[test]
    fn omitted_options_preserve_web_and_cli_parses_the_same_contract() {
        let options: ExportOptions = serde_json::from_value(json!({})).unwrap();
        assert_eq!(options.target, ExportTarget::Web);
        let cli = crate::Cli::try_parse_from([
            "engine",
            "export",
            "--scene",
            "scene.json",
            "--output",
            "exports/game",
            "--target",
            "macos",
            "--app-id",
            "com.example.game",
            "--app-name",
            "My Game",
            "--backend",
            "webgl",
        ])
        .unwrap();
        let crate::Command::Export { options, .. } = cli.command else {
            panic!("expected export");
        };
        assert_eq!(options.target, ExportTarget::Macos);
        assert_eq!(options.app_name.as_deref(), Some("My Game"));
        let linux_opts: ExportOptions =
            serde_json::from_value(json!({"target":"linux","backend":"native"})).unwrap();
        assert_eq!(linux_opts.target, ExportTarget::Linux);
        assert_eq!(linux_opts.backend, Some(DesktopBackend::Native));
        assert!(serde_json::from_value::<ExportOptions>(json!({"target":"plan9"})).is_err());
        assert!(
            serde_json::from_value::<ExportOptions>(json!({"target":"web","unknown":true}))
                .is_err()
        );
    }

    #[test]
    fn ship_shell_is_a_web_only_option_and_dev_requests_are_unchanged() {
        let cli = crate::Cli::try_parse_from([
            "engine",
            "export",
            "--scene",
            "scene.json",
            "--output",
            "exports/game",
            "--shell",
            "ship",
        ])
        .unwrap();
        let crate::Command::Export { options, .. } = cli.command else {
            panic!("expected export");
        };
        assert_eq!(options.shell, WebShell::Ship);
        assert_eq!(serde_json::to_value(&options).unwrap()["shell"], "ship");
        // A dev request serializes without the field, so older engine builds that
        // receive it through toolchain dispatch still accept it.
        let dev = ExportOptions::default();
        assert_eq!(dev.shell, WebShell::Dev);
        assert!(serde_json::to_value(&dev).unwrap().get("shell").is_none());
        let parsed: ExportOptions = serde_json::from_value(json!({"shell":"ship"})).unwrap();
        assert_eq!(parsed.shell, WebShell::Ship);
        assert!(serde_json::from_value::<ExportOptions>(json!({"shell":"debug"})).is_err());
        assert_eq!(
            options_schema()["properties"]["shell"]["enum"],
            json!(["dev", "ship"])
        );
        let kinds: Vec<String> = options_schema()["properties"]["package"]["enum"]
            .as_array()
            .unwrap()
            .iter()
            .map(|kind| kind.as_str().unwrap().to_string())
            .collect();
        for kind in PackageKind::value_variants() {
            let name = serde_json::to_value(kind).unwrap();
            assert!(
                kinds.contains(&name.as_str().unwrap().to_string()),
                "package schema omits {name}"
            );
        }

        let (_directory, project, web) = fixture();
        let output = project.root().join("exports/game");
        let desktop = ExportOptions {
            target: ExportTarget::Macos,
            shell: WebShell::Ship,
            ..ExportOptions::default()
        };
        assert_eq!(
            project
                .export_with_options("missing.json", &web, &output, desktop)
                .unwrap_err()
                .code,
            "invalid_export_options"
        );
        assert!(!output.exists());
    }

    #[test]
    fn ship_export_validates_and_packages_web_bindings() {
        let (_directory, project, web) = fixture();
        let source = include_str!("../../../examples/platform-fixture/platform.toml");
        let path = project.root().join("platform.toml");
        let output = project.root().join("exports/ship");
        let export = || {
            project.export_with_options(
                "scene.json",
                &web,
                &output,
                ExportOptions {
                    shell: WebShell::Ship,
                    ..ExportOptions::default()
                },
            )
        };
        fs::write(&path, source).unwrap();
        assert_eq!(export().unwrap_err().code, "invalid_platform_bindings");
        assert!(!output.exists());
        engine_runtime::install_application(|| {
            let mut builder = engine_core::EngineBuilder::new();
            builder.register_extension("engine.platform_manifest@1", json!({
                "products":[],"placements":[],"remote_config":[],"config_activation":"explicit",
                "experiments":[],"analytics":[],"user_properties":[],"notification_channels":[],
                "urls":[],"purchases_require_verification":false,"consent":{"gather_on_launch":true}
            }), ())?;
            Ok(builder)
        })
        .unwrap();
        fs::write(&path, source.replace("https://", "http://")).unwrap();
        let error = export().unwrap_err();
        assert_eq!(error.details["issues"][0]["path"], "analytics.endpoint");
        assert!(!output.exists());
        fs::write(&path, format!("play_license_key = 'mobile-only'\n{source}")).unwrap();
        let result = export().unwrap();
        let bytes = fs::read(output.join("platform.json")).unwrap();
        let config: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            config["analytics"]["endpoint"],
            "https://telemetry.example.invalid/events"
        );
        assert_eq!(config["consent"]["sheet_regime"], "gdpr");
        assert_eq!(config["channel"], "store");
        assert!(config.get("play_license_key").is_none());
        assert!(
            result["manifest"]["payloads"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["path"] == "platform.json"
                    && row["sha256"] == crate::store::digest(&bytes))
        );
    }

    #[test]
    fn ship_export_omits_development_chrome_and_marks_its_manifest() {
        let (_directory, project, web) = fixture();
        let dev = project.root().join("exports/dev");
        let ship = project.root().join("exports/ship");
        let dev_result = project.export("scene.json", &web, &dev).unwrap();
        let ship_options = ExportOptions {
            shell: WebShell::Ship,
            ..ExportOptions::default()
        };
        let ship_result = project
            .export_with_options("scene.json", &web, &ship, ship_options)
            .unwrap();

        // The dev manifest has no shell key and still ships the nav player.
        assert!(dev_result["manifest"].get("shell").is_none());
        assert_eq!(
            fs::read_to_string(dev.join("index.html")).unwrap(),
            "fixture player.html"
        );
        assert!(dev.join("playtest-panel.js").is_file());

        assert_eq!(ship_result["manifest"]["shell"], "ship");
        assert_eq!(
            fs::read_to_string(ship.join("index.html")).unwrap(),
            "fixture ship/index.html"
        );
        for kept in [
            "player.js",
            "playtest-recorder.js",
            "ship/ship.js",
            "ship/ship.css",
            "ship/persistence.js",
            "ship/platform-slice.js",
            "ship/analytics-uploader.js",
        ] {
            assert!(ship.join(kept).is_file(), "{kept} must ship");
        }
        for omitted in [
            "player.html",
            "playtest-panel.js",
            "playtest.css",
            "progress-panel.js",
            "progress-cloud.js",
            "progress-cloud-panel.js",
        ] {
            assert!(!ship.join(omitted).exists(), "{omitted} must not ship");
        }
        let listed: Vec<&str> = ship_result["manifest"]["payloads"]
            .as_array()
            .unwrap()
            .iter()
            .map(|payload| payload["path"].as_str().unwrap())
            .collect();
        assert!(listed.contains(&"ship/ship.js") && !listed.contains(&"playtest-panel.js"));
        let size = &ship_result["manifest"]["size_summary"];
        assert!(size["wasm_raw_bytes"].as_u64().is_some_and(|n| n > 0));
        assert!(size["total_bytes"].as_u64().is_some_and(|n| n > 0));
        assert!(size["logical_bytes"].as_u64().is_some_and(|n| n > 0));
        assert!(size["web_payload_bytes"].as_u64().is_some_and(|n| n > 0));
        assert!(size["scene_bytes"].as_u64().is_some_and(|n| n > 0));
        assert!(
            size["wasm_share_percent"]
                .as_f64()
                .is_some_and(|p| (0.0..=100.0).contains(&p))
        );
    }

    #[test]
    fn invalid_desktop_metadata_is_rejected_before_building() {
        let (_directory, project, _) = fixture();
        for value in [
            json!({"target":"macos"}),
            json!({"target":"macos","app_id":"../escape"}),
            json!({"target":"macos","app_id":"com.example.game","app_name":"../Game"}),
            json!({"target":"macos","app_id":"com.example.game","app_name":"CON.exe"}),
            json!({"target":"macos","app_id":"com.example.game","app_version":"1.2"}),
            json!({"target":"macos","app_id":"com.example.game","width":0}),
            json!({"target":"macos","app_id":"com.example.game","backend":"native","width":4096,"height":4096}),
        ] {
            let options = serde_json::from_value(value).unwrap();
            assert!(desktop_config(&project, &options).is_err());
        }
        assert!(!project.root().join(".engine/desktop-target").exists());
    }

    #[test]
    fn ios_options_are_discoverable_and_rejected_before_building_when_misrouted() {
        let cli = crate::Cli::try_parse_from([
            "engine",
            "export",
            "--scene",
            "scene.json",
            "--output",
            "exports/ios",
            "--target",
            "ios",
            "--ios-platform",
            "device",
            "--backend",
            "native",
            "--app-id",
            "com.example.game",
        ])
        .unwrap();
        let crate::Command::Export {
            options: parsed, ..
        } = cli.command
        else {
            panic!("expected export");
        };
        assert_eq!(parsed.target, ExportTarget::Ios);
        assert_eq!(parsed.ios_platform, Some(IosPlatform::Device));
        assert!(
            options_schema()["properties"]["target"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!("ios"))
        );
        let (_directory, project, web) = fixture();
        let output = project.root().join("exports/ios");
        let mut wrong_target = options(ExportTarget::Web);
        wrong_target.ios_platform = Some(IosPlatform::Device);
        assert_eq!(
            project
                .export_with_options("missing.json", &web, &output, wrong_target)
                .unwrap_err()
                .code,
            "invalid_export_options"
        );
        if cfg!(target_os = "macos") {
            assert_eq!(
                project
                    .export_with_options("missing.json", &web, &output, options(ExportTarget::Ios))
                    .unwrap_err()
                    .code,
                "invalid_export_options"
            );
        }
        assert!(!output.exists());
        assert!(!project.root().join(".engine/ios-player").exists());
        assert!(!project.root().join(".engine/desktop-target").exists());
    }

    #[test]
    fn packaging_flags_are_refused_on_the_wrong_target_before_any_build() {
        let code = |options: ExportOptions| validate_packaging(&options).unwrap_err().code;
        let with = |target, package, channel, build_number| ExportOptions {
            target,
            package,
            channel,
            build_number,
            ..ExportOptions::default()
        };
        let lab = ReleaseChannel::Lab;
        assert!(
            validate_packaging(&with(ExportTarget::Android, PackageKind::Aab, lab, Some(7)))
                .is_ok()
        );
        assert!(
            validate_packaging(&with(ExportTarget::Android, PackageKind::Dev, lab, None)).is_ok()
        );
        assert!(
            validate_packaging(&with(
                ExportTarget::Android,
                PackageKind::Project,
                ReleaseChannel::Internal,
                Some(7)
            ))
            .is_ok()
        );
        for package in [PackageKind::Aab, PackageKind::Project, PackageKind::App] {
            assert_eq!(
                code(with(ExportTarget::Web, package, lab, None)),
                "package_unsupported"
            );
        }
        for package in [PackageKind::Aab, PackageKind::Project, PackageKind::Ipa] {
            assert_eq!(
                code(with(ExportTarget::Ios, package, lab, None)),
                "package_unsupported"
            );
        }
        assert_eq!(
            code(with(ExportTarget::Android, PackageKind::Archive, lab, None)),
            "package_unsupported"
        );
        for channel in [ReleaseChannel::Panel, ReleaseChannel::Store] {
            assert!(
                validate_packaging(&with(
                    ExportTarget::Android,
                    PackageKind::Aab,
                    channel,
                    None
                ))
                .is_ok()
            );
            assert_eq!(
                code(with(
                    ExportTarget::Android,
                    PackageKind::Project,
                    channel,
                    None
                )),
                "channel_unsupported"
            );
        }
        // --no-debuggable: only `--target android --package aab --channel lab`.
        let nd = |target, package, channel| {
            let mut options = with(target, package, channel, None);
            options.no_debuggable = true;
            options
        };
        assert!(validate_packaging(&nd(ExportTarget::Android, PackageKind::Aab, lab)).is_ok());
        for options in [
            nd(
                ExportTarget::Android,
                PackageKind::Aab,
                ReleaseChannel::Store,
            ),
            nd(ExportTarget::Android, PackageKind::Project, lab),
            nd(ExportTarget::Android, PackageKind::Dev, lab),
            nd(ExportTarget::Web, PackageKind::Dev, lab),
        ] {
            assert_eq!(code(options), "debuggable_channel");
        }
        assert_eq!(
            code(with(ExportTarget::Android, PackageKind::Dev, lab, Some(2))),
            "invalid_export_options"
        );
        assert_eq!(
            code(with(ExportTarget::Android, PackageKind::Aab, lab, Some(0))),
            "invalid_export_options"
        );
        assert_eq!(
            code(with(
                ExportTarget::Android,
                PackageKind::Aab,
                lab,
                Some(MAX_BUILD_NUMBER + 1)
            )),
            "invalid_export_options"
        );
        // The Android-only flags pass on both Android routes and nowhere else.
        let flagged = |target, package| ExportOptions {
            orientation: Some(Orientation::Portrait),
            icon: Some("icons".into()),
            ..with(target, package, lab, None)
        };
        for package in [PackageKind::Dev, PackageKind::Aab] {
            assert!(validate_packaging(&flagged(ExportTarget::Android, package)).is_ok());
        }
        for target in [ExportTarget::Web, ExportTarget::Ios, ExportTarget::Macos] {
            assert_eq!(
                code(flagged(target, PackageKind::Dev)),
                "invalid_export_options"
            );
            for only in [
                (Some(Orientation::Landscape), None),
                (None, Some("icons".into())),
            ] {
                let options = ExportOptions {
                    orientation: only.0,
                    icon: only.1,
                    ..ExportOptions {
                        target,
                        ..ExportOptions::default()
                    }
                };
                assert_eq!(code(options), "invalid_export_options");
            }
        }
        // --restore is Android only too, with the same error.
        for restore in [RestoreOption::Exact, RestoreOption::ProgressOnly] {
            let android = ExportOptions {
                restore: Some(restore),
                ..with(ExportTarget::Android, PackageKind::Aab, lab, None)
            };
            assert!(validate_packaging(&android).is_ok());
            let ios = ExportOptions {
                restore: Some(restore),
                ..with(ExportTarget::Ios, PackageKind::Dev, lab, None)
            };
            assert_eq!(code(ios), "invalid_export_options");
        }
        // Defaults keep a development request's bytes.
        let defaults = serde_json::to_value(ExportOptions::default()).unwrap();
        for key in ["package", "orientation", "icon", "restore", "no_debuggable"] {
            assert_eq!(defaults.get(key), None, "{key}");
        }
    }

    #[test]
    fn unsupported_host_and_existing_output_are_cheap_rejections() {
        let (_directory, project, web) = fixture();
        let target = if cfg!(target_os = "macos") {
            ExportTarget::Windows
        } else {
            ExportTarget::Macos
        };
        let output = project.root().join("exports/game");
        assert_eq!(
            project
                .export_with_options("missing.json", &web, &output, options(target))
                .unwrap_err()
                .code,
            "export_target_unavailable"
        );
        fs::create_dir_all(&output).unwrap();
        fs::write(output.join("owned.txt"), "keep me").unwrap();
        assert_eq!(
            project
                .export("missing.json", &web, &output)
                .unwrap_err()
                .code,
            "output_exists"
        );
        assert_eq!(
            fs::read_to_string(output.join("owned.txt")).unwrap(),
            "keep me"
        );
        assert!(!project.root().join(".engine/desktop-target").exists());
    }

    #[test]
    fn fixture_shell_packaging_checks_both_layouts_without_claiming_native_execution() {
        for target in [
            ExportTarget::Macos,
            ExportTarget::Windows,
            ExportTarget::Linux,
        ] {
            let (_directory, project, web) = fixture();
            let output = project.root().join(format!("exports/{}", target.name()));
            let config = desktop_config(&project, &options(target)).unwrap();
            let source = project.root().join("fixture-shell");
            fs::write(&source, "layout fixture; not a native executable").unwrap();
            let value = package_desktop(&project, &output, target, config, |project, player| project.export_web_payload("scene.json", &web, player), |project| {
                // The compiler callback must not inherit the web export's source
                // guard. A separate thread can acquire the shared reader lock.
                let peer = project.clone();
                let (sender, receiver) = mpsc::channel();
                std::thread::spawn(move || {
                    let guard = peer.authored_guard();
                    sender.send(guard.is_ok()).unwrap();
                });
                assert!(receiver.recv_timeout(Duration::from_secs(2)).unwrap());
                Ok(json!({"executable":source,"sha256":digest(b"layout fixture; not a native executable"),"test_fixture":true}))
            }).unwrap();
            assert_eq!(value["manifest"]["package_kind"], "desktop_player");
            assert_eq!(
                value["manifest"]["target"],
                serde_json::to_value(target).unwrap()
            );
            assert_eq!(value["manifest"]["application_build"], Value::Null);
            assert!(value["manifest"]["shell_build"].get("executable").is_none());
            assert_eq!(
                value["manifest"]["shell_build"]["sha256"],
                digest(b"layout fixture; not a native executable")
            );
            let manifest: Value =
                serde_json::from_slice(&fs::read(output.join("export-manifest.json")).unwrap())
                    .unwrap();
            let nested = output.join(manifest["web_manifest"].as_str().unwrap());
            let web_manifest: Value = serde_json::from_slice(&fs::read(&nested).unwrap()).unwrap();
            assert_eq!(web_manifest["package_kind"], "standalone_player");
            let config_path =
                fs::canonicalize(output.join(manifest["desktop_config"].as_str().unwrap()))
                    .unwrap();
            let verified = engine_desktop::verify_package(
                &config_path,
                &config_path.parent().unwrap().join("player"),
            )
            .unwrap();
            assert_eq!(verified.config.app_id, "com.example.test-game");
            assert!(
                verified
                    .config
                    .payloads
                    .iter()
                    .any(|payload| payload.path == "CREDITS.md")
            );
            assert!(
                verified
                    .config
                    .payloads
                    .iter()
                    .any(|payload| payload.path == "desktop-storage.js")
            );
            assert!(!nested.parent().unwrap().join("app.js").exists());
            assert_eq!(
                project.describe().unwrap()["scenes"]
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );
            if target == ExportTarget::Macos {
                assert!(
                    output
                        .join("Example Game.app/Contents/Info.plist")
                        .is_file()
                );
                assert!(
                    output
                        .join("Example Game.app/Contents/MacOS/engine-game")
                        .is_file()
                );
            } else if target == ExportTarget::Windows {
                assert!(output.join("engine-game.exe").is_file());
            } else {
                assert!(output.join("engine-game").is_file());
                assert!(output.join("desktop.json").is_file());
                assert_eq!(manifest["executable"], "engine-game");
                assert_eq!(manifest["launch_path"], "engine-game");
            }
            let existing = fs::read(output.join("export-manifest.json")).unwrap();
            assert_eq!(
                publish_desktop(project.root(), &output).unwrap_err().code,
                "output_exists"
            );
            assert_eq!(
                fs::read(output.join("export-manifest.json")).unwrap(),
                existing
            );
        }
    }

    #[test]
    fn dev_player_over_the_payload_bound_packages_and_release_refuses_it() {
        use crate::toolchain::BuildProfile;
        // A real game's dev player is over 128 MiB (Hoardkeeper's is 164 MB).
        let size = PAYLOAD_FILE_LIMIT + 1;
        let sha256 = digest(&vec![0; size as usize]);
        for profile in [BuildProfile::Dev, BuildProfile::Release] {
            let (_directory, project, web) = fixture();
            let output = project.root().join("exports/game");
            let config = desktop_config(&project, &options(ExportTarget::Macos)).unwrap();
            let source = project.root().join("fixture-shell");
            fs::File::create(&source).unwrap().set_len(size).unwrap();
            let result = package_desktop(
                &project,
                &output,
                ExportTarget::Macos,
                config,
                |project, player| project.export_web_payload("scene.json", &web, player),
                |_| Ok(json!({"executable":source,"sha256":sha256,"profile":profile})),
            );
            if profile == BuildProfile::Release {
                assert_eq!(result.unwrap_err().code, "size_limit");
                assert!(!output.exists());
                continue;
            }
            let manifest = result.unwrap()["manifest"].clone();
            let executable = manifest["payloads"]
                .as_array()
                .unwrap()
                .iter()
                .find(|payload| payload["path"] == manifest["executable"])
                .unwrap();
            assert_eq!(executable["bytes"], size);
            assert_eq!(executable["sha256"], sha256);
        }
    }

    #[test]
    fn failed_shell_build_cleans_private_stage_and_does_not_publish() {
        let (_directory, project, web) = fixture();
        let output = project.root().join("exports/game");
        let config = desktop_config(&project, &options(ExportTarget::Windows)).unwrap();
        let error = package_desktop(
            &project,
            &output,
            ExportTarget::Windows,
            config,
            |project, player| project.export_web_payload("scene.json", &web, player),
            |_| {
                Err(CliError::new(
                    "fixture_failure",
                    "Injected build failure",
                    json!({}),
                ))
            },
        )
        .unwrap_err();
        assert_eq!(error.code, "fixture_failure");
        assert!(!output.exists());
        assert_eq!(fs::read_dir(output.parent().unwrap()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn dangling_output_links_and_linked_payloads_are_rejected() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("output");
        symlink(directory.path().join("missing"), &output).unwrap();
        assert_eq!(
            require_fresh_output(&output).unwrap_err().code,
            "output_exists"
        );
        let payload = directory.path().join("payload");
        fs::create_dir(&payload).unwrap();
        symlink(directory.path().join("missing"), payload.join("linked")).unwrap();
        assert_eq!(
            payload_index(&payload).unwrap_err().code,
            "desktop_payload_invalid"
        );
    }

    #[test]
    fn parallel_streaming_package_index_matches_serial_digests_and_ordering() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("assets");
        fs::create_dir(&sub).unwrap();
        let mut expected = Vec::new();
        for i in 0..24u32 {
            let name = format!("assets/file-{i:02}.bin");
            let data = format!("payload-{i}-{}", "x".repeat((i as usize) * 37));
            let path = dir.path().join(&name);
            fs::write(&path, data.as_bytes()).unwrap();
            expected.push((name, digest(data.as_bytes()), data.len() as u64));
        }
        expected.sort_by(|a, b| a.0.cmp(&b.0));

        let indexed = payload_index(dir.path()).unwrap();
        let actual: Vec<_> = indexed
            .into_iter()
            .map(|p| (p.path, p.sha256, p.bytes))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn linux_export_validates_host_backend_and_target_metadata() {
        let (_directory, project, web) = fixture();
        let output = project.root().join("exports/linux-app");

        // Targets list advertises Linux native Vulkan target cleanly.
        let targets_json = targets();
        let linux_target = targets_json["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["target"] == "linux")
            .expect("linux target advertised");
        assert_eq!(linux_target["available"], cfg!(target_os = "linux"));
        assert!(
            linux_target["runtime_requirement"]
                .as_str()
                .unwrap()
                .contains("Vulkan")
        );

        // CLI parses `--target linux --backend native` cleanly.
        let cli = crate::Cli::try_parse_from([
            "engine",
            "export",
            "--scene",
            "scene.json",
            "--output",
            "exports/linux-app",
            "--target",
            "linux",
            "--backend",
            "native",
            "--app-id",
            "com.example.linux",
        ])
        .unwrap();
        let crate::Command::Export {
            options: parsed, ..
        } = cli.command
        else {
            panic!("expected Export command");
        };
        assert_eq!(parsed.target, ExportTarget::Linux);
        assert_eq!(parsed.backend, Some(DesktopBackend::Native));

        // Non-native backend fails on Linux (or host refusal on non-Linux hosts).
        let webgl_linux = ExportOptions {
            target: ExportTarget::Linux,
            backend: Some(DesktopBackend::Webgl),
            app_id: Some("com.example.linux".into()),
            ..ExportOptions::default()
        };
        let err = project
            .export_with_options("scene.json", &web, &output, webgl_linux)
            .unwrap_err();
        if cfg!(target_os = "linux") {
            assert_eq!(err.code, "invalid_export_options");
        } else {
            assert_eq!(err.code, "export_target_unavailable");
            assert_eq!(err.details["required_host_os"], "linux");
        }
    }

    #[test]
    fn omitted_backend_is_native_for_packaged_targets_and_webgl_for_web() {
        for target in [
            ExportTarget::Macos,
            ExportTarget::Windows,
            ExportTarget::Linux,
            ExportTarget::Android,
            ExportTarget::Ios,
        ] {
            let options = ExportOptions {
                target,
                ..ExportOptions::default()
            };
            assert_eq!(options.resolved_backend(), DesktopBackend::Native);
        }
        assert_eq!(
            ExportOptions::default().resolved_backend(),
            DesktopBackend::Webgl
        );
        // An explicit WebView request survives resolution on its supported targets.
        let webview = ExportOptions {
            target: ExportTarget::Macos,
            backend: Some(DesktopBackend::Webgpu),
            ..ExportOptions::default()
        };
        assert_eq!(webview.resolved_backend(), DesktopBackend::Webgpu);

        // The CLI and the JSON transports agree: no flag and no field both mean "default".
        let cli = crate::Cli::try_parse_from([
            "engine",
            "export",
            "--scene",
            "scene.json",
            "--output",
            "exports/game",
            "--target",
            "windows",
            "--app-id",
            "com.example.game",
        ])
        .unwrap();
        let crate::Command::Export { options, .. } = cli.command else {
            panic!("expected export");
        };
        assert_eq!(options.backend, None);
        assert_eq!(options.resolved_backend(), DesktopBackend::Native);
        let wire: ExportOptions =
            serde_json::from_value(json!({"target":"macos","app_id":"com.example.game"})).unwrap();
        assert_eq!(wire.backend, None);
        assert_eq!(wire.resolved_backend(), DesktopBackend::Native);

        assert_eq!(targets()["desktop"]["backend_default"], "native");
        assert!(
            options_schema()["properties"]["backend"]
                .get("default")
                .is_none()
        );
    }

    #[test]
    fn native_only_staging_needs_no_web_directory_and_matches_the_stripped_web_route() {
        let (directory, project, web) = fixture();

        // Reference: today's route stages the web player and strips the browser runtime.
        let via_web = directory.path().join("via-web");
        let web_export = project
            .export_web_payload("scene.json", &web, &via_web)
            .unwrap();
        let stripped = prepare_native_content(&via_web, &web_export).unwrap();

        // Native-only: the web directory is gone entirely before staging.
        fs::remove_dir_all(&web).unwrap();
        let direct = directory.path().join("direct");
        let staged = project
            .export_bundled_native_content("scene.json", &direct)
            .unwrap();
        for browser_file in ["index.html", "player.js", "pkg"] {
            assert!(!direct.join(browser_file).exists(), "{browser_file}");
        }
        assert!(direct.join("scene.json").is_file());
        assert_eq!(
            fs::read_to_string(direct.join("CREDITS.md")).unwrap(),
            "Original fixture attribution"
        );
        let payloads = prepare_native_content(&direct, &staged).unwrap();

        // Same delivered content either way; only the manifest (which lists it) may differ.
        let content = |list: &[engine_desktop::DesktopPayload]| {
            list.iter()
                .filter(|payload| payload.path != "export-manifest.json")
                .map(|payload| (payload.path.clone(), payload.sha256.clone(), payload.bytes))
                .collect::<Vec<_>>()
        };
        assert!(!content(&payloads).is_empty());
        assert_eq!(content(&payloads), content(&stripped));
        let manifest: Value =
            serde_json::from_slice(&fs::read(direct.join("export-manifest.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["package_kind"], "native_content");
        assert!(manifest.get("entrypoint").is_none());
    }

    #[test]
    fn native_only_is_chosen_by_default_and_include_web_opts_into_paired_route() {
        let (_directory, project, web) = fixture();
        // Native desktop exports skip Wasm by default unless `--include-web` is passed.
        assert_eq!(
            native_only_reason(&project, &web, false, false),
            Some("native_backend_default")
        );
        assert_eq!(
            native_only_reason(&project, &web, true, false),
            Some("requested")
        );
        // With `include_web = true` and `web/pkg` present, the paired route is selected.
        assert_eq!(native_only_reason(&project, &web, false, true), None);
        fs::remove_dir_all(web.join("pkg")).unwrap();
        assert_eq!(
            native_only_reason(&project, &web, false, true),
            Some("web_build_missing")
        );

        // Both `--native-only` and `--include-web` are refused where there is no native desktop player.
        for (target, backend) in [
            (ExportTarget::Web, None),
            (ExportTarget::Android, Some(DesktopBackend::Native)),
            (ExportTarget::Macos, Some(DesktopBackend::Webgl)),
        ] {
            // Host refusal precedes option checks on a foreign desktop target.
            if target.validate_host().is_err() {
                continue;
            }
            for (native_only, include_web) in [(true, false), (false, true)] {
                let err = project
                    .export_with_options(
                        "scene.json",
                        &web,
                        &project.root().join("exports/native-only"),
                        ExportOptions {
                            target,
                            backend,
                            native_only,
                            include_web,
                            app_id: Some("com.example.game".into()),
                            ..ExportOptions::default()
                        },
                    )
                    .unwrap_err();
                assert_eq!(err.code, "invalid_export_options", "{target:?}");
            }
        }
        // Combining both flags is refused over API/MCP even on a native desktop target.
        let host_desktop = if cfg!(target_os = "macos") {
            Some(ExportTarget::Macos)
        } else if cfg!(target_os = "windows") {
            Some(ExportTarget::Windows)
        } else if cfg!(target_os = "linux") {
            Some(ExportTarget::Linux)
        } else {
            None
        };
        if let Some(target) = host_desktop {
            let err = project
                .export_with_options(
                    "scene.json",
                    &web,
                    &project.root().join("exports/both"),
                    ExportOptions {
                        target,
                        native_only: true,
                        include_web: true,
                        app_id: Some("com.example.game".into()),
                        ..ExportOptions::default()
                    },
                )
                .unwrap_err();
            assert_eq!(err.code, "invalid_export_options");
        }
        let cli = crate::Cli::try_parse_from([
            "engine",
            "export",
            "--scene",
            "scene.json",
            "--output",
            "exports/game",
            "--target",
            "linux",
            "--app-id",
            "com.example.game",
            "--native-only",
        ])
        .unwrap();
        let crate::Command::Export { options, .. } = cli.command else {
            panic!("expected export");
        };
        assert!(options.native_only);
        assert!(!options.include_web);

        let cli_web = crate::Cli::try_parse_from([
            "engine",
            "export",
            "--scene",
            "scene.json",
            "--output",
            "exports/game",
            "--target",
            "linux",
            "--app-id",
            "com.example.game",
            "--include-web",
        ])
        .unwrap();
        let crate::Command::Export { options, .. } = cli_web.command else {
            panic!("expected export");
        };
        assert!(!options.native_only);
        assert!(options.include_web);

        // Omitted, neither field alters a serialized request's bytes.
        let defaults = serde_json::to_value(ExportOptions::default()).unwrap();
        assert!(defaults.get("native_only").is_none());
        assert!(defaults.get("include_web").is_none());
    }

    #[test]
    fn steam_desktop_export_validates_appid_rejects_non_desktop_and_passes_verify_package() {
        let (_directory, project, web) = fixture();

        // 1. Reject --steam-appid on non-desktop targets upfront before host/build checks.
        for (target, backend) in [
            (ExportTarget::Web, DesktopBackend::Webgl),
            (ExportTarget::Android, DesktopBackend::Native),
            (ExportTarget::Ios, DesktopBackend::Native),
        ] {
            let output = project
                .root()
                .join(format!("exports/non-desktop-{}", target.name()));
            let err = project
                .export_with_options(
                    "scene.json",
                    &web,
                    &output,
                    ExportOptions {
                        target,
                        backend: Some(backend),
                        app_id: Some("com.example.steam".into()),
                        steam_appid: Some(480),
                        ..ExportOptions::default()
                    },
                )
                .unwrap_err();
            assert_eq!(err.code, "invalid_export_options");
            assert!(!output.exists());
        }

        // 2. Reject --steam-appid 0 upfront with invalid_steam_appid.
        let zero_out = project.root().join("exports/steam-zero");
        let zero_err = project
            .export_with_options(
                "scene.json",
                &web,
                &zero_out,
                ExportOptions {
                    target: ExportTarget::Windows,
                    app_id: Some("com.example.steam".into()),
                    steam_appid: Some(0),
                    ..ExportOptions::default()
                },
            )
            .unwrap_err();
        assert_eq!(zero_err.code, "invalid_steam_appid");
        assert!(!zero_out.exists());

        // 3. Desktop package with steam_appid writes steam_appid.txt, records manifest metadata,
        //    and passes `kiln verify-package --require-steam --steam-appid 480` end-to-end!
        let output = project.root().join("exports/steam-windows");
        let shell_dir = tempfile::tempdir().unwrap();
        let fake_exe = shell_dir.path().join("engine-game.exe");
        let exe_bytes = b"MZ-steam-test-shell-binary";
        fs::write(&fake_exe, exe_bytes).unwrap();
        let exe_sha = digest(exe_bytes);

        let config = desktop_config(&project, &options(ExportTarget::Windows)).unwrap();
        let exported = package_desktop_with_steam(
            &project,
            &output,
            ExportTarget::Windows,
            config,
            Some(480),
            |project, player| project.export_web_payload("scene.json", &web, player),
            |_| {
                Ok(json!({
                    "executable": fake_exe,
                    "sha256": exe_sha,
                    "profile": "release",
                    "target_arch": std::env::consts::ARCH,
                    "target_triple": "x86_64-pc-windows-msvc"
                }))
            },
        )
        .unwrap();

        assert_eq!(exported["steam_appid"], 480);
        assert_eq!(exported["manifest"]["steam_appid"], 480);
        let appid_file = output.join(engine_platform_host::steam::STEAM_APPID_FILENAME);
        assert_eq!(fs::read_to_string(&appid_file).unwrap(), "480\n");
        assert!(
            exported["manifest"]["payloads"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["path"] == "steam_appid.txt")
        );

        let verified = crate::verify_package::verify_with_options(
            &output,
            None,
            None,
            crate::verify_package::SteamVerifyOptions {
                require_steam: true,
                expected_app_id: Some(480),
            },
        )
        .unwrap();
        assert_eq!(
            verified["passed"], true,
            "expected Steam package verification to pass: {verified}"
        );
        let steam_check = verified["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == "desktop.steam_appid")
            .expect("desktop.steam_appid check");
        assert_eq!(steam_check["passed"], true);

        // 4. Wrong expected AppID fails desktop.steam_appid; non-Steam verify still flags dev marker.
        let wrong_id = crate::verify_package::verify_with_options(
            &output,
            None,
            None,
            crate::verify_package::SteamVerifyOptions {
                require_steam: true,
                expected_app_id: Some(999),
            },
        )
        .unwrap();
        assert_eq!(wrong_id["passed"], false);

        let non_steam = crate::verify_package::verify(&output, None).unwrap();
        assert_eq!(non_steam["passed"], false);
    }

    #[test]
    fn scripted_project_resolves_entry_scene_and_exports_web_dev_and_ship_without_game_crate() {
        let (_fixture_dir, _fixture_project, web) = fixture();
        // Give the fixture Wasm binary a valid magic header so `verify_package` passes all checks.
        fs::write(web.join("pkg/engine_web_bg.wasm"), b"\0asm\x01\0\0\0").unwrap();
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let example_root = repo_root.join("examples/scripted-arcade");
        assert!(crate::scripted_runtime::is_scripted_project(&example_root));

        // 1. CLI `kiln export` accepts omitted `--scene` and resolves `entry_scene` from engine.toml.
        let cli = crate::Cli::try_parse_from([
            "kiln",
            "export",
            "--project",
            example_root.to_str().unwrap(),
            "--target",
            "web",
            "--output",
            "exports/web",
        ])
        .unwrap();
        let crate::Command::Export { scene, options, .. } = cli.command else {
            panic!("expected export");
        };
        assert!(scene.is_none());
        assert_eq!(options.target, ExportTarget::Web);
        assert_eq!(
            resolve_export_scene(&example_root, scene.as_deref()).unwrap(),
            "scenes/main.scene.json"
        );

        // 2. Web export (both `dev` and `ship` shells) packages cleanly with zero `game_crate`.
        let out_root = tempfile::tempdir().unwrap();
        let project = Project::open(&example_root).unwrap();
        let dev_out = out_root.path().join("web-dev");
        let dev_receipt = project
            .export_with_options(
                "scenes/main.scene.json",
                &web,
                &dev_out,
                ExportOptions::default(),
            )
            .unwrap();
        assert_eq!(
            dev_receipt["manifest"]["source_scene"],
            "scenes/main.scene.json"
        );
        assert_eq!(dev_receipt["manifest"]["studio_included"], false);
        assert!(dev_receipt["manifest"]["application_build"].is_null());
        assert!(dev_out.join("index.html").is_file());
        assert!(dev_out.join("scene.json").is_file());
        assert!(dev_out.join("export-manifest.json").is_file());
        assert!(dev_out.join("pkg/engine_web.js").is_file());
        assert!(dev_out.join("pkg/engine_web_bg.wasm").is_file());

        let verified_dev = crate::verify_package::verify(&dev_out, None).unwrap();
        assert_eq!(verified_dev["passed"], true, "{verified_dev}");

        let ship_out = out_root.path().join("web-ship");
        let ship_receipt = project
            .export_with_options(
                "scenes/main.scene.json",
                &web,
                &ship_out,
                ExportOptions {
                    shell: WebShell::Ship,
                    ..ExportOptions::default()
                },
            )
            .unwrap();
        assert_eq!(ship_receipt["manifest"]["shell"], "ship");
        assert!(ship_out.join("ship/ship.js").is_file());
        assert!(!ship_out.join("playtest-panel.js").exists());
        let verified_ship = crate::verify_package::verify(&ship_out, None).unwrap();
        assert_eq!(verified_ship["passed"], true, "{verified_ship}");

        // 3. Full CLI `execute(Command::Export)` with omitted `--scene` works on a scaffolded scripted project.
        let scaffold_dir = out_root.path().join("my-scripted-game");
        crate::scripted_runtime::scaffold_scripted(&scaffold_dir, false).unwrap();
        let cli_out = out_root.path().join("cli-web-export");
        let cli_receipt = crate::execute(crate::Cli {
            command: crate::Command::Export {
                project: scaffold_dir,
                scene: None,
                web: web.clone(),
                output: cli_out.clone(),
                options: ExportOptions::default(),
            },
        })
        .unwrap();
        assert_eq!(
            cli_receipt["manifest"]["source_scene"],
            "scenes/main.scene.json"
        );
        assert!(cli_out.join("index.html").is_file());
        assert!(cli_out.join("scene.json").is_file());
    }

    #[test]
    fn scripted_project_desktop_config_and_native_only_staging_work_without_game_crate_or_app_id() {
        let (_fixture_dir, _fixture_project, web) = fixture();
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let example_root = repo_root.join("examples/scripted-arcade");
        let project = Project::open(&example_root).unwrap();

        // 1. Desktop config auto-derives app_name and a valid reverse-DNS app_id when omitted.
        let auto_opts = ExportOptions {
            target: ExportTarget::Macos,
            native_only: true,
            ..ExportOptions::default()
        };
        let config = desktop_config(&project, &auto_opts).unwrap();
        assert_eq!(config.app_name, "Prism Dash");
        assert_eq!(config.app_id, "dev.kiln.prismdash");
        config.validate_metadata().unwrap();
        android::validate_id(&config.app_id).unwrap();

        // Edge-case names still generate valid reverse-DNS IDs.
        for edge in ["123", "---", "My Super Cool Game 2026!", &"A".repeat(120)] {
            let derived = default_scripted_app_id(edge);
            let mut edge_cfg = config.clone();
            edge_cfg.app_id = derived.clone();
            edge_cfg
                .validate_metadata()
                .unwrap_or_else(|e| panic!("{derived}: {e}"));
            android::validate_id(&derived).unwrap_or_else(|e| panic!("{derived}: {e:?}"));
        }

        // Explicit --app-id overrides the derived scripted default.
        let explicit_opts = ExportOptions {
            target: ExportTarget::Macos,
            app_id: Some("com.studio.prismdash".into()),
            ..ExportOptions::default()
        };
        assert_eq!(
            desktop_config(&project, &explicit_opts).unwrap().app_id,
            "com.studio.prismdash"
        );

        // 2. native_only_reason skips Wasm by default and never tries Rust toolchain checks for scripted projects.
        assert_eq!(
            native_only_reason(&project, &web, true, false),
            Some("requested")
        );
        assert_eq!(
            native_only_reason(&project, &web, false, false),
            Some("native_backend_default")
        );
        assert_eq!(native_only_reason(&project, &web, false, true), None);
        let missing_pkg_web = tempfile::tempdir().unwrap();
        assert_eq!(
            native_only_reason(&project, missing_pkg_web.path(), false, true),
            Some("web_build_missing")
        );

        // 3. Native-only content staging works cleanly without game_crate or browser files.
        let out_dir = tempfile::tempdir().unwrap();
        let staged_native = out_dir.path().join("native-content");
        let staged = project
            .export_bundled_native_content("scenes/main.scene.json", &staged_native)
            .unwrap();
        assert_eq!(staged["manifest"]["package_kind"], "native_content");
        assert_eq!(staged["manifest"]["source_scene"], "scenes/main.scene.json");
        assert!(staged_native.join("scene.json").is_file());
        assert!(staged_native.join("export-manifest.json").is_file());
        assert!(!staged_native.join("index.html").exists());
        assert!(!staged_native.join("pkg").exists());

        // 4. Full macOS native-only desktop packaging verifies startup and passes `verify_package`.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bundle_out = out_dir.path().join("macos-native-only");
            let fake_bin = out_dir.path().join("engine-native");
            let bin_bytes =
                b"#!/bin/sh\nprintf '%s' '{\"ok\":true,\"result\":{\"verified\":true}}'\n";
            fs::write(&fake_bin, bin_bytes).unwrap();
            fs::set_permissions(&fake_bin, fs::Permissions::from_mode(0o755)).unwrap();
            let bin_sha = digest(bin_bytes);

            let exported = package_desktop_with_steam(
                &project,
                &bundle_out,
                ExportTarget::Macos,
                config,
                None,
                |proj, player| proj.export_bundled_native_content("scenes/main.scene.json", player),
                |_| {
                    Ok(json!({
                        "executable": fake_bin,
                        "sha256": bin_sha,
                        "profile": "release",
                        "target_arch": std::env::consts::ARCH,
                        "target_triple": "aarch64-apple-darwin"
                    }))
                },
            )
            .unwrap();

            assert_eq!(exported["manifest"]["target"], "macos");
            assert_eq!(exported["manifest"]["app_name"], "Prism Dash");
            assert_eq!(exported["manifest"]["app_id"], "dev.kiln.prismdash");
            let resources_dir = bundle_out.join("Prism Dash.app/Contents/Resources/player");
            assert!(resources_dir.join("scene.json").is_file());
            assert!(resources_dir.join("export-manifest.json").is_file());
            assert!(!resources_dir.join("index.html").exists());
            assert!(!resources_dir.join("pkg").exists());
            let player_manifest: Value = serde_json::from_slice(
                &fs::read(resources_dir.join("export-manifest.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(player_manifest["package_kind"], "native_content");
            assert_eq!(player_manifest["source_scene"], "scenes/main.scene.json");

            let verified = crate::verify_package::verify(&bundle_out, None).unwrap();
            assert_eq!(verified["passed"], true, "{verified}");
        }
    }
}
