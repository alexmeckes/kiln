//! Initial arm64 Android APK export. Content admission and factory selection use
//! the same public project export path as desktop; APK tooling runs after locks.
use super::{
    disclosures,
    modules::{self, Environment, ReleaseTables},
    notices,
    platform::{self, BindingsPlaceholders},
    release_manifest::{self, Release},
    *,
};
use engine_cli_package::export::android::{env as android_env, gradle, icon, resources, template};
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf, process::Command};

pub fn validate_id(id: &str) -> Result<(), CliError> {
    if id.split('.').count() < 2
        || id.split('.').any(|part| {
            !part.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                || !part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        })
    {
        return Err(CliError::new(
            "invalid_export_options",
            "Android app_id requires lowercase Java-style package segments; hyphens are not allowed",
            json!({"app_id":id}),
        ));
    }
    Ok(())
}

/// The export flags and the game's `release/release.toml`, when it has one.
pub struct Request<'a> {
    pub options: &'a ExportOptions,
    pub release: Option<&'a Release>,
}

/// What the content stage reads: the project, the scene, and the bytes of
/// `player/platform.json` when the game has bindings.
#[derive(Clone, Copy)]
struct Source<'a> {
    project: &'a dyn ExportHost,
    relative: &'a str,
    platform_json: Option<&'a [u8]>,
}

/// Exports Android: `--package dev` builds the development APK, `--package aab`
/// renders the Gradle template of `hosts/native-android` and builds it, `--package project`
/// renders it and stops before Gradle.
pub fn package(
    project: &dyn ExportHost,
    relative: &str,
    _web: &Path,
    output: &Path,
    config: engine_desktop::DesktopConfig,
    sdk: &Path,
    request: &Request,
) -> Result<Value, CliError> {
    // Refused before `stage` or any Android compile; a dev APK is always a `lab` build.
    let platform_json = bindings_file(project, request.options.channel)?;
    let source = Source {
        project,
        relative,
        platform_json: platform_json.as_deref(),
    };
    if matches!(
        request.options.package,
        PackageKind::Aab | PackageKind::Project
    ) {
        return package_template(&source, output, config, sdk, request);
    }
    package_dev(&source, output, config, sdk, request.options)
}

/// `player/platform.json` of an export for `channel`: the game's `platform.toml` (or the
/// defaults when it has none) validated for Android and narrowed to this build. `None` when the
/// game registers no `engine.platform_manifest@1`, which then also has no file.
pub fn bindings_file(
    project: &dyn ExportHost,
    channel: ReleaseChannel,
) -> Result<Option<Vec<u8>>, CliError> {
    let catalog = engine_runtime::application_catalog().map_err(engine_cli_core::runtime_error)?;
    let bytes = platform::read(project.root())?;
    if engine_cli_toolchain::has_manifest(project.root()) && !is_scripted_project(project.root()) {
        let build = project.production_build()?;
        engine_cli_toolchain::verify_web_binding_input(project.root(), &build, bytes.as_deref())?;
    }
    let Some(manifest) = platform::manifest(&catalog) else {
        return match bytes {
            None => Ok(None),
            Some(_) => Err(platform::invalid(
                "The selected game must register engine.platform_manifest@1",
            )),
        };
    };
    let bindings = bytes
        .map(|bytes| platform::parse(&bytes))
        .transpose()?
        .unwrap_or_default();
    let issues = platform::errors(platform::validate(
        &bindings,
        manifest,
        engine_platform_host::bindings::Target::Android,
    )?);
    if !issues.is_empty() {
        return Err(CliError::new(
            "invalid_platform_bindings",
            "Invalid Android platform bindings",
            json!({"path":platform::SOURCE,"target":"android","channel":channel.name(),"issues":issues}),
        ));
    }
    let channel = platform::channel_of(channel);
    let profile = engine_platform_host::bindings::Profile::Release;
    platform::platform_json(
        &platform::narrow(&bindings, profile, channel),
        profile,
        channel,
    )
    .map(Some)
}

