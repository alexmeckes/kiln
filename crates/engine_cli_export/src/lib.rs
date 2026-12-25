#![forbid(unsafe_code)]
//! Desktop packaging around shared, admitted standalone content.
//!
//! Native shells own a window and local content transport. They never reimplement
//! gameplay, select a different application build or admit authoring routes. The
//! native backend links the project's Rust factory and the shared renderer.

use engine_cli_core::{
    CliError, atomic_copy_and_hash_new, atomic_write, atomic_write_new, bounded_file_digest,
    digest, is_scripted_project, read_bounded, serialization_error,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;
pub mod android;
pub use engine_cli_package::export::{
    disclosures, modules, native_check, notices, platform, release_manifest,
};
pub mod ios;
pub mod rig_pack;
pub mod web_platform;

pub use engine_cli_core::{
    DesktopBackend, ExportOptions, ExportTarget, IosPlatform, MAX_BUILD_NUMBER, Orientation,
    PackageKind, ReleaseChannel, RestoreOption, WebShell,
};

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
                "desktop":{"signing":"unsigned","backend_default":"native","webview_backends":["webgl","webgpu","auto"],"app_id_required":false,"cross_compilation":false,"architecture":"host","backends":["webgl","webgpu","auto","native"],"native_runtime":"Rust simulation and wgpu; bounded native device capabilities"}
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
                "app_id":{"type":"string","minLength":3,"maxLength":200,"description":"Optional for packaged apps: stable lowercase reverse-DNS identity (defaults to dev.kiln.<sanitized_project_name> when omitted). Android segments cannot contain hyphens. Changing it changes local save storage."},
                "app_version":{"type":"string","maxLength":32,"default":"0.1.0","description":"Three nonnegative numeric components, for example 1.0.0."},
                "backend":{"type":"string","enum":["auto","webgl","webgpu","native"],"description":"Omitted: native for macos, windows, linux, android and ios; webgl for web. webgl, webgpu and auto select the opt-in WebView shell on macos and windows."},
                "width":{"type":"integer","minimum":320,"maximum":8192,"default":1280},
                "height":{"type":"integer","minimum":240,"maximum":8192,"default":720},
                "native_only":{"type":"boolean","default":false,"description":"Native desktop exports only: stage content with the native application and skip the Wasm/wasm-bindgen build. Default for native desktop exports unless include_web is set; retained for compatibility and the result reports web_build."},
                "include_web":{"type":"boolean","default":false,"description":"Native desktop exports only: also build and pair the Wasm/web publication (application_build.build_id) instead of skipping Wasm by default."},
                "steam_appid":{"type":"integer","minimum":1,"description":"Desktop only: write steam_appid.txt for Steamworks packaging."},
                "overwrite":{"type":"boolean","default":false,"description":"Replace an existing export output directory when it is empty or contains export-manifest.json or manifest.json; refuses arbitrary non-export directories."}
            }})
        })
        .clone()
}

/// JSON Schemas of `engine.release@1`, `engine.module@1` and `engine.declared-disclosures@1`.
pub fn release_schemas() -> Value {
    release_manifest::schemas()
}

/// `engine android-gradle-warmup`: the one online build that fills the Gradle cache.
pub fn android_gradle_warmup() -> Result<Value, CliError> {
    let sdk = fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .map_err(|error| CliError::io(Path::new(env!("CARGO_MANIFEST_DIR")), error))?;
    android::warm_gradle_cache(&sdk)
}

pub fn mcp_properties(path: Value) -> Value {
    let mut properties = options_schema()["properties"].clone();
    properties["path"] = path.clone();
    properties["output"] = path;
    properties
}

