//! Build the optional native window shell without touching application selection.

use super::{
    cargo::{CargoPhase, run_command},
    cargo_config_inputs, source_files,
};
use crate::{
    CliError,
    store::{bounded_file_digest, digest, json_digest, read_bounded},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub fn build_shell(project: &Path, sdk: &Path) -> Result<Value, CliError> {
    let sdk = fs::canonicalize(sdk).map_err(|error| CliError::io(sdk, error))?;
    let target = project.join(".engine/desktop-target");
    fs::create_dir_all(&target).map_err(|error| CliError::io(&target, error))?;
    // Parallel exports share Cargo's cache, but observation/copy also needs to
    // retain the build whose source provenance this invocation reported.
    let lock_path = project.join(".engine/desktop-build.lock");
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| CliError::io(&lock_path, error))?;
    fs2::FileExt::lock_exclusive(&lock).map_err(|error| CliError::io(&lock_path, error))?;
    let host = compiler_host()?;
    let settings = super::BuildSettings::for_project(project)?;
    let before = fingerprint(&sdk, &host, settings)?;
    let mut command = Command::new("cargo");
    command
        .arg(crate::prerequisites::rust_selector())
        .args([
            "build",
            "--locked",
            "--release",
            "-p",
            "engine_desktop",
            "--bin",
            "engine-game",
            "--features",
            "shell",
            "--message-format=json",
        ])
        .arg("--target")
        .arg(&host)
        .current_dir(&sdk);
    super::cargo::desktop_target_dir(&mut command, project, &sdk, &target);
    settings.apply(&mut command);
    super::cargo::apply_fast_linker(&mut command, project, CargoPhase::DesktopBuild);
    let mut diagnostics = Vec::new();
    let artifacts = run_command(command, &mut diagnostics, CargoPhase::DesktopBuild)?;
    let source_hash = fingerprint(&sdk, &host, super::BuildSettings::for_project(project)?)?;
    if before != source_hash {
        return Err(CliError::new(
            "build_inputs_changed",
            "Desktop shell source changed during compilation; retry export",
            json!({"before":before,"after":source_hash,"phase":"desktop_build"}),
        ));
    }
    let executable = artifacts.desktop.ok_or_else(|| {
        CliError::new(
            "desktop_build_missing",
            "Cargo did not emit the engine-game executable",
            json!({"diagnostics":diagnostics}),
        )
    })?;
    let executable =
        fs::canonicalize(&executable).map_err(|error| CliError::io(&executable, error))?;
    let target = fs::canonicalize(&target).map_err(|error| CliError::io(&target, error))?;
    if !executable.starts_with(&target) || !executable.is_file() {
        return Err(CliError::new(
            "desktop_build_invalid",
            "Cargo desktop artifact is outside its private target directory",
            json!({"path":executable,"target":target}),
        ));
    }
    let (sha256, size) = bounded_file_digest(&executable, 128 * 1024 * 1024)?;
    // Freeze the Cargo artifact while owning the build lock. A second export may
    // start compiling after return; its output must not replace this candidate.
    let snapshot = project.join(".engine/desktop-builds").join(&sha256);
    fs::create_dir_all(&snapshot).map_err(|error| CliError::io(&snapshot, error))?;
    let snapshot_file = snapshot.join(super::executable_name("engine-game"));
    let already_frozen = snapshot_file.is_file()
        && bounded_file_digest(&snapshot_file, 128 * 1024 * 1024)
            .is_ok_and(|(existing, _)| existing == sha256);
    if !already_frozen {
        let bytes = read_bounded(&executable, 128 * 1024 * 1024)?;
        if digest(&bytes) != sha256 {
            return Err(CliError::new(
                "desktop_build_changed",
                "Shell executable changed during snapshot",
                json!({"path":executable}),
            ));
        }
        match crate::store::atomic_write_new(&snapshot_file, &bytes) {
            Ok(()) => {}
            Err(_)
                if snapshot_file.is_file()
                    && bounded_file_digest(&snapshot_file, 128 * 1024 * 1024)
                        .is_ok_and(|(existing, _)| existing == sha256) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(json!({
        "format_version":1,"executable":snapshot_file,"sha256":sha256,"bytes":size,
        "source_hash":source_hash,"target_os":std::env::consts::OS,"target_arch":host.split('-').next(),"target_triple":host,
        "toolchain":crate::prerequisites::rust_channel(),"profile":"release","features":["shell"],"cargo_target_scope":"project_private_desktop",
        "cargo_output":artifacts.report.summary(),"diagnostics":diagnostics,
        "identity_scope":"SDK shell sources, workspace manifests and lock, Cargo configuration and declared compiler environment"
    }))
}

/// The most bytes the packager reads, hashes, copies and indexes for one player
/// executable. The executable is listed in the package manifest's `payloads`
/// under this bound, while every other package file keeps the 128 MiB per-file
/// bound of `docs/desktop-exports.md`; the whole package may hold this bound plus
/// 256 MiB of player content. A release player keeps 128 MiB (a 384 MiB package).
/// A dev player is built with `BuildProfile::Dev.environment()` (opt-level 0, 256
/// codegen units) and keeps its symbol table, so a real game's exceeds that
/// (Hoardkeeper's is 164 MB); its bound is 256 MiB (a 512 MiB package) instead of
/// stripping symbols, which would remove backtrace names. The profile is not set
/// through `CARGO_PROFILE_*` here: those variables are identity inputs.
pub fn executable_limit(profile: super::BuildProfile) -> u64 {
    match profile {
        super::BuildProfile::Release => 128 * 1024 * 1024,
        super::BuildProfile::Dev => 256 * 1024 * 1024,
    }
}

/// An explicit target wins over CARGO_BUILD_TARGET and configured defaults.
/// Desktop export intentionally builds for this machine; foreign binaries must
/// never be labeled as a runnable local package.
fn compiler_host() -> Result<String, CliError> {
    let output = Command::new("rustc")
        .args([crate::prerequisites::rust_selector(), "-vV"])
        .output()
        .map_err(|error| CliError::new("rustc_missing", error.to_string(), json!({})))?;
    if !output.status.success() {
        return Err(CliError::new(
            "rustc_version",
            "Could not discover the pinned compiler host",
            json!({"exit_code":output.status.code()}),
        ));
    }
    parse_compiler_host(&String::from_utf8_lossy(&output.stdout))
}

fn parse_compiler_host(version: &str) -> Result<String, CliError> {
    let host = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .filter(|host| {
            !host.is_empty()
                && host
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        })
        .ok_or_else(|| {
            CliError::new(
                "rustc_version",
                "Pinned compiler did not report a valid host triple",
                json!({}),
            )
        })?;
    Ok(host.into())
}

fn fingerprint(sdk: &Path, host: &str, settings: super::BuildSettings) -> Result<String, CliError> {
    let mut files = BTreeMap::new();
    for name in ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"] {
        let path = sdk.join(name);
        files.insert(
            name.to_owned(),
            bounded_file_digest(&path, 16 * 1024 * 1024)?.0,
        );
    }
    source_files(
        sdk,
        &sdk.join("crates/engine_desktop"),
        &mut files,
        "sdk",
        false,
    )?;
    cargo_config_inputs(sdk, &mut files)?;
    let environment = compiler_environment(settings);
    json_digest(
        &json!({"execution_policy":1,"files":files,"environment":environment,"toolchain":crate::prerequisites::rust_channel(),"target_os":std::env::consts::OS,"target_triple":host,"profile":"release","features":["shell"]}),
    )
}

fn compiler_environment(settings: super::BuildSettings) -> BTreeMap<String, String> {
    let mut environment: BTreeMap<_, _> = std::env::vars()
        .filter(|(name, _)| {
            name != "CARGO_BUILD_BUILD_DIR"
                && (name.starts_with("CARGO_PROFILE_")
                    || name.starts_with("CARGO_BUILD_")
                    || name.starts_with("CARGO_TARGET_")
                    || [
                        "RUSTFLAGS",
                        "CARGO_ENCODED_RUSTFLAGS",
                        "RUSTC_WRAPPER",
                        "RUSTC_WORKSPACE_WRAPPER",
                        "CARGO_INCREMENTAL",
                        "MACOSX_DEPLOYMENT_TARGET",
                    ]
                    .contains(&name.as_str()))
        })
        .collect();
    environment.insert(
        "CARGO_BUILD_JOBS".into(),
        settings.identity_jobs().to_string(),
    );
    environment
}

/// Change the device adapter while retaining selected runtime capabilities.
pub fn use_mobile_host(manifest: &mut toml::Value) -> Result<(), CliError> {
    let features = manifest["dependencies"]["engine_desktop"]["features"]
        .as_array_mut()
        .ok_or_else(|| native_contract("Native wrapper requires explicit host features"))?;
    for feature in features {
        if feature.as_str() == Some("native") {
            *feature = toml::Value::String("mobile".into());
        }
    }
    Ok(())
}

fn native_contract(message: impl Into<String>) -> CliError {
    CliError::new("native_build_contract", message, json!({}))
}

fn manifest_value(path: &Path) -> Result<toml::Value, CliError> {
    let bytes = read_bounded(path, 4 * 1024 * 1024)?;
    toml::from_str(std::str::from_utf8(&bytes).map_err(|e| native_contract(e.to_string()))?)
        .map_err(|e| native_contract(format!("{}: {e}", path.display())))
}

/// Cargo resolves dependency and patch paths relative to their declaring manifest.
/// A generated workspace must preserve that origin, including inherited entries.
fn rebase_dependencies(value: &mut toml::Value, base: &Path) -> Result<(), CliError> {
    if let Some(entries) = value.as_table_mut() {
        for dependency in entries
            .iter_mut()
            .filter_map(|(_, value)| value.as_table_mut())
        {
            if let Some(path) = dependency.get("path").and_then(toml::Value::as_str) {
                let path = fs::canonicalize(base.join(path))
                    .map_err(|e| CliError::io(&base.join(path), e))?;
                dependency.insert(
                    "path".into(),
                    toml::Value::String(path.to_string_lossy().into()),
                );
            }
        }
    }
    Ok(())
}

fn rebase_dependency_sections(value: &mut toml::Value, base: &Path) -> Result<(), CliError> {
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(dependencies) = value.get_mut(section) {
            rebase_dependencies(dependencies, base)?;
        }
    }
    if let Some(targets) = value.get_mut("target").and_then(toml::Value::as_table_mut) {
        for target in targets.iter_mut().map(|(_, value)| value) {
            rebase_dependency_sections(target, base)?;
        }
    }
    Ok(())
}

