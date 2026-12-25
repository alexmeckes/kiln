//! Opt-in dynamic linking (`engine_dylib`) orchestration for fast native `dev` builds.
//!
//! When enabled via `ENGINE_USE_DYLIB=1` or `[build] dylib = true` in `engine.toml` on
//! `BuildProfile::Dev`:
//! - Pre-builds `crates/engine_dylib` once into a shared SDK dylib cache directory
//!   (matching the project's `physics3d`, `physics2d`, and `text-shaping` features).
//! - Wires `-C prefer-dynamic` and platform rpath link args cleanly when no custom
//!   user `RUSTFLAGS`/linker overrides are present.
//! - Injects the platform dynamic library search path (`DYLD_LIBRARY_PATH` on macOS,
//!   `LD_LIBRARY_PATH` on Linux, `PATH` on Windows) when spawning dev child processes
//!   so dynamically linked binaries launch seamlessly with zero missing-dylib errors.
//!
//! Release, Wasm, and default static workflows remain 100% unchanged.

use super::{
    BuildProfile, Manifest,
    cargo::{self, BuildDirResolution, CargoPhase},
    physics_selection,
    settings::DYLIB_OVERRIDE,
    target_directory,
};
use crate::CliError;
use serde_json::Value;
use std::{
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
};

/// Result of preparing `engine_dylib` for a dev native build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedDylib {
    /// Target directory where `engine_dylib` artifacts were built.
    pub target_dir: PathBuf,
    /// Dynamic library search directories (dylib `deps/`, `debug/`, and rustc sysroot lib dirs).
    pub search_dirs: Vec<PathBuf>,
    /// Path to the built `libengine_dylib.{dylib,so}` / `engine_dylib.dll` artifact if reported.
    pub library_path: Option<PathBuf>,
}

/// Platform environment variable controlling dynamic library lookup at process launch.
pub fn library_path_env_var() -> &'static str {
    library_path_env_var_for_os(std::env::consts::OS)
}

/// Testable helper mapping `std::env::consts::OS` to its dynamic loader search path variable.
pub fn library_path_env_var_for_os(os: &str) -> &'static str {
    match os {
        "macos" => "DYLD_LIBRARY_PATH",
        "windows" => "PATH",
        _ => "LD_LIBRARY_PATH",
    }
}

/// Prepend `dirs` (deduplicated, preserving order) ahead of any existing path list.
pub fn prepend_library_search_paths(existing: Option<&OsStr>, dirs: &[PathBuf]) -> OsString {
    let mut combined: Vec<PathBuf> = Vec::with_capacity(dirs.len() + 4);
    for dir in dirs {
        if !dir.as_os_str().is_empty() && !combined.iter().any(|seen| seen == dir) {
            combined.push(dir.clone());
        }
    }
    if let Some(existing) = existing {
        for entry in std::env::split_paths(existing) {
            if !entry.as_os_str().is_empty() && !combined.iter().any(|seen| seen == &entry) {
                combined.push(entry);
            }
        }
    }
    std::env::join_paths(&combined).unwrap_or_else(|_| existing.unwrap_or_default().to_owned())
}

/// Discover the pinned rustc host triple (cached for the process lifetime).
pub fn host_triple() -> Option<&'static str> {
    static TRIPLE: OnceLock<Option<String>> = OnceLock::new();
    TRIPLE
        .get_or_init(|| {
            let output = Command::new("rustc")
                .args([super::prerequisites::rust_selector(), "-vV"])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&output.stdout);
            text.lines()
                .find_map(|line| line.strip_prefix("host: "))
                .map(str::trim)
                .filter(|host| !host.is_empty())
                .map(str::to_owned)
        })
        .as_deref()
}