pub fn resolve_export_scene(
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
    if engine_cli_toolchain::has_manifest(project_root) {
        let (_, manifest) = engine_cli_toolchain::manifest(project_root)?;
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

/// Stable directory slug used for default export outputs under `<project>/.engine/exports/<slug>`.
pub fn export_target_slug(options: &ExportOptions) -> &'static str {
    match options.target {
        ExportTarget::Ios => match options.ios_platform.unwrap_or_default() {
            IosPlatform::Simulator => "ios-simulator",
            IosPlatform::Device => "ios-device",
        },
        ExportTarget::Android => match options.package {
            PackageKind::Aab => "android-aab",
            PackageKind::Project => "android-project",
            _ => "android",
        },
        ExportTarget::Macos => "macos",
        ExportTarget::Windows => "windows",
        ExportTarget::Linux => "linux",
        ExportTarget::Web => "web",
    }
}

/// Default export output directory when `--output` is omitted: `<project>/.engine/exports/<target-slug>`.
pub fn default_export_output(project_root: &Path, options: &ExportOptions) -> PathBuf {
    project_root
        .join(".engine")
        .join("exports")
        .join(export_target_slug(options))
}

/// Resolves `--output`, falling back to [`default_export_output`] when omitted.
pub fn resolve_export_output(
    project_root: &Path,
    explicit: Option<&Path>,
    options: &ExportOptions,
) -> PathBuf {
    match explicit {
        Some(path) => path.to_path_buf(),
        None => default_export_output(project_root, options),
    }
}

/// Whether this export reads a web player directory (`--target web`, WebView shell desktop,
/// or native desktop with `--include-web`). Native mobile and default native desktop do not.
pub fn export_requires_web(options: &ExportOptions) -> bool {
    match options.target {
        ExportTarget::Web => true,
        ExportTarget::Ios | ExportTarget::Android => false,
        ExportTarget::Macos | ExportTarget::Windows | ExportTarget::Linux => {
            options.resolved_backend() != DesktopBackend::Native || options.include_web
        }
    }
}

/// Resolves `--web`. Explicit paths are always honored. When omitted:
/// - for targets that require a web runtime, defaults to `<sdk>/web` (falling back to `web`),
/// - for native mobile and native desktop targets, returns a placeholder without touching disk.
pub fn resolve_export_web(
    project_root: &Path,
    explicit: Option<&Path>,
    options: &ExportOptions,
) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    if !export_requires_web(options) {
        return PathBuf::from("web");
    }
    if let Ok(sdk) = resolve_sdk_root(project_root) {
        return sdk.join("web");
    }
    PathBuf::from("web")
}

/// Host operations required by standalone export packaging, implemented by `engine_cli::project::Project`.
pub trait ExportHost {
    fn root(&self) -> &Path;
    fn dispatch(&self, operation: &str, args: Value) -> Option<Result<Value, CliError>>;
    fn production_build(&self) -> Result<Value, CliError>;
    fn effective_scripted_web_dir(&self, web: &Path) -> PathBuf;
    fn export_web_shell(
        &self,
        relative: &str,
        web: &Path,
        output: &Path,
        shell: WebShell,
    ) -> Result<Value, CliError>;
    fn export_web_payload(
        &self,
        relative: &str,
        web: &Path,
        output: &Path,
    ) -> Result<Value, CliError>;
    fn export_bundled_native_content(
        &self,
        relative: &str,
        output: &Path,
    ) -> Result<Value, CliError>;
    fn export_independent_native_only(
        &self,
        relative: &str,
        output: &Path,
        target: ExportTarget,
        config: engine_desktop::DesktopConfig,
        steam_appid: Option<u32>,
    ) -> Result<Value, CliError>;
    fn export_independent_mobile_native_only(
        &self,
        relative: &str,
        output: &Path,
        options: &ExportOptions,
        config: engine_desktop::DesktopConfig,
    ) -> Result<Value, CliError>;
}