fn native_application_manifest(project: &Path) -> Result<PathBuf, CliError> {
    let usual = project.join("app_native/Cargo.toml");
    if usual.is_file()
        && manifest_value(&usual)?
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
            == Some("engine_project_native")
    {
        return Ok(usual);
    }
    let mut sources = BTreeMap::new();
    source_files(project, project, &mut sources, "project", false)?;
    let mut selected = None;
    for key in sources.keys().filter(|key| key.ends_with("/Cargo.toml")) {
        let path = project.join(key.strip_prefix("project/").expect("project source prefix"));
        if manifest_value(&path)?
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(toml::Value::as_str)
            == Some("engine_project_native")
            && selected.replace(path).is_some()
        {
            return Err(native_contract(
                "Multiple engine_project_native package manifests",
            ));
        }
    }
    selected.ok_or_else(|| {
        native_contract("Native export requires the project's engine_project_native package")
    })
}

fn default_desktop_release_profile() -> toml::Value {
    let mut release = toml::map::Map::new();
    release.insert("opt-level".into(), toml::Value::Integer(3));
    release.insert("lto".into(), toml::Value::String("thin".into()));
    release.insert("codegen-units".into(), toml::Value::Integer(16));
    release.insert("strip".into(), toml::Value::String("debuginfo".into()));
    toml::Value::Table(release)
}

pub fn native_wrapper_manifest(project: &Path, sdk: &Path) -> Result<String, CliError> {
    native_wrapper_manifest_with_dylib(project, sdk, false)
}