/// The icon directory of `--icon`, read before any build so that a bad directory
/// is refused as cheaply as a bad flag.
fn read_icon(options: &ExportOptions) -> Result<Option<icon::Icon>, CliError> {
    options
        .icon
        .as_deref()
        .map(|dir| icon::read(dir, options.package))
        .transpose()
}

/// The launcher icon and splash of an export. `--icon DIR` is the flag form of
/// `[art].android_adaptive` (`apply_identity` refuses both). The `[art]` files are read only
/// after `Release::validate` has confirmed that their paths are inside the project.
pub fn read_art(
    root: &Path,
    release: Option<&Release>,
    flag_icon: Option<icon::Icon>,
) -> Result<(Option<icon::Icon>, Option<resources::Splash>), CliError> {
    let Some(release) = release else {
        return Ok((flag_icon, None));
    };
    let art = release.art();
    let icon = match (flag_icon, &art.android_adaptive) {
        (None, Some(adaptive)) => Some(icon::Icon::from_art(root, adaptive)?),
        (flag, _) => flag,
    };
    let splash = art
        .splash
        .as_ref()
        .map(|splash| resources::Splash::read(root, splash))
        .transpose()?;
    Ok((icon, splash))
}

/// A fresh staging directory beside `output`, removed by `stage` unless renamed.
fn stage<T>(
    output: &Path,
    build: impl FnOnce(&Path) -> Result<T, CliError>,
) -> Result<T, CliError> {
    let parent = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(|e| CliError::io(parent, e))?;
    let staging = parent.join(format!(".engine-android-{}", Uuid::new_v4()));
    fs::create_dir(&staging).map_err(|e| CliError::io(&staging, e))?;
    let result = build(&staging);
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(|e| CliError::io(&staging, e))?;
    }
    result
}

fn discovered_toolchain_paths() -> engine_cli_toolchain::AndroidToolchainPaths {
    let discovered = android_env::discover();
    engine_cli_toolchain::AndroidToolchainPaths {
        android_home: discovered.android_home.map(|r| r.path),
        android_ndk_home: discovered.android_ndk_home.map(|r| r.path),
        java_home: discovered.java_home.map(|r| r.path),
    }
}

/// Parameters for staging and packaging an Android development APK with a
/// caller-supplied content stager (used by native-only 1-command mobile export).
pub struct DevPackageSpec<'a> {
    pub project: &'a dyn ExportHost,
    pub relative: &'a str,
    pub output: &'a Path,
    pub config: engine_desktop::DesktopConfig,
    pub sdk: &'a Path,
    pub options: &'a ExportOptions,
    pub expected: Option<&'a engine_cli_toolchain::desktop::ExpectedBuild>,
}

/// Admitted content under `staging/resources` and the native library built from it.
struct Built {
    exported: Value,
    build: Value,
    library: PathBuf,
}