pub fn export_with_options(
    project: &dyn ExportHost,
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
        release_manifest::load(project.root())?.map(|(release, _)| release)
    } else {
        None
    };
    if let Some(release) = &release {
        release.apply_identity(&mut options)?;
    }

    check_output_target(output, options.overwrite)?;
    // An independent project's export is dispatched to its own toolchain, whose worker
    // starts with a cargo build; the release refusals (release.toml, history freeze, module
    // merge, declared disclosures) therefore run here first.
    let is_scripted = is_scripted_project(project.root());
    if release.is_some() && engine_cli_toolchain::has_manifest(project.root()) && !is_scripted {
        let sdk = engine_cli_toolchain::manifest(project.root())?
            .1
            .engine_path;
        android::preflight(project, release.as_ref(), options.channel, &sdk)?;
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
        let config = desktop_config(project, &options)?;
        if options.target == ExportTarget::Android {
            android::validate_id(&config.app_id)?;
        }
        Some(config)
    };
    if options.overwrite {
        clear_safe_overwrite_target(output)?;
        // Cleared upfront; clear the flag before dispatching so older workers never
        // reject the field under `deny_unknown_fields`.
        options.overwrite = false;
    }
    // A native desktop package contains no browser runtime, so it does not need the
    // web build. Stage it with the native application alone when asked to, or when
    // this host cannot produce the paired Wasm build (`docs/desktop-exports.md`).
    // Inside a compiled application worker the parent has already decided.
    if let Some(config) = &desktop
        && desktop_target
        && backend == DesktopBackend::Native
        && !engine_runtime::has_application()
        && let Some(reason) =
            native_only_reason(project, web, options.native_only, options.include_web)
    {
        return export_native_only(project, relative, output, &options, config.clone(), reason);
    }
    // A native mobile export (iOS or Android dev APK without platform.toml)
    // contains no browser runtime and can compile the project's native release
    // worker automatically without requiring wasm-bindgen or a separate pre-build.
    if let Some(config) = &desktop
        && !engine_runtime::has_application()
        && engine_cli_toolchain::has_manifest(project.root())
        && !is_scripted
        && (options.target == ExportTarget::Ios
            || (options.target == ExportTarget::Android
                && options.package == PackageKind::Dev
                && !project.root().join("platform.toml").is_file()))
    {
        return project.export_independent_mobile_native_only(
            relative,
            output,
            &options,
            config.clone(),
        );
    }
    if let Some(result) = project.dispatch(
        "export",
        json!({"path":relative,"web":web,"output":output,"options":options}),
    ) {
        return result;
    }
    let Some(config) = desktop else {
        return project.export_web_shell(relative, web, output, options.shell);
    };
    let sdk = resolve_sdk_root(project.root())?;
    if options.target == ExportTarget::Ios {
        return ios::package(
            project,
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
        return android::package(project, relative, web, output, config, &sdk, &request);
    }
    package_desktop_with_steam(
        project,
        output,
        options.target,
        config,
        options.steam_appid,
        |project, player| {
            if backend == DesktopBackend::Native && !options.include_web {
                project.export_bundled_native_content(relative, player)
            } else {
                project.export_web_payload(relative, web, player)
            }
        },
        |project| {
            if backend == DesktopBackend::Native {
                engine_cli_toolchain::build_native_player(
                    project.root(),
                    &sdk,
                    engine_cli_toolchain::BuildProfile::Release,
                    None,
                )
            } else {
                engine_cli_toolchain::build_shell(project.root(), &sdk)
            }
        },
    )
}

/// Why a native desktop export skips the web build, or `None` to keep the paired route.
/// Native desktop packages contain no browser runtime, so they skip Wasm by default
/// (`native_backend_default`) unless `--include-web` (`include_web: true`) opts back
/// into the paired native/Wasm publication route.
pub fn native_only_reason(
    project: &dyn ExportHost,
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
    if engine_cli_toolchain::has_manifest(project.root()) && !is_scripted_project(project.root()) {
        let manifest = engine_cli_toolchain::manifest(project.root()).ok()?.1;
        engine_cli_toolchain::web_build_prerequisite_missing(&manifest)
            .then_some("wasm_bindgen_unavailable")
    } else {
        // The bundled player's generated Wasm lives in `web/pkg` (`scripts/build-web.sh`).
        let effective_web = project.effective_scripted_web_dir(web);
        (!effective_web.join("pkg").is_dir()).then_some("web_build_missing")
    }
}

/// Native desktop packaging without the web build. An independent project compiles
/// the same private worker and player as `engine play` for the release profile and
/// publishes nothing; the bundled application stages its content in this process.
fn export_native_only(
    project: &dyn ExportHost,
    relative: &str,
    output: &Path,
    options: &ExportOptions,
    config: engine_desktop::DesktopConfig,
    reason: &'static str,
) -> Result<Value, CliError> {
    let profile = engine_cli_toolchain::BuildProfile::Release;
    let mut exported = if engine_cli_toolchain::has_manifest(project.root())
        && !is_scripted_project(project.root())
    {
        project.export_independent_native_only(
            relative,
            output,
            options.target,
            config,
            options.steam_appid,
        )?
    } else {
        let sdk = resolve_sdk_root(project.root())?;
        package_desktop_with_steam(
            project,
            output,
            options.target,
            config,
            options.steam_appid,
            |project, player| project.export_bundled_native_content(relative, player),
            |project| {
                engine_cli_toolchain::build_native_player(project.root(), &sdk, profile, None)
            },
        )?
    };
    exported["web_build"] = json!({"status":"skipped","reason":reason});
    Ok(exported)
}