/// Discover the pinned rustc sysroot dynamic library directories containing `libstd-*`.
pub fn rustc_sysroot_lib_dirs() -> &'static [PathBuf] {
    static DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    DIRS.get_or_init(|| {
        let Ok(output) = Command::new("rustc")
            .args([super::prerequisites::rust_selector(), "--print", "sysroot"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        else {
            return Vec::new();
        };
        if !output.status.success() {
            return Vec::new();
        }
        let sysroot = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
        let mut dirs = Vec::new();
        if let Some(triple) = host_triple() {
            let target_lib = sysroot.join("lib/rustlib").join(triple).join("lib");
            if target_lib.is_dir() {
                dirs.push(target_lib);
            }
        }
        let host_lib = sysroot.join("lib");
        if host_lib.is_dir() && !dirs.iter().any(|seen| seen == &host_lib) {
            dirs.push(host_lib);
        }
        dirs
    })
}

/// Resolve the shared SDK target directory for pre-built `engine_dylib` dev artifacts
/// (`<sdk>/.engine-cache/build-dylib`, falling back to OS cache or project-private
/// `.engine/target/dylib`). Honors `ENGINE_ISOLATED_BUILD_DIR=1`.
pub fn resolve_dylib_target_dir(project_root: &Path, sdk: &Path) -> BuildDirResolution {
    let isolated = cargo::is_isolated_build_dir_requested();
    let private = target_directory(project_root).join("dylib");
    if isolated || sdk.as_os_str().is_empty() {
        return BuildDirResolution::ProjectPrivate(private);
    }
    let Ok(canonical_sdk) = fs::canonicalize(sdk) else {
        return BuildDirResolution::ProjectPrivate(private);
    };
    if let Ok(canonical_project) = fs::canonicalize(project_root)
        && canonical_sdk == canonical_project
    {
        return BuildDirResolution::ProjectPrivate(private);
    }
    if let Some(dir) =
        cargo::ensure_writable_cache_dir(&canonical_sdk.join(".engine-cache/build-dylib"))
    {
        return BuildDirResolution::SharedSdk(dir);
    }
    if let Some(os_dir) = cargo::resolve_os_cache_subdir(&canonical_sdk, "dylib") {
        return BuildDirResolution::SharedSdk(os_dir);
    }
    BuildDirResolution::ProjectPrivate(private)
}

/// Feature list to enable on `crates/engine_dylib` matching the project's native build settings.
pub fn engine_dylib_features(manifest: &Manifest) -> Result<Vec<&'static str>, CliError> {
    let mut features = Vec::new();
    for (enabled, name) in [
        (manifest.build.physics3d, "physics3d"),
        (manifest.build.physics2d, "physics2d"),
        (true, "text-shaping"),
    ] {
        if enabled
            && physics_selection::supports_feature(&manifest.engine_path, "engine_dylib", name)?
        {
            features.push(name);
        }
    }
    Ok(features)
}

/// Whether dev dynamic linking is enabled for `project_root` via `ENGINE_USE_DYLIB`
/// or `engine.toml [build].dylib`.
pub fn is_dylib_enabled_for_project(project_root: &Path) -> bool {
    if let Ok(Some(flag)) =
        super::settings::dylib_override(std::env::var_os(DYLIB_OVERRIDE).as_deref())
    {
        return flag;
    }
    super::has_manifest(project_root)
        && super::manifest(project_root).is_ok_and(|(_, manifest)| manifest.build.dylib)
}