fn build_content_with(
    source: &Source,
    staging: &Path,
    config: &mut engine_desktop::DesktopConfig,
    sdk: &Path,
    features: &[&str],
    expected: Option<&engine_cli_toolchain::desktop::ExpectedBuild>,
    stage_content: impl FnOnce(&Path) -> Result<Value, CliError>,
) -> Result<Built, CliError> {
    let Source {
        project,
        relative,
        platform_json,
    } = *source;
    if relative.ends_with(".world.json") {
        return Err(CliError::new(
            "android_content",
            "Initial Android export supports single scenes",
            json!({}),
        ));
    }
    let resources = staging.join("resources");
    fs::create_dir(&resources).map_err(|e| CliError::io(&resources, e))?;
    let player = resources.join("player");
    let exported = stage_content(&player)?;
    if exported["manifest"]["entry_kind"] != "scene" {
        return Err(CliError::new(
            "android_content",
            "Initial Android export supports single scenes",
            json!({}),
        ));
    }
    if let Some(bytes) = platform_json {
        atomic_write_new(&player.join("platform.json"), bytes)?;
    }
    prepare_native_content(&player, &exported)?;
    config.payloads = payload_index(&player)?;
    config
        .validate()
        .map_err(|e| CliError::new("android_content", e, json!({})))?;
    atomic_write_new(
        &resources.join("desktop.json"),
        &serde_json::to_vec_pretty(&config).map_err(engine_cli_core::serialization_error)?,
    )?;
    let paths = discovered_toolchain_paths();
    let build =
        engine_cli_toolchain::build_android_player(project.root(), sdk, features, expected, &paths)
            .map_err(enrich_android_env_error)?;
    if let Some(expected_hash) = exported["manifest"]["application_build"]["source_hash"].as_str()
        && build["application_source_hash"].as_str() != Some(expected_hash)
    {
        return Err(CliError::new(
            "android_build_changed",
            "Android build no longer matches exported application content",
            json!({}),
        ));
    }
    let library = PathBuf::from(
        build["library"]
            .as_str()
            .ok_or_else(|| CliError::new("android_build", "Missing library", json!({})))?,
    );
    if bounded_file_digest(&library, 128 * 1024 * 1024)?.0 != build["sha256"] {
        return Err(CliError::new(
            "android_build",
            "Android library changed after build",
            json!({}),
        ));
    }
    Ok(Built {
        exported,
        build,
        library,
    })
}

fn build_content(
    source: &Source,
    staging: &Path,
    config: &mut engine_desktop::DesktopConfig,
    sdk: &Path,
    features: &[&str],
) -> Result<Built, CliError> {
    let project = source.project;
    let relative = source.relative;
    build_content_with(source, staging, config, sdk, features, None, |player| {
        project.export_bundled_native_content(relative, player)
    })
}

fn publish(staging: &Path, output: &Path, manifest: Value) -> Result<Value, CliError> {
    atomic_write_new(
        &staging.join("export-manifest.json"),
        &serde_json::to_vec_pretty(&manifest).map_err(engine_cli_core::serialization_error)?,
    )?;
    require_fresh_output(output)?;
    fs::rename(staging, output).map_err(|e| CliError::io(output, e))?;
    Ok(json!({"output":output,"manifest":manifest}))
}

pub fn package_dev_with(
    spec: DevPackageSpec<'_>,
    stage_content: impl FnOnce(&Path) -> Result<Value, CliError>,
) -> Result<Value, CliError> {
    let DevPackageSpec {
        project,
        relative,
        output,
        mut config,
        sdk,
        options,
        expected,
    } = spec;
    let source = Source {
        project,
        relative,
        platform_json: None,
    };
    let legacy = match read_icon(options)? {
        Some(icon::Icon::Legacy(path)) => Some(path),
        _ => None,
    };
    let paths = discovered_toolchain_paths();
    stage(output, |staging| {
        let features = engine_cli_toolchain::android_features(PackageKind::Dev, options.channel);
        let built = build_content_with(
            &source,
            staging,
            &mut config,
            sdk,
            features,
            expected,
            stage_content,
        )?;
        engine_cli_toolchain::package_android_apk(
            sdk,
            source.project.root(),
            staging,
            &built.library,
            options.orientation.map(Orientation::name),
            legacy.as_deref(),
            &paths,
        )
        .map_err(enrich_android_env_error)?;
        let (apk_sha256, _) = bounded_file_digest(&staging.join("game.apk"), 384 * 1024 * 1024)?;
        let manifest = json!({"format_version":1,"package_kind":"android_player","runtime":"native","target":"android","abi":"arm64-v8a","min_sdk":26,"target_sdk":35,"signing":"development","app_id":config.app_id,"app_name":config.app_name,"apk":"game.apk","sha256":apk_sha256,"build":built.build,"content":built.exported["manifest"],"acceptance":"not_run"});
        publish(staging, output, manifest)
    })
}