/// Cheap rejection of packaging flags on targets that cannot honour them, before
/// any build starts. Later packages add kinds; none renames these.
pub fn validate_packaging(options: &ExportOptions) -> Result<(), CliError> {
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

pub fn desktop_config(
    project: &dyn ExportHost,
    options: &ExportOptions,
) -> Result<engine_desktop::DesktopConfig, CliError> {
    let release_identity = if options.app_name.is_none() || options.app_id.is_none() {
        release_manifest::load(project.root())
            .ok()
            .flatten()
            .map(|(release, _)| release)
    } else {
        None
    };
    let name = match &options.app_name {
        Some(name) => name.clone(),
        None => {
            if let Some(release) = &release_identity
                && !release.app.name.trim().is_empty()
            {
                release.app.name.trim().to_owned()
            } else if engine_cli_toolchain::has_manifest(project.root()) {
                let raw = engine_cli_toolchain::manifest(project.root())?.1.name;
                let trimmed = raw.trim();
                if validate_bundle_name(trimmed).is_ok() {
                    trimmed.to_owned()
                } else {
                    default_app_name(&raw)
                }
            } else {
                let dir_name = project
                    .root()
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                default_app_name(&dir_name)
            }
        }
    };
    let id: String = match options.app_id.as_deref() {
        Some(explicit) => explicit.to_owned(),
        None => {
            if let Some(release) = &release_identity
                && !release.app.id.trim().is_empty()
            {
                release.app.id.trim().to_owned()
            } else {
                default_app_id(&name)
            }
        }
    };
    validate_bundle_name(&name)?;
    let limits = if engine_cli_toolchain::has_manifest(project.root()) {
        let parsed = engine_cli_toolchain::manifest(project.root())?.1.limits;
        if parsed.is_default() {
            None
        } else {
            let r = parsed.resolve();
            Some(engine_desktop::ResourceLimits {
                preset: match r.preset {
                    engine_cli_toolchain::LimitsPreset::Web => engine_desktop::LimitsPreset::Web,
                    engine_cli_toolchain::LimitsPreset::Desktop => {
                        engine_desktop::LimitsPreset::Desktop
                    }
                    engine_cli_toolchain::LimitsPreset::High => engine_desktop::LimitsPreset::High,
                },
                texture_cache_mb: r.texture_cache_mb,
                mesh_cache_mb: r.mesh_cache_mb,
                max_texture_dimension: r.max_texture_dimension,
                max_decoded_texture_mb: r.max_decoded_texture_mb,
                max_material_bindings: r.max_material_bindings,
                max_mesh_parts: r.max_mesh_parts,
                lru_evict_textures: r.lru_evict_textures,
                max_rig_clips: r.max_rig_clips,
                max_rig_joints: r.max_rig_joints,
                max_rig_keys: r.max_rig_keys,
                max_entities: r.max_entities,
                max_glb_mb: r.max_glb_mb,
                max_export_mb: r.max_export_mb,
            })
        }
    } else {
        None
    };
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
        limits,
        payloads: Vec::new(),
    };
    // Payload membership is checked after staging. Validate metadata here using
    // the shared contract rather than letting Cargo run for a malformed request.
    validate_metadata(&config)?;
    Ok(config)
}

fn resolve_sdk_root(project_root: &Path) -> Result<PathBuf, CliError> {
    if engine_cli_toolchain::has_manifest(project_root) {
        let path = engine_cli_toolchain::manifest(project_root)?.1.engine_path;
        if !path.as_os_str().is_empty() {
            return Ok(path);
        }
    }
    fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .map_err(|error| CliError::io(project_root, error))
}