pub fn native_wrapper_manifest_with_dylib(
    project: &Path,
    sdk: &Path,
    dylib: bool,
) -> Result<String, CliError> {
    let root = manifest_value(&project.join("Cargo.toml"))?;
    let original = native_application_manifest(project)?;
    let base = original.parent().expect("manifest has parent");
    let mut application = manifest_value(&original)?;
    let build = application.get("package").and_then(|p| p.get("build"));
    if build.is_some_and(|value| value != &toml::Value::Boolean(false))
        || (build.is_none() && base.join("build.rs").exists())
    {
        return Err(native_contract(
            "Native export does not replay application-wrapper build scripts; keep application registration in game::application",
        ));
    }
    let workspace = root
        .get("workspace")
        .ok_or_else(|| native_contract("Native export requires the project Cargo workspace"))?;
    let resolver = workspace
        .get("resolver")
        .and_then(toml::Value::as_str)
        .ok_or_else(|| native_contract("Native export requires an explicit workspace resolver"))?;
    rebase_dependency_sections(&mut application, base)?;
    let dependencies = application
        .get("dependencies")
        .and_then(toml::Value::as_table)
        .ok_or_else(|| {
            native_contract("Native application requires an explicit game dependency")
        })?;
    if !dependencies.contains_key("game") || dependencies.contains_key("engine_desktop") {
        return Err(native_contract(
            "Native application requires game and must not replace the engine_desktop host dependency",
        ));
    }
    let mut wrapper = toml::map::Map::new();
    let mut package = toml::Value::try_from(BTreeMap::from([
        ("name", "engine_native_application"),
        ("version", "0.1.0"),
        ("edition", "2024"),
    ]))
    .map_err(|e| native_contract(e.to_string()))?;
    let package_table = package.as_table_mut().expect("package table");
    package_table.insert("build".into(), toml::Value::Boolean(false));
    package_table.insert("autobins".into(), toml::Value::Boolean(false));
    package_table.insert("autolib".into(), toml::Value::Boolean(false));
    wrapper.insert("package".into(), package);
    wrapper.insert(
        "bin".into(),
        toml::Value::Array(vec![
            toml::Value::try_from(BTreeMap::from([
                ("name", "engine-native"),
                ("path", "src/main.rs"),
            ]))
            .map_err(|e| native_contract(e.to_string()))?,
        ]),
    );
    let mut generated_workspace = toml::map::Map::new();
    generated_workspace.insert("resolver".into(), toml::Value::String(resolver.into()));
    for key in ["dependencies", "package", "lints"] {
        if let Some(value) = workspace.get(key) {
            let mut value = value.clone();
            if key == "dependencies" {
                rebase_dependencies(&mut value, project)?;
            }
            generated_workspace.insert(key.into(), value);
        }
    }
    wrapper.insert("workspace".into(), toml::Value::Table(generated_workspace));
    for key in ["dependencies", "target", "features"] {
        if let Some(value) = application.get(key) {
            wrapper.insert(key.into(), value.clone());
        }
    }
    // Retain the native application's entire dependency feature union, not only
    // its direct game dependency. For example another dependency may enable a
    // feature used by a gameplay library without changing its catalog schema.
    let settings = super::BuildSettings::for_project(project)?;
    let mut host_features = vec![toml::Value::String("native".into())];
    for (enabled, feature_name) in [
        (settings.physics3d, "physics3d"),
        (settings.physics2d, "physics2d"),
    ] {
        if enabled
            && super::physics_selection::supports_feature(sdk, "engine_desktop", feature_name)?
        {
            host_features.push(toml::Value::String(feature_name.into()));
            if dependencies.contains_key("engine_cli")
                && super::physics_selection::supports_feature(sdk, "engine_cli", feature_name)?
            {
                // Engine-managed native builds request this host feature on Cargo's
                // command line. Carry that selection into the standalone wrapper.
                let features = wrapper
                    .entry("features")
                    .or_insert_with(|| toml::Value::Table(Default::default()))
                    .as_table_mut()
                    .ok_or_else(|| native_contract("Invalid feature table"))?;
                let defaults = features
                    .entry("default")
                    .or_insert_with(|| toml::Value::Array(Vec::new()))
                    .as_array_mut()
                    .ok_or_else(|| native_contract("Invalid default features"))?;
                let feature = toml::Value::String(format!("engine_cli/{feature_name}"));
                if !defaults.contains(&feature) {
                    defaults.push(feature);
                }
            }
        }
    }
    let host_dependency = toml::Value::try_from(BTreeMap::from([
        (
            "path",
            toml::Value::String(sdk.join("crates/engine_desktop").to_string_lossy().into()),
        ),
        ("features", toml::Value::Array(host_features)),
        ("default-features", toml::Value::Boolean(false)),
    ]))
    .map_err(|e| native_contract(e.to_string()))?;
    let wrapper_deps = wrapper
        .get_mut("dependencies")
        .and_then(toml::Value::as_table_mut)
        .expect("native app dependency table");
    wrapper_deps.insert("engine_desktop".into(), host_dependency);
    if dylib && sdk.join("crates/engine_dylib/Cargo.toml").is_file() {
        let mut dylib_features = Vec::new();
        for (enabled, feature_name) in [
            (settings.physics3d, "physics3d"),
            (settings.physics2d, "physics2d"),
            (true, "text-shaping"),
        ] {
            if enabled
                && super::physics_selection::supports_feature(sdk, "engine_dylib", feature_name)?
            {
                dylib_features.push(toml::Value::String(feature_name.into()));
            }
        }
        let dylib_dependency = toml::Value::try_from(BTreeMap::from([
            (
                "path",
                toml::Value::String(sdk.join("crates/engine_dylib").to_string_lossy().into()),
            ),
            ("features", toml::Value::Array(dylib_features)),
            ("default-features", toml::Value::Boolean(false)),
        ]))
        .map_err(|e| native_contract(e.to_string()))?;
        wrapper_deps.insert("engine_dylib".into(), dylib_dependency);
    }
    for key in ["profile", "patch", "replace"] {
        if let Some(value) = root.get(key) {
            let mut value = value.clone();
            if key == "replace" {
                rebase_dependencies(&mut value, project)?;
            }
            if key == "patch" {
                for registry in value
                    .as_table_mut()
                    .ok_or_else(|| native_contract("Invalid Cargo patch table"))?
                    .iter_mut()
                    .map(|(_, value)| value)
                {
                    rebase_dependencies(registry, project)?;
                }
            }
            wrapper.insert(key.into(), value);
        }
    }
    let profiles = wrapper
        .entry("profile")
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()))
        .as_table_mut()
        .ok_or_else(|| native_contract("Invalid Cargo profile table"))?;
    profiles
        .entry("release")
        .or_insert_with(default_desktop_release_profile);
    toml::to_string(&wrapper).map_err(|e| native_contract(e.to_string()))
}

// Name, version, registry/git source and checksum identify one resolved package.
type NativeLockedPackage = (String, String, String, String);
type NativeLockGraph = BTreeMap<NativeLockedPackage, BTreeSet<NativeLockedPackage>>;