fn package_dev(
    source: &Source,
    output: &Path,
    mut config: engine_desktop::DesktopConfig,
    sdk: &Path,
    options: &ExportOptions,
) -> Result<Value, CliError> {
    let legacy = match read_icon(options)? {
        Some(icon::Icon::Legacy(path)) => Some(path),
        _ => None,
    };
    let paths = discovered_toolchain_paths();
    stage(output, |staging| {
        let features = engine_cli_toolchain::android_features(PackageKind::Dev, options.channel);
        let built = build_content(source, staging, &mut config, sdk, features)?;
        engine_cli_toolchain::package_android_apk(
            sdk,
            source.project.root(),
            staging,
            &built.library,
            options.orientation.map(Orientation::name),
            legacy.as_deref(),
            &paths,
        )
        .map_err(enrich_android_env_error)?;
        let (apk_sha256, _) = bounded_file_digest(&staging.join("game.apk"), 384 * 1024 * 1024)?;
        let manifest = json!({"format_version":1,"package_kind":"android_player","runtime":"native","target":"android","abi":"arm64-v8a","min_sdk":26,"target_sdk":35,"signing":"development","app_id":config.app_id,"app_name":config.app_name,"apk":"game.apk","sha256":apk_sha256,"build":built.build,"content":built.exported["manifest"],"acceptance":"not_run"});
        publish(staging, output, manifest)
    })
}

/// Adds auto-discovered Android SDK/NDK/JDK locations to toolchain errors when
/// an external tool or subprocess requires the environment variable to be exported.
fn enrich_android_env_error(mut err: CliError) -> CliError {
    let discovered = android_env::discover();
    let mut hints = Vec::new();
    if let Some(sdk) = discovered.android_home {
        err.details["discovered_android_home"] = json!(sdk.path);
        if std::env::var_os("ANDROID_HOME").is_none() {
            hints.push(format!("export ANDROID_HOME=\"{}\"", sdk.path.display()));
        }
    }
    if let Some(ndk) = discovered.android_ndk_home {
        err.details["discovered_android_ndk_home"] = json!(ndk.path);
        if std::env::var_os("ANDROID_NDK_HOME").is_none() {
            hints.push(format!(
                "export ANDROID_NDK_HOME=\"{}\"",
                ndk.path.display()
            ));
        }
    }
    if let Some(java) = discovered.java_home {
        err.details["discovered_java_home"] = json!(java.path);
        if std::env::var_os("JAVA_HOME").is_none() {
            hints.push(format!("export JAVA_HOME=\"{}\"", java.path.display()));
        }
    }
    if !hints.is_empty() && err.details.get("hint").is_none() {
        err.details["hint"] = json!(hints.join(" && "));
    }
    err
}

/// SHA-256 of the first signer certificate, from `keytool -printcert -jarfile`.
fn certificate_sha256(bundle: &Path) -> Option<String> {
    let java = android_env::java_home()?;
    let printed = Command::new(java.join("bin/keytool"))
        .args(["-printcert", "-jarfile"])
        .arg(bundle)
        .output()
        .ok()?;
    fingerprint(&String::from_utf8_lossy(&printed.stdout))
}

fn fingerprint(printed: &str) -> Option<String> {
    let line = printed
        .lines()
        .find_map(|l| l.trim().strip_prefix("SHA256:"))?;
    let hex: String = line.chars().filter(char::is_ascii_hexdigit).collect();
    (hex.len() == 64).then(|| hex.to_ascii_lowercase())
}

/// What `release.toml` and the enabled modules decide before any process starts.
struct Prepared {
    merged: modules::Merged,
    /// The game's declared file, copied beside `disclosures.json` on release channels.
    declared: Option<Vec<u8>>,
    disclosures: Vec<u8>,
}