/// Java keywords that are invalid as Android package name segments.
const JAVA_KEYWORDS: [&str; 53] = [
    "abstract",
    "assert",
    "boolean",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "for",
    "goto",
    "if",
    "implements",
    "import",
    "instanceof",
    "int",
    "interface",
    "long",
    "native",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "static",
    "strictfp",
    "super",
    "switch",
    "synchronized",
    "this",
    "throw",
    "throws",
    "transient",
    "true",
    "try",
    "void",
    "volatile",
    "while",
];

/// Derives a portable title-cased ASCII display/bundle name from a raw project
/// name or directory name, guaranteed to satisfy [`validate_bundle_name`].
pub fn default_app_name(raw: &str) -> String {
    let mut words = Vec::new();
    let mut current = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    let mut name = String::new();
    for (idx, word) in words.iter().enumerate() {
        if idx > 0 {
            name.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            name.push(first.to_ascii_uppercase());
            for rest in chars {
                name.push(rest);
            }
        }
    }
    while name.len() > 80 {
        name.pop();
    }
    let trimmed = name.trim_end_matches([' ', '.']).to_owned();
    if validate_bundle_name(&trimmed).is_ok() {
        trimmed
    } else {
        "Kiln Game".to_owned()
    }
}

/// Derives a valid lowercase reverse-DNS application ID (`dev.kiln.<slug>`)
/// compatible with both Android Java package rules and Apple `CFBundleIdentifier`.
pub fn default_app_id(name: &str) -> String {
    let mut slug = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        }
    }
    if slug.is_empty()
        || !slug.as_bytes()[0].is_ascii_lowercase()
        || JAVA_KEYWORDS.contains(&slug.as_str())
    {
        slug.insert_str(0, "game");
    }
    slug.truncate(60);
    format!("dev.kiln.{slug}")
}

/// Compatibility alias for [`default_app_id`].
pub fn default_scripted_app_id(name: &str) -> String {
    default_app_id(name)
}