/// Pre-build `crates/engine_dylib` once into the shared SDK dylib directory for `dev`
/// native builds when `ENGINE_USE_DYLIB=1` or `[build] dylib = true` is active.
///
/// Returns `Ok(None)` for release builds, when dylib mode is disabled, or when the
/// selected SDK checkout does not ship `crates/engine_dylib`.
pub fn ensure_engine_dylib(
    project_root: &Path,
    manifest: &Manifest,
    profile: BuildProfile,
    diagnostics: &mut Vec<Value>,
) -> Result<Option<PreparedDylib>, CliError> {
    if profile != BuildProfile::Dev || !manifest.build.use_dylib(profile) {
        return Ok(None);
    }
    let sdk = &manifest.engine_path;
    if !sdk.join("crates/engine_dylib/Cargo.toml").is_file() {
        return Ok(None);
    }
    let resolution = resolve_dylib_target_dir(project_root, sdk);
    let dylib_target = resolution.path().to_path_buf();
    fs::create_dir_all(&dylib_target).map_err(|e| CliError::io(&dylib_target, e))?;

    // Serialize concurrent `engine_dylib` pre-builds into the shared cache dir.
    let lock_path = dylib_target.join(".engine-dylib.lock");
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|e| CliError::io(&lock_path, e))?;
    fs2::FileExt::lock_exclusive(&lock).map_err(|e| CliError::io(&lock_path, e))?;

    let features = engine_dylib_features(manifest)?;
    let mut command = Command::new("cargo");
    command
        .arg(super::prerequisites::rust_selector())
        .args([
            "build",
            "--locked",
            "--profile",
            profile.name(),
            "-p",
            "engine_dylib",
            "--message-format=json",
        ])
        .current_dir(sdk)
        .envs(profile.environment());
    if !features.is_empty() {
        command.args(["--features", &features.join(",")]);
    }
    cargo::target_dir(&mut command, &dylib_target);
    command.env_remove("CARGO_BUILD_BUILD_DIR");
    manifest.build.apply(&mut command);
    cargo::apply_fast_linker(&mut command, sdk, CargoPhase::NativeBuild);
    cargo::apply_dev_codegen_backend(&mut command, profile, CargoPhase::NativeBuild);
    let artifacts = cargo::run_command(command, diagnostics, CargoPhase::NativeBuild)?;

    let mut search_dirs = Vec::new();
    let deps_dir = dylib_target.join("debug/deps");
    if deps_dir.is_dir() {
        search_dirs.push(deps_dir);
    }
    let debug_dir = dylib_target.join("debug");
    if debug_dir.is_dir() {
        search_dirs.push(debug_dir);
    }
    for dir in rustc_sysroot_lib_dirs() {
        if !search_dirs.iter().any(|seen| seen == dir) {
            search_dirs.push(dir.clone());
        }
    }
    Ok(Some(PreparedDylib {
        target_dir: dylib_target,
        search_dirs,
        library_path: artifacts.dylib,
    }))
}

/// Build the deduplicated list of dynamic library search directories for launching a
/// dynamically linked dev executable from `project_root`.
pub fn child_library_search_dirs(project_root: Option<&Path>, executable: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_if_dir = |candidate: PathBuf| {
        if candidate.is_dir() && !dirs.iter().any(|seen| seen == &candidate) {
            dirs.push(candidate);
        }
    };
    if let Some(parent) = executable.parent() {
        push_if_dir(parent.join("deps"));
        push_if_dir(parent.to_path_buf());
    }
    if let Some(root) = project_root {
        let project_target = target_directory(root);
        push_if_dir(project_target.join("debug/deps"));
        push_if_dir(project_target.join("debug"));
        let desktop_target = root.join(".engine/desktop-target");
        if let Some(triple) = host_triple() {
            push_if_dir(desktop_target.join(triple).join("debug/deps"));
            push_if_dir(desktop_target.join(triple).join("debug"));
        }
        if let Ok((_, manifest)) = super::manifest(root) {
            let dylib_dir = resolve_dylib_target_dir(root, &manifest.engine_path);
            push_if_dir(dylib_dir.path().join("debug/deps"));
            push_if_dir(dylib_dir.path().join("debug"));

            let shared_native = cargo::resolve_build_dir_for_phase(root, CargoPhase::NativeBuild);
            push_if_dir(shared_native.path().join("debug/deps"));

            let shared_desktop = cargo::resolve_desktop_build_dir(root, &manifest.engine_path);
            if let Some(triple) = host_triple() {
                push_if_dir(shared_desktop.path().join(triple).join("debug/deps"));
            }
            push_if_dir(shared_desktop.path().join("debug/deps"));
        }
    }
    for sysroot_dir in rustc_sysroot_lib_dirs() {
        push_if_dir(sysroot_dir.clone());
    }
    dirs
}

/// Infer a project root when given an executable under `<root>/.engine/...`.
fn infer_project_root_from_executable(executable: &Path) -> Option<PathBuf> {
    for ancestor in executable.ancestors() {
        if ancestor.file_name() == Some(OsStr::new(".engine"))
            && let Some(project) = ancestor.parent()
            && super::has_manifest(project)
        {
            return Some(project.to_path_buf());
        }
    }
    None
}