fn native_lock_graph(bytes: &[u8]) -> Result<NativeLockGraph, CliError> {
    let document: toml::Value =
        toml::from_str(std::str::from_utf8(bytes).map_err(|e| native_contract(e.to_string()))?)
            .map_err(|e| native_contract(e.to_string()))?;
    let mut declarations = BTreeMap::new();
    for package in document
        .get("package")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| native_contract("Cargo lock has no packages"))?
    {
        let field = |name: &str| {
            package
                .get(name)
                .and_then(toml::Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        let identity = (
            field("name"),
            field("version"),
            field("source"),
            field("checksum"),
        );
        if identity.0.is_empty() || identity.1.is_empty() {
            return Err(native_contract(
                "Cargo lock package requires name and version",
            ));
        }
        let dependencies = package
            .get("dependencies")
            .map(|value| {
                value
                    .as_array()
                    .ok_or_else(|| native_contract("Invalid Cargo lock dependency list"))?
                    .iter()
                    .map(|value| {
                        value
                            .as_str()
                            .ok_or_else(|| native_contract("Invalid Cargo lock dependency"))
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        if declarations.insert(identity, dependencies).is_some() {
            return Err(native_contract("Duplicate Cargo lock package"));
        }
    }
    declarations
        .iter()
        .map(|(identity, dependencies)| {
            let dependencies = dependencies
                .iter()
                .map(|dependency| {
                    // Cargo adds version/source qualifiers when a new host
                    // dependency makes a previously bare name ambiguous.
                    let fields = dependency.split_whitespace().collect::<Vec<_>>();
                    if fields.is_empty() || fields.len() > 3 {
                        return Err(native_contract("Invalid Cargo lock dependency identity"));
                    }
                    let source = fields
                        .get(2)
                        .map(|source| {
                            source
                                .strip_prefix('(')
                                .and_then(|source| source.strip_suffix(')'))
                                .ok_or_else(|| {
                                    native_contract("Invalid Cargo lock dependency source")
                                })
                        })
                        .transpose()?;
                    let mut matches = declarations.keys().filter(|candidate| {
                        candidate.0 == fields[0]
                            && fields.get(1).is_none_or(|version| candidate.1 == *version)
                            && source.is_none_or(|source| candidate.2 == source)
                    });
                    let resolved = matches.next().cloned().ok_or_else(|| {
                        native_contract(format!("Unresolved Cargo lock dependency: {dependency}"))
                    })?;
                    if matches.next().is_some() {
                        return Err(native_contract(format!(
                            "Ambiguous Cargo lock dependency: {dependency}"
                        )));
                    }
                    Ok(resolved)
                })
                .collect::<Result<_, CliError>>()?;
            Ok((identity.clone(), dependencies))
        })
        .collect()
}

/// Host-only packages and additional versions may be added. Shared packages
/// retain their old identities and dependency resolutions, even when Cargo must
/// qualify names that were unambiguous in the original project's lock.
pub fn validate_native_lock(original: &[u8], resolved: &[u8]) -> Result<(), CliError> {
    let before = native_lock_graph(original)?;
    let after = native_lock_graph(resolved)?;
    for (package, dependencies) in &before {
        // Removing the unused Wasm wrapper can prune entire package names.
        if !after.keys().any(|candidate| candidate.0 == package.0) {
            continue;
        }
        let Some(current_dependencies) = after.get(package) else {
            return Err(CliError::new(
                "native_dependency_changed",
                "Native host resolution changed an existing locked package; update and rebuild the project before exporting",
                json!({"package":package}),
            ));
        };
        for dependency in dependencies {
            // Browser-only optional edges may disappear. An edge retained by
            // name cannot silently resolve to an added host version instead.
            if current_dependencies
                .iter()
                .any(|current| current.0 == dependency.0)
                && !current_dependencies.contains(dependency)
            {
                return Err(CliError::new(
                    "native_dependency_changed",
                    "Native host resolution changed an existing dependency edge",
                    json!({"package":package,"dependency":dependency,"resolved":current_dependencies}),
                ));
            }
        }
    }
    Ok(())
}

pub fn native_sdk_inputs(
    sdk: &Path,
    settings: super::BuildSettings,
) -> Result<BTreeMap<String, String>, CliError> {
    let mut files = BTreeMap::new();
    source_files(sdk, &sdk.join("crates"), &mut files, "sdk", false)?;
    for name in ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"] {
        files.insert(
            format!("sdk/{name}"),
            bounded_file_digest(&sdk.join(name), 4 * 1024 * 1024)?.0,
        );
    }
    cargo_config_inputs(sdk, &mut files)?;
    let environment = compiler_environment(settings);
    files.insert(
        "compiler_environment".into(),
        json_digest(&json!({"execution_policy":1,"environment":environment}))?,
    );
    Ok(files)
}

/// Write a generated wrapper file only when its bytes differ. Cargo decides
/// whether the wrapper's bin target is stale from the mtime of `src/main.rs`,
/// so replacing identical bytes would recompile the player on every relaunch.
fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    match fs::read(path) {
        Ok(current) if current == bytes => Ok(()),
        _ => crate::store::atomic_write(path, bytes),
    }
}

fn generated_inputs(directory: &Path) -> Result<BTreeMap<String, String>, CliError> {
    let mut files = BTreeMap::new();
    for name in ["Cargo.toml", "Cargo.lock", "src/main.rs"] {
        files.insert(
            name.into(),
            bounded_file_digest(&directory.join(name), 4 * 1024 * 1024)?.0,
        );
    }
    cargo_config_inputs(directory, &mut files)?;
    Ok(files)
}

pub fn confined_executable(executable: &Path, target: &Path) -> Result<PathBuf, CliError> {
    let executable = fs::canonicalize(executable).map_err(|e| CliError::io(executable, e))?;
    let target = fs::canonicalize(target).map_err(|e| CliError::io(target, e))?;
    if !executable.starts_with(&target) || !executable.is_file() {
        return Err(CliError::new(
            "native_artifact_invalid",
            "Cargo native artifact is outside its target directory",
            json!({"path":executable,"target":target}),
        ));
    }
    Ok(executable)
}

/// Everything a native player's identity depends on except the Cargo artifacts.
/// The profile is part of it: a dev and a release player are different builds.
fn player_digest(
    sdk: &BTreeMap<String, String>,
    wrapper: Option<&BTreeMap<String, String>>,
    expected: Option<&ExpectedBuild>,
    host: &str,
    profile: super::BuildProfile,
    dylib: bool,
) -> Result<String, CliError> {
    let mut payload = json!({
        "sdk":sdk,"wrapper":wrapper,
        "simulation_identity":expected.map_or("", |e| e.simulation.as_str()),
        "authoring_identity":expected.map_or("", |e| e.authoring.as_str()),
        "project_source_hash":expected.map(|e| e.source_hash.as_str()),
        "target":host,"profile":profile.name(),"features":["native"]
    });
    if dylib && profile == super::BuildProfile::Dev {
        payload["dylib"] = json!(true);
    }
    json_digest(&payload)
}

/// The application a native player must be compiled against: the source hash
/// and identities the player's content and worker were admitted with.
pub struct ExpectedBuild {
    pub profile: super::BuildProfile,
    pub source_hash: String,
    pub simulation: String,
    pub authoring: String,
}

/// The selected release publication, which export packages. It must be ready
/// and current: export never compiles a stale application's player.
fn selected_release(project: &Path) -> Result<ExpectedBuild, CliError> {
    let observation = super::status(project)?;
    let release = &observation["retained_profiles"]["release"];
    let text = |value: &Value| value.as_str().unwrap_or("").to_owned();
    let expected = ExpectedBuild {
        profile: super::BuildProfile::Release,
        source_hash: text(&release["source_hash"]),
        simulation: text(&release["identities"]["simulation"]),
        authoring: text(&release["identities"]["authoring"]),
    };
    if expected.simulation.is_empty() || release["status"] != "ready" || release["stale"] != false {
        return Err(CliError::new(
            "native_identity_missing",
            "Build the project's release application before native export",
            json!({}),
        ));
    }
    Ok(expected)
}

/// Compile one native player against the selected project's same application
/// factory. The generated wrapper is build input, never authored game content.
///
/// An independent project's player is built for `expected` (play passes its own
/// worker's build; `None` selects the release publication, as export does) into
/// the profile's own target directory. A scene-only project has no expectation
/// and uses the SDK's shared target.
pub fn build_native_player(
    project: &Path,
    sdk: &Path,
    profile: super::BuildProfile,
    expected: Option<&ExpectedBuild>,
) -> Result<Value, CliError> {
    let sdk_directory = fs::canonicalize(sdk).map_err(|e| CliError::io(sdk, e))?;
    let project_directory = fs::canonicalize(project).map_err(|e| CliError::io(project, e))?;
    let sdk = sdk_directory.as_path();
    let project = project_directory.as_path();
    let host = compiler_host()?;
    let independent =
        super::has_manifest(project) && !crate::scripted_runtime::is_scripted_project(project);
    let target = if independent {
        project.join(".engine/desktop-target")
    } else {
        sdk.join("target")
    };
    fs::create_dir_all(project.join(".engine")).map_err(|e| CliError::io(project, e))?;
    let lock_path = project.join(".engine/desktop-build.lock");
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|e| CliError::io(&lock_path, e))?;
    fs2::FileExt::lock_exclusive(&lock).map_err(|e| CliError::io(&lock_path, e))?;
    let selected;
    let expected = match expected {
        Some(expected) => Some(expected),
        None if independent => {
            selected = selected_release(project)?;
            Some(&selected)
        }
        None => None,
    };
    debug_assert!(expected.is_none_or(|expected| expected.profile == profile));
    let identity = expected.map_or("", |expected| expected.simulation.as_str());
    let authoring_identity = expected.map_or("", |expected| expected.authoring.as_str());
    let settings = super::BuildSettings::for_project(project)?;
    let dylib_active = profile == super::BuildProfile::Dev && settings.use_dylib(profile);
    let link_engine_dylib =
        dylib_active && independent && sdk.join("crates/engine_dylib/Cargo.toml").is_file();
    let files = native_sdk_inputs(sdk, settings)?;
    let directory = if independent {
        let manifest = native_wrapper_manifest_with_dylib(project, sdk, link_engine_dylib)?;
        let directory = project.join(".engine/native-player");
        fs::create_dir_all(directory.join("src")).map_err(|e| CliError::io(&directory, e))?;
        write_if_changed(&directory.join("Cargo.toml"), manifest.as_bytes())?;
        let main_rs: &[u8] = if link_engine_dylib {
            b"#[allow(unused_extern_crates)]\nextern crate engine_dylib;\nfn main() { engine_desktop::native::main_entry(Some(game::application)); }\n"
        } else {
            b"fn main() { engine_desktop::native::main_entry(Some(game::application)); }\n"
        };
        write_if_changed(&directory.join("src/main.rs"), main_rs)?;
        // Seed resolution from the game's lock and validate shared resolutions
        // below. Follow Cargo's network/offline policy so a first native export
        // can fetch host dependencies without requiring a separate warmup build.
        let source_lock = read_bounded(&project.join("Cargo.lock"), 4 * 1024 * 1024)?;
        write_if_changed(&directory.join("Cargo.lock"), &source_lock)?;
        let mut command = Command::new("cargo");
        command
            .args([
                crate::prerequisites::rust_selector(),
                "metadata",
                "--format-version=1",
            ])
            .arg("--filter-platform")
            .arg(&host)
            .current_dir(&directory);
        // Full metadata resolves the seeded lock; --no-deps skips resolution.
        // Filtering to the actual host avoids fetching unused platform archives
        // (for example ALSA/GTK on macOS) merely to describe their metadata.
        // We do not consume its JSON. The shared Cargo supervisor bounds and
        // drains both pipes, including an oversized dependency graph line.
        settings.apply(&mut command);
        run_command(command, &mut Vec::new(), CargoPhase::DesktopBuild).map_err(|error| {
            CliError::new(
                "native_dependencies_missing",
                "Native wrapper dependency resolution failed",
                json!({"cause":error}),
            )
        })?;
        validate_native_lock(
            &source_lock,
            &read_bounded(&directory.join("Cargo.lock"), 4 * 1024 * 1024)?,
        )?;
        directory
    } else {
        sdk.to_owned()
    };
    let wrapper_inputs = independent
        .then(|| generated_inputs(&directory))
        .transpose()?;
    let before = player_digest(
        &files,
        wrapper_inputs.as_ref(),
        expected,
        &host,
        profile,
        dylib_active,
    )?;
    let mut rpath_dirs = Vec::new();
    if dylib_active {
        let shared = super::cargo::resolve_desktop_build_dir(project, sdk);
        rpath_dirs.push(shared.path().join(&host).join("debug/deps"));
        rpath_dirs.push(target.join(&host).join("debug/deps"));
        rpath_dirs.extend(super::dylib::rustc_sysroot_lib_dirs().iter().cloned());
    }
    let mut command = Command::new("cargo");
    command.args([crate::prerequisites::rust_selector(), "build", "--locked"]);
    command.args(match profile {
        super::BuildProfile::Release => ["--release"],
        super::BuildProfile::Dev => ["--profile=dev"],
    });
    command.args(["--bin", "engine-native", "--message-format=json"]);
    if !independent {
        command.args(["-p", "engine_desktop", "--features", "native"]);
    }
    command
        .arg("--target")
        .arg(&host)
        .current_dir(&directory)
        .env("ENGINE_PROJECT_BUILD_ID", identity)
        .env("ENGINE_PROJECT_AUTHORING_ID", authoring_identity)
        .envs(profile.environment());
    super::cargo::desktop_target_dir(&mut command, project, sdk, &target);
    settings.apply(&mut command);
    super::cargo::apply_linker_and_dylib_flags(
        &mut command,
        project,
        profile,
        CargoPhase::DesktopBuild,
        dylib_active,
        &rpath_dirs,
    );
    super::cargo::apply_dev_codegen_backend(&mut command, profile, CargoPhase::DesktopBuild);
    let mut diagnostics = Vec::new();
    let artifacts = run_command(command, &mut diagnostics, CargoPhase::DesktopBuild)?;
    let executable = artifacts.desktop.ok_or_else(|| {
        CliError::new(
            "native_artifact_missing",
            "Cargo did not report the native player",
            json!({}),
        )
    })?;
    let executable = confined_executable(&executable, &target)?;
    let after_files = native_sdk_inputs(sdk, super::BuildSettings::for_project(project)?)?;
    if files != after_files
        || (independent && Some(generated_inputs(&directory)?) != wrapper_inputs)
        || match expected {
            Some(expected) => {
                super::status(project)?["retained_profiles"][profile.name()]["current_source_hash"]
                    != expected.source_hash
            }
            None => false,
        }
    {
        return Err(CliError::new(
            "build_inputs_changed",
            "Native application inputs changed during compilation",
            json!({}),
        ));
    }
    let limit = executable_limit(profile);
    let (sha256, size) = bounded_file_digest(&executable, limit)?;
    let frozen = project.join(".engine/desktop-builds").join(&sha256);
    fs::create_dir_all(&frozen).map_err(|e| CliError::io(&frozen, e))?;
    let path = frozen.join(super::executable_name("engine-native"));
    if !path.exists() {
        let bytes = read_bounded(&executable, limit)?;
        if digest(&bytes) != sha256 {
            return Err(CliError::new(
                "build_inputs_changed",
                "Native executable changed during snapshot",
                json!({}),
            ));
        }
        crate::store::atomic_write_new(&path, &bytes)?;
    } else if bounded_file_digest(&path, limit)?.0 != sha256 {
        return Err(CliError::new(
            "native_snapshot_corrupt",
            "Native artifact snapshot differs",
            json!({}),
        ));
    }
    let lock_sha256 = bounded_file_digest(&directory.join("Cargo.lock"), 4 * 1024 * 1024)?.0;
    Ok(
        json!({"format_version":1,"executable":path,"sha256":sha256,"bytes":size,"source_hash":before,"simulation_identity":identity,"target_os":std::env::consts::OS,"target_arch":std::env::consts::ARCH,"target_triple":host,"toolchain":crate::prerequisites::rust_channel(),"profile":profile.name(),"features":["native"],"runtime":"native","cargo_target_scope":if independent{"project_private_desktop"}else{"shared_sdk"},"lock_sha256":lock_sha256,"wrapper_inputs":wrapper_inputs,"cargo_output":artifacts.report.summary(),"diagnostics":diagnostics}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiler_host_is_taken_from_the_pinned_compiler_not_target_environment() {
        assert_eq!(
            parse_compiler_host("rustc 1.98.1\nhost: aarch64-apple-darwin\nrelease: 1.98.1")
                .unwrap(),
            "aarch64-apple-darwin"
        );
        assert_eq!(
            parse_compiler_host("host: x86_64-pc-windows-msvc\n").unwrap(),
            "x86_64-pc-windows-msvc"
        );
        assert!(parse_compiler_host("host: ../../invalid").is_err());
        assert!(parse_compiler_host("release: 1.98.1").is_err());
    }

    #[test]
    fn generated_wrapper_files_keep_their_mtime_when_the_bytes_are_unchanged() {
        let directory =
            std::env::temp_dir().join(format!("engine-wrapper-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("main.rs");
        write_if_changed(&path, b"fn main() {}\n").unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        write_if_changed(&path, b"fn main() {}\n").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), old);
        write_if_changed(&path, b"fn main() { }\n").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"fn main() { }\n");
        assert_ne!(fs::metadata(&path).unwrap().modified().unwrap(), old);
        fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn dev_player_executable_bound_exceeds_release_and_covers_a_real_dev_game() {
        use crate::BuildProfile;
        assert_eq!(executable_limit(BuildProfile::Release), 128 * 1024 * 1024);
        // Hoardkeeper's dev player is 164,062,688 bytes (EI-458).
        assert!(executable_limit(BuildProfile::Dev) > 164_062_688);
        assert!(executable_limit(BuildProfile::Dev) <= 256 * 1024 * 1024);
    }

    #[test]
    fn player_digest_separates_dev_and_release_for_the_same_inputs() {
        use crate::BuildProfile;
        let sdk = BTreeMap::from([("sdk/Cargo.toml".to_owned(), "a".to_owned())]);
        let expected = |profile| ExpectedBuild {
            profile,
            source_hash: "s".into(),
            simulation: "i".into(),
            authoring: "a".into(),
        };
        let digest_for = |profile, dylib| {
            player_digest(&sdk, None, Some(&expected(profile)), "host", profile, dylib).unwrap()
        };
        let release = digest_for(BuildProfile::Release, false);
        assert_ne!(release, digest_for(BuildProfile::Dev, false));
        assert_eq!(release, digest_for(BuildProfile::Release, false));
        assert_eq!(release, digest_for(BuildProfile::Release, true));
        assert_ne!(
            digest_for(BuildProfile::Dev, false),
            digest_for(BuildProfile::Dev, true)
        );
    }

    #[test]
    fn shell_fingerprint_observes_source_lock_and_compiler_inputs() {
        let root = tempfile::tempdir().unwrap();
        let sdk = root.path();
        fs::create_dir_all(sdk.join("crates/engine_desktop/src")).unwrap();
        for name in ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"] {
            fs::write(sdk.join(name), name).unwrap();
        }
        let source = sdk.join("crates/engine_desktop/src/lib.rs");
        fs::write(&source, "pub fn one() {}").unwrap();
        let before = fingerprint(sdk, "test-host-triple", Default::default()).unwrap();
        fs::write(&source, "pub fn two() {}").unwrap();
        assert_ne!(
            before,
            fingerprint(sdk, "test-host-triple", Default::default()).unwrap()
        );
        let edited = fingerprint(sdk, "test-host-triple", Default::default()).unwrap();
        fs::write(sdk.join("Cargo.lock"), "changed dependencies").unwrap();
        assert_ne!(
            edited,
            fingerprint(sdk, "test-host-triple", Default::default()).unwrap()
        );
    }

    fn native_project() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        for directory in [
            "app_native/src",
            "game",
            "patch",
            "helper",
            "crates/engine_desktop",
        ] {
            fs::create_dir_all(root.path().join(directory)).unwrap();
        }
        fs::write(
            root.path().join("crates/engine_desktop/Cargo.toml"),
            "[features]\nphysics2d=[]\n",
        )
        .unwrap();
        fs::write(
            root.path().join("Cargo.toml"),
            r#"
[workspace]
members = ["game", "app_native"]
resolver = "3"
[workspace.dependencies]
game = { path = "game", default-features = false, features = ["shared"] }
[profile.release]
opt-level = 2
panic = "abort"
[profile.release.package.helper]
opt-level = 1
[patch.crates-io]
patched = { path = "patch" }
"#,
        )
        .unwrap();
        fs::write(
            root.path().join("app_native/Cargo.toml"),
            r#"
[package]
name = "engine_project_native"
version = "0.1.0"
edition = "2024"
[dependencies]
game = { workspace = true, features = ["local"] }
helper = { path = "../helper", features = ["simulation_mode"] }
[features]
default = ["game/extra"]
[target.'cfg(windows)'.dependencies]
other = { path = "../helper", package = "helper" }
"#,
        )
        .unwrap();
        root
    }

    #[test]
    fn native_export_retains_the_cli_physics_feature_selected_by_build() {
        let project = native_project();
        let root = fs::canonicalize(project.path()).unwrap();
        fs::create_dir(root.join("crates/engine_cli")).unwrap();
        fs::write(
            root.join("crates/engine_cli/Cargo.toml"),
            "[features]\nphysics2d=[]\n",
        )
        .unwrap();
        let path = root.join("app_native/Cargo.toml");
        let source = fs::read_to_string(&path).unwrap();
        fs::write(
            &path,
            source.replace(
                "[dependencies]",
                "[dependencies]\nengine_cli={path='../crates/engine_cli',default-features=false}",
            ),
        )
        .unwrap();
        let value: toml::Value =
            toml::from_str(&native_wrapper_manifest(&root, &root).unwrap()).unwrap();
        assert_eq!(
            value["features"]["default"],
            toml::Value::Array(vec!["game/extra".into(), "engine_cli/physics2d".into()])
        );
    }

    #[test]
    fn legacy_sdk_export_uses_its_existing_defaults() {
        let project = native_project();
        let root = fs::canonicalize(project.path()).unwrap();
        fs::write(
            root.join("crates/engine_desktop/Cargo.toml"),
            "[features]\nnative=[]\n",
        )
        .unwrap();
        let value: toml::Value =
            toml::from_str(&native_wrapper_manifest(&root, &root).unwrap()).unwrap();
        assert_eq!(
            value["dependencies"]["engine_desktop"]["features"],
            toml::Value::Array(vec!["native".into()])
        );
    }

    #[test]
    fn native_and_mobile_wrappers_preserve_disabled_physics() {
        let project = native_project();
        let root = fs::canonicalize(project.path()).unwrap();
        fs::write(root.join("scene.json"), "{}").unwrap();
        fs::write(root.join("engine.toml"),
            "format_version=1\nname='3D'\nentry_scene='scene.json'\ngame_crate='game'\nengine_path='.'\n[build]\nphysics2d=false\n").unwrap();
        let mut value: toml::Value =
            toml::from_str(&native_wrapper_manifest(&root, &root).unwrap()).unwrap();
        assert_eq!(
            value["dependencies"]["engine_desktop"]["features"],
            toml::Value::Array(vec!["native".into()])
        );
        use_mobile_host(&mut value).unwrap();
        assert_eq!(
            value["dependencies"]["engine_desktop"]["features"],
            toml::Value::Array(vec!["mobile".into()])
        );
        assert_eq!(
            value["features"]["default"],
            toml::Value::Array(vec!["game/extra".into()])
        );
    }

    #[test]
    fn native_and_mobile_wrappers_honor_physics3d_selection() {
        let project = native_project();
        let root = fs::canonicalize(project.path()).unwrap();
        fs::write(
            root.join("crates/engine_desktop/Cargo.toml"),
            "[features]\nphysics3d=[]\nphysics2d=[]\n",
        )
        .unwrap();
        fs::write(root.join("scene.json"), "{}").unwrap();
        fs::write(
            root.join("engine.toml"),
            "format_version=1\nname='2D'\nentry_scene='scene.json'\ngame_crate='game'\nengine_path='.'\n[build]\nphysics3d=false\n",
        )
        .unwrap();
        let value: toml::Value =
            toml::from_str(&native_wrapper_manifest(&root, &root).unwrap()).unwrap();
        assert_eq!(
            value["dependencies"]["engine_desktop"]["features"],
            toml::Value::Array(vec!["native".into(), "physics2d".into()])
        );
        fs::write(
            root.join("engine.toml"),
            "format_version=1\nname='3D'\nentry_scene='scene.json'\ngame_crate='game'\nengine_path='.'\n[build]\nphysics2d=false\n",
        )
        .unwrap();
        let value: toml::Value =
            toml::from_str(&native_wrapper_manifest(&root, &root).unwrap()).unwrap();
        assert_eq!(
            value["dependencies"]["engine_desktop"]["features"],
            toml::Value::Array(vec!["native".into(), "physics3d".into()])
        );
    }

    #[test]
    fn native_wrapper_preserves_dependency_features_profiles_and_patches() {
        let root = native_project();
        let root = fs::canonicalize(root.path()).unwrap();
        let value: toml::Value =
            toml::from_str(&native_wrapper_manifest(&root, &root).unwrap()).unwrap();
        assert_eq!(
            value["dependencies"]["engine_desktop"]["features"],
            toml::Value::Array(vec!["native".into(), "physics2d".into()])
        );
        assert_eq!(value["workspace"]["resolver"].as_str(), Some("3"));
        assert_eq!(
            value["workspace"]["dependencies"]["game"]["path"].as_str(),
            root.join("game").to_str()
        );
        assert_eq!(
            value["workspace"]["dependencies"]["game"]["default-features"].as_bool(),
            Some(false)
        );
        assert_eq!(
            value["dependencies"]["game"]["workspace"].as_bool(),
            Some(true)
        );
        assert_eq!(
            value["dependencies"]["game"]["features"][0].as_str(),
            Some("local")
        );
        assert_eq!(
            value["dependencies"]["helper"]["path"].as_str(),
            root.join("helper").to_str()
        );
        assert_eq!(value["features"]["default"][0].as_str(), Some("game/extra"));
        assert_eq!(
            value["profile"]["release"]["opt-level"].as_integer(),
            Some(2)
        );
        assert_eq!(value["profile"]["release"]["panic"].as_str(), Some("abort"));
        assert!(value["profile"]["release"].get("lto").is_none());
        assert!(value["profile"]["release"].get("strip").is_none());
        assert_eq!(
            value["patch"]["crates-io"]["patched"]["path"].as_str(),
            root.join("patch").to_str()
        );
        assert_eq!(
            value["target"]["cfg(windows)"]["dependencies"]["other"]["path"].as_str(),
            root.join("helper").to_str()
        );
        assert_eq!(value["package"]["build"].as_bool(), Some(false));
    }

    #[test]
    fn native_wrapper_injects_high_perf_release_profile_when_workspace_omits_it() {
        let project = native_project();
        let root = fs::canonicalize(project.path()).unwrap();

        // Case 1: workspace has no [profile] table at all.
        fs::write(
            root.join("Cargo.toml"),
            r#"
[workspace]
members = ["game", "app_native"]
resolver = "3"
[workspace.dependencies]
game = { path = "game", default-features = false, features = ["shared"] }
"#,
        )
        .unwrap();
        let value: toml::Value =
            toml::from_str(&native_wrapper_manifest(&root, &root).unwrap()).unwrap();
        let release = &value["profile"]["release"];
        assert_eq!(release["opt-level"].as_integer(), Some(3));
        assert_eq!(release["lto"].as_str(), Some("thin"));
        assert_eq!(release["codegen-units"].as_integer(), Some(16));
        assert_eq!(release["strip"].as_str(), Some("debuginfo"));

        // Case 2: workspace defines [profile.dev] only; inject [profile.release] without losing dev.
        fs::write(
            root.join("Cargo.toml"),
            r#"
[workspace]
members = ["game", "app_native"]
resolver = "3"
[workspace.dependencies]
game = { path = "game", default-features = false, features = ["shared"] }
[profile.dev]
opt-level = 1
"#,
        )
        .unwrap();
        let value: toml::Value =
            toml::from_str(&native_wrapper_manifest(&root, &root).unwrap()).unwrap();
        assert_eq!(value["profile"]["dev"]["opt-level"].as_integer(), Some(1));
        assert_eq!(
            value["profile"]["release"]["opt-level"].as_integer(),
            Some(3)
        );
        assert_eq!(value["profile"]["release"]["lto"].as_str(), Some("thin"));
        assert_eq!(
            value["profile"]["release"]["codegen-units"].as_integer(),
            Some(16)
        );
        assert_eq!(
            value["profile"]["release"]["strip"].as_str(),
            Some("debuginfo")
        );
    }

    #[test]
    fn native_wrapper_rejects_unreplayed_build_scripts_and_implicit_resolvers() {
        let root = native_project();
        fs::write(root.path().join("app_native/build.rs"), "fn main() {}").unwrap();
        assert!(
            native_wrapper_manifest(root.path(), root.path())
                .unwrap_err()
                .message
                .contains("build scripts")
        );
        fs::remove_file(root.path().join("app_native/build.rs")).unwrap();
        let path = root.path().join("Cargo.toml");
        let text = fs::read_to_string(&path)
            .unwrap()
            .replace("resolver = \"3\"", "");
        fs::write(path, text).unwrap();
        assert!(
            native_wrapper_manifest(root.path(), root.path())
                .unwrap_err()
                .message
                .contains("resolver")
        );
    }

    #[test]
    fn native_lock_allows_new_host_packages_but_rejects_changed_existing_packages() {
        let original = b"version = 4\n[[package]]\nname = 'shared'\nversion = '1.0.0'\nsource = 'registry+example'\nchecksum = 'original'\n";
        let original_text = std::str::from_utf8(original).unwrap();
        let added =
            format!("{original_text}\n[[package]]\nname = 'host_only'\nversion = '2.0.0'\n");
        validate_native_lock(original, added.as_bytes()).unwrap();
        for changed in [
            original_text.replace("1.0.0", "1.0.1"),
            original_text.replace("registry+example", "registry+other"),
            original_text.replace("original", "changed"),
        ] {
            assert_eq!(
                validate_native_lock(original, changed.as_bytes())
                    .unwrap_err()
                    .code,
                "native_dependency_changed"
            );
        }
    }

    #[test]
    fn native_lock_allows_host_versions_without_rebinding_existing_dependency_edges() {
        let original = r#"
version = 4
[[package]]
name = "game"
version = "0.1.0"
dependencies = ["shared"]
[[package]]
name = "shared"
version = "2.0.0"
source = "registry+example"
checksum = "original"
"#;
        let host = r#"
[[package]]
name = "host"
version = "0.1.0"
dependencies = ["shared 1.0.0"]
[[package]]
name = "shared"
version = "1.0.0"
source = "registry+example"
checksum = "host-version"
"#;
        let resolved = format!(
            "{}{host}",
            original.replace(
                "dependencies = [\"shared\"]",
                "dependencies = [\"shared 2.0.0\"]"
            )
        );
        validate_native_lock(original.as_bytes(), resolved.as_bytes()).unwrap();
        let rebound = resolved.replacen("shared 2.0.0", "shared 1.0.0", 1);
        let error = validate_native_lock(original.as_bytes(), rebound.as_bytes()).unwrap_err();
        assert_eq!(error.code, "native_dependency_changed");
        assert_eq!(error.details["package"][0], "game");
        assert_eq!(error.details["dependency"][1], "2.0.0");

        // Source qualifiers are significant even for equal names/versions.
        let alternate = host
            .replace("1.0.0", "2.0.0")
            .replace("registry+example", "registry+other")
            .replace("[\"shared 2.0.0\"]", "[\"shared 2.0.0 (registry+other)\"]");
        let qualified = format!(
            "{}{alternate}",
            original.replace("[\"shared\"]", "[\"shared 2.0.0 (registry+example)\"]")
        );
        validate_native_lock(original.as_bytes(), qualified.as_bytes()).unwrap();
        let wrong_source = qualified.replacen(
            "shared 2.0.0 (registry+example)",
            "shared 2.0.0 (registry+other)",
            1,
        );
        assert_eq!(
            validate_native_lock(original.as_bytes(), wrong_source.as_bytes())
                .unwrap_err()
                .code,
            "native_dependency_changed"
        );
    }

    #[test]
    fn native_lock_allows_pruning_unused_browser_packages_and_optional_edges() {
        let original = b"version = 4\n[[package]]\nname = 'shared'\nversion = '1.0.0'\ndependencies = ['browser']\n[[package]]\nname = 'browser'\nversion = '1.0.0'\n";
        let native = b"version = 4\n[[package]]\nname = 'shared'\nversion = '1.0.0'\n";
        validate_native_lock(original, native).unwrap();
    }

    #[test]
    fn native_artifacts_and_generated_guards_are_bounded_to_the_original_build() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("target");
        fs::create_dir(&target).unwrap();
        let inside = target.join("engine-native");
        let outside = root.path().join("other-binary");
        fs::write(&inside, "inside").unwrap();
        fs::write(&outside, "outside").unwrap();
        assert_eq!(
            confined_executable(&inside, &target).unwrap(),
            fs::canonicalize(&inside).unwrap()
        );
        assert_eq!(
            confined_executable(&outside, &target).unwrap_err().code,
            "native_artifact_invalid"
        );
        #[cfg(unix)]
        {
            let link = target.join("link");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert_eq!(
                confined_executable(&link, &target).unwrap_err().code,
                "native_artifact_invalid"
            );
        }
        fs::create_dir_all(root.path().join("src")).unwrap();
        for path in ["Cargo.toml", "Cargo.lock", "src/main.rs"] {
            fs::write(root.path().join(path), path).unwrap();
        }
        let before = generated_inputs(root.path()).unwrap();
        fs::write(root.path().join("src/main.rs"), "changed factory").unwrap();
        assert_ne!(before, generated_inputs(root.path()).unwrap());
        let before = generated_inputs(root.path()).unwrap();
        fs::create_dir(root.path().join(".cargo")).unwrap();
        fs::write(
            root.path().join(".cargo/config.toml"),
            "[build]\nrustflags=['--cfg','changed']",
        )
        .unwrap();
        assert_ne!(before, generated_inputs(root.path()).unwrap());
    }

    #[test]
    fn native_wrapper_manifest_with_dylib_wires_engine_dylib_when_opted_in() {
        let root = native_project();
        fs::create_dir_all(root.path().join("crates/engine_dylib")).unwrap();
        fs::write(
            root.path().join("crates/engine_dylib/Cargo.toml"),
            "[package]\nname='engine_dylib'\nversion='0.1.0'\n[features]\nphysics3d=[]\nphysics2d=[]\ntext-shaping=[]\n",
        )
        .unwrap();
        let static_manifest: toml::Value =
            toml::from_str(&native_wrapper_manifest(root.path(), root.path()).unwrap()).unwrap();
        assert!(
            static_manifest["dependencies"]
                .get("engine_dylib")
                .is_none()
        );

        let dylib_manifest: toml::Value = toml::from_str(
            &native_wrapper_manifest_with_dylib(root.path(), root.path(), true).unwrap(),
        )
        .unwrap();
        let dep = &dylib_manifest["dependencies"]["engine_dylib"];
        assert_eq!(dep["default-features"].as_bool(), Some(false));
        assert!(
            dep["path"]
                .as_str()
                .unwrap()
                .ends_with("crates/engine_dylib")
        );
        let feats: Vec<&str> = dep["features"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(toml::Value::as_str)
            .collect();
        assert_eq!(feats, vec!["physics3d", "physics2d", "text-shaping"]);
    }
}