pub fn validate_bundle_name(name: &str) -> Result<(), CliError> {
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

pub fn validate_metadata(config: &engine_desktop::DesktopConfig) -> Result<(), CliError> {
    config.validate_metadata().map_err(|message| {
        CliError::new(
            "invalid_export_options",
            message,
            json!({"schema":options_schema()}),
        )
    })
}

pub fn require_fresh_output(output: &Path) -> Result<(), CliError> {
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

/// Checks whether an existing `output` path is safe to remove under `--overwrite`:
/// - `Ok(false)` when `output` does not exist.
/// - `Ok(true)` when `output` is a real non-root directory that is either empty
///   or contains a regular `export-manifest.json` or `manifest.json` file.
/// - `Err("unsafe_overwrite")` for symlinks, regular files, filesystem roots,
///   or non-empty non-export directories.
pub fn validate_overwrite_target(output: &Path) -> Result<bool, CliError> {
    let meta = match fs::symlink_metadata(output) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(CliError::io(output, error)),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(CliError::new(
            "unsafe_overwrite",
            "Refusing --overwrite on non-directory or symlink path",
            json!({"path": output}),
        ));
    }
    if let Ok(canonical) = fs::canonicalize(output)
        && canonical.parent().is_none()
    {
        return Err(CliError::new(
            "unsafe_overwrite",
            "Refusing --overwrite on filesystem root",
            json!({"path": output}),
        ));
    }
    let mut entries = fs::read_dir(output).map_err(|error| CliError::io(output, error))?;
    if entries.next().is_none() {
        return Ok(true);
    }
    let has_export_marker = ["export-manifest.json", "manifest.json"]
        .into_iter()
        .any(|marker| {
            fs::symlink_metadata(output.join(marker))
                .map(|m| !m.file_type().is_symlink() && m.is_file())
                .unwrap_or(false)
        });
    if has_export_marker {
        return Ok(true);
    }
    Err(CliError::new(
        "unsafe_overwrite",
        "Refusing --overwrite on non-export directory (must be empty or contain export-manifest.json or manifest.json)",
        json!({"path": output}),
    ))
}

/// Validates output freshness (`overwrite = false`) or overwrite safety (`overwrite = true`).
pub fn check_output_target(output: &Path, overwrite: bool) -> Result<(), CliError> {
    if overwrite {
        validate_overwrite_target(output).map(|_| ())
    } else {
        require_fresh_output(output)
    }
}

/// Safely removes `output` after re-validating [`validate_overwrite_target`].
pub fn clear_safe_overwrite_target(output: &Path) -> Result<(), CliError> {
    if validate_overwrite_target(output)? {
        fs::remove_dir_all(output).map_err(|error| CliError::io(output, error))?;
    }
    Ok(())
}

/// Packages one desktop player. `stage_payload` admits the content into the
/// package's `player` directory and returns its export (`manifest`); export
/// stages the web payload, native play stages content only. The final source
/// check follows the profile that export's `application_build` names.
pub fn package_desktop<H: ExportHost + ?Sized>(
    project: &H,
    output: &Path,
    target: ExportTarget,
    config: engine_desktop::DesktopConfig,
    stage_payload: impl FnOnce(&H, &Path) -> Result<Value, CliError>,
    build_shell: impl FnOnce(&H) -> Result<Value, CliError>,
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

pub fn package_desktop_with_steam<H: ExportHost + ?Sized>(
    project: &H,
    output: &Path,
    target: ExportTarget,
    mut config: engine_desktop::DesktopConfig,
    steam_appid: Option<u32>,
    stage_payload: impl FnOnce(&H, &Path) -> Result<Value, CliError>,
    build_shell: impl FnOnce(&H) -> Result<Value, CliError>,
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
        let executable_limit = engine_cli_toolchain::executable_limit(profile);
        let expected_sha = shell["sha256"].as_str();
        let executable_path = staging.join(&executable);
        fs::create_dir_all(executable_path.parent().expect("executable parent"))
            .map_err(|error| CliError::io(&executable_path, error))?;
        let (actual_sha, _) = atomic_copy_and_hash_new(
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
            &serde_json::to_vec_pretty(&config).map_err(serialization_error)?,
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
            let status = engine_cli_toolchain::status(project.root())?;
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
            &serde_json::to_vec_pretty(&manifest).map_err(serialization_error)?,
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

pub fn prepare_native_content(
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
    .map_err(serialization_error)?;
    let manifest_bytes = serde_json::to_vec_pretty(&content).map_err(serialization_error)?;
    atomic_write(&player.join("export-manifest.json"), &manifest_bytes)?;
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
pub const PAYLOAD_FILE_LIMIT: u64 = 128 * 1024 * 1024;
const PLAYER_CONTENT_LIMIT: u64 = 256 * 1024 * 1024;

pub fn payload_index(root: &Path) -> Result<Vec<engine_desktop::DesktopPayload>, CliError> {
    package_index(root, None)
}

/// Indexes every file under `root`. `executable` names the player executable,
/// relative to `root`, and its profile's read bound
/// (`engine_cli_toolchain::executable_limit`); the whole package may then hold that
/// executable plus the player content bound. Without it every file keeps the
/// payload bound and the total stays 384 MiB.
pub fn package_index(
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

pub fn macos_plist(config: &engine_desktop::DesktopConfig) -> String {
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

pub fn publish_desktop(staging: &Path, output: &Path) -> Result<(), CliError> {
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

    #[test]
    fn targets_and_options_schema_are_well_formed() {
        let t = targets();
        assert_eq!(t["default"], "web");
        assert!(t["targets"].as_array().unwrap().len() >= 6);
        let schema = options_schema();
        assert!(schema["properties"]["target"].is_object());
        assert!(schema["properties"]["steam_appid"].is_object());
        let mcp = mcp_properties(json!({"type": "string"}));
        assert!(mcp["path"].is_object());
        assert!(mcp["output"].is_object());
    }

    #[test]
    fn bundle_name_and_android_id_validation() {
        assert!(validate_bundle_name("My Game 1.0").is_ok());
        assert!(validate_bundle_name("CON").is_err());
        assert!(validate_bundle_name("").is_err());
        assert!(validate_bundle_name("bad/name").is_err());
        assert_eq!(
            default_scripted_app_id("My Cool Game!"),
            "dev.kiln.mycoolgame"
        );
        assert!(android::validate_id("com.example.game_one").is_ok());
        assert!(android::validate_id("com.example.bad-hyphen").is_err());
        assert!(android::validate_id("single").is_err());
    }

    #[test]
    fn packaging_flag_validation_rejects_invalid_combinations() {
        let mut opts = ExportOptions::default();
        assert!(validate_packaging(&opts).is_ok());
        opts.no_debuggable = true;
        assert_eq!(
            validate_packaging(&opts).unwrap_err().code,
            "debuggable_channel"
        );
        opts = ExportOptions {
            target: ExportTarget::Android,
            package: PackageKind::Aab,
            channel: ReleaseChannel::Lab,
            no_debuggable: true,
            ..ExportOptions::default()
        };
        assert!(validate_packaging(&opts).is_ok());
        opts.build_number = Some(0);
        assert_eq!(
            validate_packaging(&opts).unwrap_err().code,
            "invalid_export_options"
        );
    }

    #[test]
    fn default_output_paths_match_target_slugs() {
        let project = Path::new("/workspace/my-game");
        let cases = [
            (
                ExportOptions {
                    target: ExportTarget::Ios,
                    ..ExportOptions::default()
                },
                "ios-simulator",
            ),
            (
                ExportOptions {
                    target: ExportTarget::Ios,
                    ios_platform: Some(IosPlatform::Device),
                    ..ExportOptions::default()
                },
                "ios-device",
            ),
            (
                ExportOptions {
                    target: ExportTarget::Android,
                    ..ExportOptions::default()
                },
                "android",
            ),
            (
                ExportOptions {
                    target: ExportTarget::Android,
                    package: PackageKind::Aab,
                    ..ExportOptions::default()
                },
                "android-aab",
            ),
            (
                ExportOptions {
                    target: ExportTarget::Android,
                    package: PackageKind::Project,
                    ..ExportOptions::default()
                },
                "android-project",
            ),
            (
                ExportOptions {
                    target: ExportTarget::Macos,
                    ..ExportOptions::default()
                },
                "macos",
            ),
            (
                ExportOptions {
                    target: ExportTarget::Windows,
                    ..ExportOptions::default()
                },
                "windows",
            ),
            (
                ExportOptions {
                    target: ExportTarget::Linux,
                    ..ExportOptions::default()
                },
                "linux",
            ),
            (ExportOptions::default(), "web"),
        ];
        for (opts, slug) in cases {
            assert_eq!(export_target_slug(&opts), slug);
            assert_eq!(
                default_export_output(project, &opts),
                project.join(".engine/exports").join(slug)
            );
            assert_eq!(
                resolve_export_output(project, None, &opts),
                project.join(".engine/exports").join(slug)
            );
            let explicit = Path::new("/tmp/custom-out");
            assert_eq!(
                resolve_export_output(project, Some(explicit), &opts),
                explicit
            );
        }
    }

    #[test]
    fn overwrite_guard_allows_empty_and_export_dirs_and_refuses_arbitrary_dirs() {
        let temp = tempfile::tempdir().unwrap();

        // Missing path: ok (nothing to clear).
        let missing = temp.path().join("missing");
        assert!(!validate_overwrite_target(&missing).unwrap());
        clear_safe_overwrite_target(&missing).unwrap();

        // Empty directory: allowed and removed.
        let empty = temp.path().join("empty");
        fs::create_dir(&empty).unwrap();
        assert!(validate_overwrite_target(&empty).unwrap());
        clear_safe_overwrite_target(&empty).unwrap();
        assert!(!empty.exists());

        // Previous export with export-manifest.json: allowed and removed.
        let export_dir = temp.path().join("prev-export");
        fs::create_dir(&export_dir).unwrap();
        fs::write(export_dir.join("export-manifest.json"), b"{}").unwrap();
        fs::write(export_dir.join("scene.json"), b"{}").unwrap();
        assert!(validate_overwrite_target(&export_dir).unwrap());
        clear_safe_overwrite_target(&export_dir).unwrap();
        assert!(!export_dir.exists());

        // Previous export with manifest.json: allowed and removed.
        let web_dir = temp.path().join("prev-web");
        fs::create_dir(&web_dir).unwrap();
        fs::write(web_dir.join("manifest.json"), b"{}").unwrap();
        assert!(validate_overwrite_target(&web_dir).unwrap());
        clear_safe_overwrite_target(&web_dir).unwrap();
        assert!(!web_dir.exists());

        // Arbitrary non-export directory: refused and untouched.
        let arbitrary = temp.path().join("user-files");
        fs::create_dir(&arbitrary).unwrap();
        fs::write(arbitrary.join("important.txt"), b"keep").unwrap();
        assert_eq!(
            validate_overwrite_target(&arbitrary).unwrap_err().code,
            "unsafe_overwrite"
        );
        assert_eq!(
            clear_safe_overwrite_target(&arbitrary).unwrap_err().code,
            "unsafe_overwrite"
        );
        assert_eq!(
            fs::read_to_string(arbitrary.join("important.txt")).unwrap(),
            "keep"
        );

        // Regular file: refused.
        let file = temp.path().join("file.txt");
        fs::write(&file, b"data").unwrap();
        assert_eq!(
            validate_overwrite_target(&file).unwrap_err().code,
            "unsafe_overwrite"
        );

        // Symlink to export dir: refused.
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let real_export = temp.path().join("real-export");
            fs::create_dir(&real_export).unwrap();
            fs::write(real_export.join("export-manifest.json"), b"{}").unwrap();
            let link = temp.path().join("link-export");
            symlink(&real_export, &link).unwrap();
            assert_eq!(
                validate_overwrite_target(&link).unwrap_err().code,
                "unsafe_overwrite"
            );
            assert!(real_export.join("export-manifest.json").is_file());
        }
    }

    #[test]
    fn auto_derived_app_name_and_app_id_satisfy_desktop_ios_and_android_rules() {
        assert_eq!(default_app_name("my-cool_game"), "My Cool Game");
        assert_eq!(default_app_name("2d-horde"), "2d Horde");
        assert_eq!(default_app_name("CON"), "Kiln Game");
        assert_eq!(default_app_name("---"), "Kiln Game");
        assert_eq!(default_app_name(""), "Kiln Game");

        for raw in [
            "my-cool_game",
            "Prism Dash",
            "123-arcade",
            "new",
            "class",
            "default",
            "---",
            &"A".repeat(120),
        ] {
            let name = default_app_name(raw);
            validate_bundle_name(&name).unwrap_or_else(|e| panic!("{raw} -> {name}: {e:?}"));
            let id = default_app_id(&name);
            android::validate_id(&id).unwrap_or_else(|e| panic!("{raw} -> {id}: {e:?}"));
            let cfg = engine_desktop::DesktopConfig {
                format: "engine-desktop".into(),
                version: 1,
                app_name: name,
                app_id: id,
                app_version: "0.1.0".into(),
                backend: engine_desktop::RendererBackend::Native,
                width: 1280,
                height: 720,
                ui_raster: Default::default(),
                restore: Default::default(),
                limits: None,
                payloads: Vec::new(),
            };
            cfg.validate_metadata().unwrap();
        }
        assert_eq!(default_app_id("class"), "dev.kiln.gameclass");
        assert_eq!(default_app_id("default"), "dev.kiln.gamedefault");
    }

    #[test]
    fn native_mobile_and_native_desktop_do_not_require_web_dir() {
        let project = Path::new("/tmp/nonexistent-project");
        for target in [
            ExportTarget::Ios,
            ExportTarget::Android,
            ExportTarget::Macos,
            ExportTarget::Windows,
            ExportTarget::Linux,
        ] {
            let opts = ExportOptions {
                target,
                ..ExportOptions::default()
            };
            assert!(!export_requires_web(&opts), "{target:?}");
            assert_eq!(opts.resolved_backend(), DesktopBackend::Native);
        }
        let web_opts = ExportOptions::default();
        assert!(export_requires_web(&web_opts));
        assert!(resolve_export_web(project, None, &web_opts).ends_with("web"));

        let webview_opts = ExportOptions {
            target: ExportTarget::Macos,
            backend: Some(DesktopBackend::Webgl),
            ..ExportOptions::default()
        };
        assert!(export_requires_web(&webview_opts));

        let include_web_opts = ExportOptions {
            target: ExportTarget::Macos,
            include_web: true,
            ..ExportOptions::default()
        };
        assert!(export_requires_web(&include_web_opts));
    }
}