/// Inject the dynamic library search path (`DYLD_LIBRARY_PATH` / `LD_LIBRARY_PATH` / `PATH`)
/// onto `command` when dynamic linking is enabled for `project_root`.
///
/// Leaves `command` completely untouched when dynamic linking is disabled.
pub fn apply_child_library_path(command: &mut Command, project_root: &Path, executable: &Path) {
    if !is_dylib_enabled_for_project(project_root) {
        return;
    }
    let dirs = child_library_search_dirs(Some(project_root), executable);
    apply_library_dirs_to_command(command, &dirs);
}

/// Variant of [`apply_child_library_path`] for spawn sites that only hold the executable path.
/// Infers the project root from `<root>/.engine/...` when possible.
pub fn apply_executable_library_path(command: &mut Command, executable: &Path) {
    let inferred = infer_project_root_from_executable(executable);
    let enabled = match inferred.as_deref() {
        Some(root) => is_dylib_enabled_for_project(root),
        None => super::settings::dylib_override(std::env::var_os(DYLIB_OVERRIDE).as_deref())
            .ok()
            .flatten()
            .unwrap_or(false),
    };
    if !enabled {
        return;
    }
    let dirs = child_library_search_dirs(inferred.as_deref(), executable);
    apply_library_dirs_to_command(command, &dirs);
}

/// Apply an explicit list of dynamic library search directories to `command` using the
/// platform loader environment variable.
pub fn apply_library_dirs_to_command(command: &mut Command, dirs: &[PathBuf]) {
    if dirs.is_empty() {
        return;
    }
    let var = library_path_env_var();
    let existing = std::env::var_os(var);
    let merged = prepend_library_search_paths(existing.as_deref(), dirs);
    command.env(var, merged);
}