/// Validates `release.toml`, enforces the history freeze, merges the enabled modules and checks
/// their disclosures against the declared file. Every refusal here precedes `stage` and any build.
fn prepare(
    project: &dyn ExportHost,
    release: Option<&Release>,
    channel: ReleaseChannel,
    versions: &template::Versions,
    sdk: &Path,
) -> Result<Prepared, CliError> {
    let empty = BTreeMap::new();
    if let Some(release) = release {
        release.validate(
            channel,
            versions.min_sdk,
            versions.target_sdk,
            project.root(),
        )?;
        if let Some(history) = release_manifest::load_history(project.root())? {
            release_manifest::check_frozen(release, &history)?;
        }
    }
    let bindings = platform::load(project.root())?.map(|loaded| loaded.bindings);
    let merged = modules::merge(
        &sdk.join("hosts/modules"),
        channel,
        release.map_or(&[][..], |r| &r.enabled),
        &[
            &BindingsPlaceholders(&bindings.unwrap_or_default().att),
            &ReleaseTables(release.map_or(&empty, |r| &r.module_tables)),
            &Environment,
        ],
    )?;
    // A game without release.toml keeps today's behaviour; lab builds declare nothing.
    let declared = if release.is_some() && channel != ReleaseChannel::Lab {
        let (declared, bytes) = disclosures::load(project.root())?.ok_or_else(|| {
            CliError::new(
                "disclosure_file_missing",
                "Release channels need release/declared-disclosures.json",
                json!({"channel":channel.name(),"path":disclosures::DECLARED_PATH}),
            )
        })?;
        disclosures::check(&merged.disclosures, &declared)?;
        Some(bytes)
    } else {
        None
    };
    let disclosures = disclosures::merged_json(&merged.disclosures);
    Ok(Prepared {
        merged,
        declared,
        disclosures,
    })
}

/// The release-only refusals of `prepare` (release.toml, history freeze, module merge, declared
/// disclosures) for `export_with_options`, so an independent project's export fails before
/// `toolchain::dispatch` spawns cargo. The dispatched worker runs `prepare` again; it is
/// deterministic.
pub fn preflight(
    project: &dyn ExportHost,
    release: Option<&Release>,
    channel: ReleaseChannel,
    sdk: &Path,
) -> Result<(), CliError> {
    let versions = template::versions(&sdk.join("hosts/native-android"))?;
    prepare(project, release, channel, &versions, sdk).map(|_| ())
}

/// Licence files a crate ships next to its manifest, sorted by name.
fn shipped_licences(package: &notices::Package) -> Vec<(String, String)> {
    let Ok(entries) = fs::read_dir(&package.dir) else {
        return Vec::new();
    };
    let mut files: Vec<(String, String)> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let lower = name.to_ascii_lowercase();
            ["license", "licence", "copying", "unlicense"]
                .iter()
                .any(|prefix| lower.starts_with(prefix))
                .then(|| {
                    let text = read_bounded(&e.path(), 256 * 1024).ok()?;
                    Some((name, String::from_utf8_lossy(&text).into_owned()))
                })
                .flatten()
        })
        .collect();
    files.sort();
    files
}