/// Build the `target.<triple>.rustflags=[...]` Cargo `--config` payload combining optional
/// Linux fast-linker flags and opt-in `dev` dynamic-linking flags (`-C prefer-dynamic` +
/// Unix `-Wl,-rpath,<dir>` entries).
pub fn dev_rustflags_config_arg(
    host_triple: &str,
    fast_linker: Option<&str>,
    dylib_active: bool,
    rpath_dirs: &[PathBuf],
    custom_linker_configured: bool,
) -> Option<String> {
    if host_triple.is_empty() || custom_linker_configured {
        return None;
    }
    let mut flags: Vec<String> = Vec::new();
    if let Some(linker) = fast_linker.filter(|l| matches!(*l, "mold" | "lld")) {
        flags.push("-C".into());
        flags.push(format!("link-arg=-fuse-ld={linker}"));
    }
    if dylib_active {
        flags.push("-C".into());
        flags.push("prefer-dynamic".into());
        #[cfg(unix)]
        for dir in rpath_dirs {
            if !dir.as_os_str().is_empty() {
                flags.push("-C".into());
                flags.push(format!("link-arg=-Wl,-rpath,{}", dir.to_string_lossy()));
            }
        }
        #[cfg(not(unix))]
        let _ = rpath_dirs;
    }
    if flags.is_empty() {
        return None;
    }
    let encoded: Vec<String> = flags
        .into_iter()
        .map(|flag| toml::Value::String(flag).to_string())
        .collect();
    Some(format!(
        "target.{host_triple}.rustflags=[{}]",
        encoded.join(",")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_path_env_var_matches_each_os_convention() {
        assert_eq!(library_path_env_var_for_os("macos"), "DYLD_LIBRARY_PATH");
        assert_eq!(library_path_env_var_for_os("linux"), "LD_LIBRARY_PATH");
        assert_eq!(library_path_env_var_for_os("freebsd"), "LD_LIBRARY_PATH");
        assert_eq!(library_path_env_var_for_os("windows"), "PATH");
    }

    #[test]
    fn prepend_library_search_paths_deduplicates_and_preserves_order() {
        let dir_a = PathBuf::from("/sdk/.engine-cache/build-dylib/debug/deps");
        let dir_b = PathBuf::from("/rustlib/lib");
        let dir_c = PathBuf::from("/existing/lib");
        let existing = std::env::join_paths([&dir_b, &dir_c]).unwrap();
        let merged = prepend_library_search_paths(
            Some(existing.as_os_str()),
            &[dir_a.clone(), dir_b.clone(), dir_a.clone()],
        );
        let parsed: Vec<PathBuf> = std::env::split_paths(&merged).collect();
        assert_eq!(parsed, vec![dir_a, dir_b, dir_c]);
    }

    #[test]
    fn apply_library_dirs_to_command_sets_platform_loader_variable() {
        let mut command = Command::new("engine_project");
        let dir = PathBuf::from("/tmp/example-dylib-deps");
        apply_library_dirs_to_command(&mut command, std::slice::from_ref(&dir));
        let expected_var = library_path_env_var();
        let entry = command
            .get_envs()
            .find(|(key, _)| *key == expected_var)
            .expect("loader path env var must be set");
        let paths: Vec<PathBuf> = std::env::split_paths(entry.1.unwrap()).collect();
        assert_eq!(paths.first(), Some(&dir));
    }

    #[test]
    fn dev_rustflags_combines_fast_linker_and_dylib_and_respects_custom_flags() {
        let rpath = PathBuf::from("/sdk/dylib/debug/deps");
        let combined = dev_rustflags_config_arg(
            "x86_64-unknown-linux-gnu",
            Some("mold"),
            true,
            std::slice::from_ref(&rpath),
            false,
        )
        .unwrap();
        assert!(combined.starts_with("target.x86_64-unknown-linux-gnu.rustflags=["));
        assert!(combined.contains("link-arg=-fuse-ld=mold"));
        assert!(combined.contains("prefer-dynamic"));
        #[cfg(unix)]
        assert!(combined.contains("link-arg=-Wl,-rpath,/sdk/dylib/debug/deps"));

        // Never overrides custom user RUSTFLAGS / linker configs.
        assert!(
            dev_rustflags_config_arg(
                "aarch64-apple-darwin",
                None,
                true,
                std::slice::from_ref(&rpath),
                true,
            )
            .is_none()
        );

        // Static mode without a fast linker emits no rustflags override.
        assert!(
            dev_rustflags_config_arg("aarch64-apple-darwin", None, false, &[], false).is_none()
        );
    }

    #[test]
    fn resolve_dylib_target_dir_uses_shared_sdk_cache_when_writable() {
        let tmp = tempfile::tempdir().unwrap();
        let sdk = tmp.path().join("sdk");
        let project = tmp.path().join("game");
        fs::create_dir_all(&sdk).unwrap();
        fs::create_dir_all(&project).unwrap();
        let res = resolve_dylib_target_dir(&project, &sdk);
        if !cargo::is_isolated_build_dir_requested() {
            assert_eq!(
                res,
                BuildDirResolution::SharedSdk(
                    fs::canonicalize(sdk.join(".engine-cache/build-dylib")).unwrap()
                )
            );
        }
    }

    #[test]
    fn engine_dylib_features_match_project_physics_selection() {
        let tmp = tempfile::tempdir().unwrap();
        let sdk = tmp.path();
        fs::create_dir_all(sdk.join("crates/engine_dylib")).unwrap();
        fs::write(
            sdk.join("crates/engine_dylib/Cargo.toml"),
            "[package]\nname='engine_dylib'\nversion='0.1.0'\n[features]\nphysics3d=[]\nphysics2d=[]\ntext-shaping=[]\n",
        )
        .unwrap();
        let mut manifest = Manifest {
            format_version: 1,
            name: "test".into(),
            runtime: Default::default(),
            entry_scene: "scene.json".into(),
            game_crate: "game".into(),
            engine_path: sdk.to_path_buf(),
            engine_git: None,
            tests: vec![],
            build: crate::BuildSettings {
                jobs: None,
                physics2d: false,
                physics3d: true,
                dylib: true,
            },
            limits: Default::default(),
        };
        assert_eq!(
            engine_dylib_features(&manifest).unwrap(),
            vec!["physics3d", "text-shaping"]
        );
        manifest.build.physics2d = true;
        manifest.build.physics3d = false;
        assert_eq!(
            engine_dylib_features(&manifest).unwrap(),
            vec!["physics2d", "text-shaping"]
        );
    }
}