/// The licence check and `THIRD_PARTY_NOTICES`, from `cargo metadata` of the build's own route:
/// the wrapper of an independent project, otherwise the SDK workspace from `engine_android`.
fn licence_notices(
    project: &dyn ExportHost,
    sdk: &Path,
    merged: &modules::Merged,
) -> Result<(String, usize), CliError> {
    let independent =
        engine_cli_toolchain::has_manifest(project.root()) && !is_scripted_project(project.root());
    let sdk = fs::canonicalize(sdk).map_err(|e| CliError::io(sdk, e))?;
    let manifest = if independent {
        let root = fs::canonicalize(project.root()).map_err(|e| CliError::io(project.root(), e))?;
        root.join(".engine/android-player/Cargo.toml")
    } else {
        sdk.join("Cargo.toml")
    };
    let output = Command::new("cargo")
        .args([
            engine_cli_toolchain::prerequisites::rust_selector(),
            "metadata",
        ])
        .args(["--offline", "--locked", "--format-version", "1"])
        .args([
            "--filter-platform",
            "aarch64-linux-android",
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()
        .map_err(|e| {
            CliError::new(
                "licence_metadata",
                format!("cargo metadata: {e}"),
                json!({}),
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CliError::new(
            "licence_metadata",
            "cargo metadata failed for the Android build",
            json!({"manifest":manifest,"stderr_tail":stderr.chars().rev().take(600).collect::<Vec<_>>().into_iter().rev().collect::<String>()}),
        ));
    }
    let metadata: Value =
        serde_json::from_slice(&output.stdout).map_err(engine_cli_core::serialization_error)?;
    let start = if independent {
        notices::Start::Root
    } else {
        notices::Start::Package("engine_android")
    };
    let packages = notices::third_party(&metadata, &sdk, start)?;
    notices::check(&packages)?;
    Ok((
        notices::generate(
            &packages,
            &shipped_licences,
            &merged.licenses,
            &notices::licence_dir(&sdk),
        )?,
        packages.len(),
    ))
}

/// The native library inside a `--package project` export, relative to the output.
pub(crate) const PROJECT_LIBRARY: &str =
    "project/app/src/main/jniLibs/arm64-v8a/libengine_android.so";

/// Copies a directory of regular files and directories.
fn copy_dir(source: &Path, target: &Path) -> Result<(), CliError> {
    fs::create_dir_all(target).map_err(|e| CliError::io(target, e))?;
    for entry in fs::read_dir(source).map_err(|e| CliError::io(source, e))? {
        let entry = entry.map_err(|e| CliError::io(source, e))?;
        let kind = entry
            .file_type()
            .map_err(|e| CliError::io(&entry.path(), e))?;
        let to = target.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &to).map_err(|e| CliError::io(&to, e))?;
        }
    }
    Ok(())
}

fn package_template(
    source: &Source,
    output: &Path,
    mut config: engine_desktop::DesktopConfig,
    sdk: &Path,
    request: &Request,
) -> Result<Value, CliError> {
    let project = source.project;
    let Request { options, release } = *request;
    let project_only = options.package == PackageKind::Project;
    let icon = read_icon(options)?;
    let channel = options.channel;
    let template_dir = sdk.join("hosts/native-android");
    let prepared = prepare(
        project,
        release,
        channel,
        &template::versions(&template_dir)?,
        sdk,
    )?;
    let (icon, splash) = read_art(project.root(), release, icon)?;
    let backup = release.and_then(Release::backup);
    let features = engine_cli_toolchain::android_features(options.package, channel);
    let merged = &prepared.merged;
    let params = template::Params {
        app_id: config.app_id.clone(),
        app_name: config.app_name.clone(),
        marketing_version: config.app_version.clone(),
        build: options.build_number.unwrap_or(1),
        channel,
        orientation: options.orientation.map(|o| o.name().into()),
        icon: icon.is_some(),
        min_sdk: release.and_then(Release::min_sdk),
        project: project_only,
        no_debuggable: options.no_debuggable,
        backup: backup.is_some(),
        splash_background: splash.is_some(),
        splash_image: splash.as_ref().is_some_and(|s| s.image.is_some()),
    };
    let module_list: Vec<template::Module> = merged
        .modules
        .iter()
        .filter_map(|m| {
            Some(template::Module {
                id: m.id.clone(),
                version: m.version,
                services: m.services.clone(),
                register: m.register.clone()?,
            })
        })
        .collect();
    let fragment = template::Fragment {
        gradle: merged.gradle.clone(),
        plugins: merged.gradle_plugins.clone(),
        manifest_application: merged.manifest_application.clone(),
        permissions: merged.permissions.clone(),
        proguard: merged.proguard.clone(),
        sources: merged.sources.clone(),
    };
    // Everything that can be refused cheaply is refused before the cross-build.
    let rendered = template::render_with_modules(&template_dir, &params, &module_list, &fragment)?;
    let missing = template::missing_wrapper(&rendered);
    if !missing.is_empty() {
        return Err(CliError::new(
            "gradle_wrapper_missing",
            "The Gradle wrapper of hosts/native-android is not generated",
            json!({"missing":missing}),
        ));
    }
    // A project export stops before Gradle: it needs neither the upload key nor the SDK.
    if !project_only {
        gradle::require_signing(channel)?;
    }
    let android_home = if project_only {
        OsString::new()
    } else {
        gradle::android_home()?
    };
    stage(output, |staging| {
        let built = build_content(source, staging, &mut config, sdk, features)?;
        // The licence check runs after the Rust build and before Gradle.
        let (notices_text, crates) = licence_notices(project, sdk, merged)?;
        let tree = staging.join("project");
        template::write(&rendered, &tree)?;
        let main = tree.join("app/src/main");
        if let Some(icon) = &icon {
            icon.write_adaptive(&main.join("res"))?;
        }
        if let Some(splash) = &splash {
            splash.write(&main.join("res"))?;
        }
        if let Some(backup) = backup {
            resources::write_backup(&main.join("res"), backup)?;
        }
        // A project keeps `resources/` beside `project/` for the tests that read the content.
        if project_only {
            copy_dir(&staging.join("resources"), &main.join("assets"))?;
        } else {
            fs::rename(staging.join("resources"), main.join("assets"))
                .map_err(|e| CliError::io(&main, e))?;
        }
        atomic_write_new(
            &staging.join("THIRD_PARTY_NOTICES"),
            notices_text.as_bytes(),
        )?;
        atomic_write_new(
            &main.join("assets/THIRD_PARTY_NOTICES"),
            notices_text.as_bytes(),
        )?;
        atomic_write_new(&staging.join("disclosures.json"), &prepared.disclosures)?;
        if let Some(declared) = &prepared.declared {
            atomic_write_new(&staging.join("declared-disclosures.json"), declared)?;
        }
        let jni = main.join("jniLibs/arm64-v8a");
        fs::create_dir_all(&jni).map_err(|e| CliError::io(&jni, e))?;
        fs::copy(&built.library, jni.join("libengine_android.so"))
            .map_err(|e| CliError::io(&jni, e))?;
        let lab_keystore = project.root().join(".engine/android-debug.keystore");
        let staged = if project_only {
            gradle::place_lab_keystore(&tree, &lab_keystore)?;
            None
        } else {
            Some(gradle::build_into(
                &tree,
                staging,
                channel,
                &lab_keystore,
                &android_home,
            )?)
        };
        let symbols = staging.join("symbols");
        fs::create_dir(&symbols).map_err(|e| CliError::io(&symbols, e))?;
        let symbols_so = symbols.join("libengine_android.so");
        if fs::hard_link(&built.library, &symbols_so).is_err() {
            fs::copy(&built.library, &symbols_so).map_err(|e| CliError::io(&symbols_so, e))?;
        }
        // W5: the built library exports exactly the ABI v1 symbols plus JNI_OnLoad.
        let abi = engine_cli_package::verify_package::android::library_abi_check(&built.library)
            .map_err(|problem| {
                CliError::new(
                    "abi_symbols",
                    "The Android library does not export the Engine Embedding ABI",
                    json!({"library":built.library,"problem":problem}),
                )
            })?;
        let versions = &rendered.versions;
        let lab = channel == ReleaseChannel::Lab;
        let checks = json!([
            {"id":"licence","passed":true,"detail":format!("{crates} third-party crates pass the allowlist")},
            {"id":"disclosures","passed":true,"detail":if prepared.declared.is_some() {"declared file covers the merged disclosures"} else {"not_applicable"}},
            {"id":"abi_symbols","passed":true,"detail":abi},
        ]);
        let certificate = staged
            .as_ref()
            .and_then(|staged| certificate_sha256(&staged.bundle));
        let mut manifest = json!({
            "format_version":2,"package_kind":"android_bundle","host":"native","channel":channel.name(),
            "version":{"marketing":config.app_version,"build":params.build},
            "signing":{"kind":if lab || project_only {"development"} else {"upload"},"certificate_sha256":certificate},
            "template":{"id":"native-android@0","sha256":rendered.template_sha256},
            "abi":{"version":1,"header_sha256":digest(engine_cli_package::verify_package::android::ABI_HEADER)},
            "abis":["arm64-v8a"],
            "modules":merged.modules.iter().map(|m| json!({"id":m.id,"version":m.version,"sha256":m.sha256,"files":m.files})).collect::<Vec<_>>(),
            "merged_sha256":merged.sha256,
            "android":{"permissions":merged.permissions},
            "debuggable":lab && !options.no_debuggable,
            "toolchain":{"agp":versions.agp,"gradle":versions.gradle,"ndk":versions.ndk,"build_tools":versions.build_tools,"jdk":versions.jdk,"features":features},
            "symbols":[{"kind":"elf","path":"symbols/libengine_android.so"}],
            "notices":{"path":"THIRD_PARTY_NOTICES","sha256":digest(notices_text.as_bytes())},
            "disclosures_sha256":digest(&prepared.disclosures),
            "static_checks":{"passed":true,"checks":checks},
            "acceptance":"not_run",
            // Kept for the readers of the v1 keys: verify-package and the device check scripts.
            "target":"android","runtime":"native","app_id":config.app_id,"app_name":config.app_name,
            "min_sdk":params.min_sdk.unwrap_or(versions.min_sdk),"target_sdk":versions.target_sdk,
            "packaging":"gradle","build":built.build,"content":built.exported["manifest"],
        });
        match &staged {
            None => {
                manifest["package_kind"] = json!("android_project");
                manifest["project"] = json!("project");
                manifest["variants"] = json!(["lab", "internal"]);
                manifest["library"] = json!(PROJECT_LIBRARY);
            }
            Some(staged) => {
                let (bundle_sha256, _) = bounded_file_digest(&staged.bundle, 384 * 1024 * 1024)?;
                manifest["certificate_sha256"] = json!(certificate);
                manifest["bundle"] = json!("game.aab");
                manifest["bundle_sha256"] = json!(bundle_sha256);
                if let Some(universal) = &staged.apk {
                    let (apk_sha256, _) = bounded_file_digest(universal, 384 * 1024 * 1024)?;
                    manifest["package_kind"] = json!("android_apk");
                    manifest["apk"] = json!("game.apk");
                    manifest["sha256"] = json!(apk_sha256);
                }
            }
        }
        publish(staging, output, manifest)
    })
}

/// The one online Gradle build: renders the template, builds its lab bundle and
/// universal APK once with network access, and discards the result. It fills the
/// `~/.gradle` cache (AGP, its Maven artifacts and the task-time tools) that
/// `engine export --package aab` then reads with `--offline`.
pub fn warm_gradle_cache(sdk: &Path) -> Result<Value, CliError> {
    let params = template::Params {
        app_id: "com.engine.cachewarmup".into(),
        app_name: "Cache Warmup".into(),
        marketing_version: "0.0.0".into(),
        build: 1,
        channel: ReleaseChannel::Lab,
        orientation: None,
        icon: false,
        min_sdk: None,
        project: false,
        no_debuggable: false,
        backup: false,
        splash_background: false,
        splash_image: false,
    };
    let rendered = template::render(&sdk.join("hosts/native-android"), &params)?;
    let missing = template::missing_wrapper(&rendered);
    if !missing.is_empty() {
        return Err(CliError::new(
            "gradle_wrapper_missing",
            "The Gradle wrapper of hosts/native-android is not generated",
            json!({"missing":missing}),
        ));
    }
    stage(
        &std::env::temp_dir().join("engine-gradle-warmup"),
        |staging| {
            let tree = staging.join("project");
            template::write(&rendered, &tree)?;
            gradle::run(
                &tree,
                ReleaseChannel::Lab,
                &staging.join("lab.keystore"),
                &staging.join("gradle.log"),
                false,
                &gradle::android_home()?,
            )?;
            let versions = &rendered.versions;
            Ok(
                json!({"warmed":true,"gradle":versions.gradle,"agp":versions.agp,"tasks":["bundleLab","packageLabUniversalApk"]}),
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn android_ids_reject_desktop_only_spellings() {
        assert!(validate_id("com.example.game").is_ok());
        for id in [
            "com.example.test-game",
            "com.2game",
            "com..game",
            "single",
            "com.Example",
        ] {
            assert!(validate_id(id).is_err(), "{id}");
        }
    }
}
