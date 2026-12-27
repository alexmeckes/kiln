//! Cargo execution, bounded diagnostic parsing and reported artifact selection.

use super::{
    BuildProfile,
    output::{CaptureBuffer, CaptureMetadata, CapturedOutput},
    progress::{PhaseProgress, emit},
    target_directory,
};
use crate::CliError;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{ChildStderr, Command as Process, Stdio},
    thread::JoinHandle,
};

pub const ISOLATED_BUILD_DIR_ENV: &str = "ENGINE_ISOLATED_BUILD_DIR";
pub const DISABLE_FAST_LINKER_ENV: &str = "ENGINE_DISABLE_FAST_LINKER";
pub const CODEGEN_BACKEND_ENV: &str = "ENGINE_CODEGEN_BACKEND";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildDirResolution {
    SharedSdk(PathBuf),
    ProjectPrivate(PathBuf),
}

impl BuildDirResolution {
    pub fn path(&self) -> &Path {
        match self {
            Self::SharedSdk(path) | Self::ProjectPrivate(path) => path,
        }
    }
}

pub(crate) fn is_isolated_build_dir_requested() -> bool {
    env_flag_enabled(std::env::var_os(ISOLATED_BUILD_DIR_ENV).as_deref())
}

pub(crate) fn ensure_writable_cache_dir(dir: &Path) -> Option<PathBuf> {
    ensure_writable_dir(dir)
}

/// Resolve the platform-native OS cache directory root for Kiln build caches
/// (`~/Library/Caches/kiln/build-cache` on macOS, `$XDG_CACHE_HOME/kiln/build-cache`
/// or `~/.cache/kiln/build-cache` on Linux, `%LOCALAPPDATA%/kiln/build-cache` on Windows).
pub fn resolve_os_cache_root() -> Option<PathBuf> {
    let xdg = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    os_cache_root_from(xdg.as_deref(), home.as_deref(), local_app_data.as_deref())
}

pub(crate) fn resolve_os_cache_subdir(canonical_sdk: &Path, suffix: &str) -> Option<PathBuf> {
    let cache_root = resolve_os_cache_root()?;
    let mut os_dir = os_cache_build_dir(canonical_sdk, &cache_root);
    let name = os_dir
        .file_name()
        .map(|n| format!("{}-{suffix}", n.to_string_lossy()))
        .unwrap_or_else(|| suffix.to_owned());
    os_dir.set_file_name(name);
    ensure_writable_dir(&os_dir)
}

fn env_flag_enabled(value: Option<&std::ffi::OsStr>) -> bool {
    let Some(raw) = value.and_then(|v| v.to_str()) else {
        return false;
    };
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && !trimmed.eq_ignore_ascii_case("0")
        && !trimmed.eq_ignore_ascii_case("false")
        && !trimmed.eq_ignore_ascii_case("no")
        && !trimmed.eq_ignore_ascii_case("off")
}

fn is_symlink_or_non_dir(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => meta.file_type().is_symlink() || !meta.is_dir(),
        Err(_) => false,
    }
}

fn ensure_writable_dir(dir: &Path) -> Option<PathBuf> {
    // Reject symlinks on the directory itself or its immediate `.engine-cache` parent.
    if is_symlink_or_non_dir(dir) {
        return None;
    }
    if let Some(parent) = dir.parent()
        && is_symlink_or_non_dir(parent)
    {
        return None;
    }
    if fs::create_dir_all(dir).is_err() {
        return None;
    }
    if is_symlink_or_non_dir(dir) {
        return None;
    }
    let probe = dir.join(".kiln-cache-dir");
    if fs::symlink_metadata(&probe).is_ok_and(|m| m.file_type().is_symlink()) {
        return None;
    }
    let writable = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&probe)
        .is_ok();
    if !writable {
        return None;
    }
    fs::canonicalize(dir).ok()
}

fn os_cache_root_from(
    xdg_cache_home: Option<&Path>,
    home: Option<&Path>,
    local_app_data: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(xdg) = xdg_cache_home.filter(|p| !p.as_os_str().is_empty() && p.is_absolute()) {
        return Some(xdg.join("kiln/build-cache"));
    }
    #[cfg(target_os = "macos")]
    {
        let _ = local_app_data;
        home.filter(|p| !p.as_os_str().is_empty())
            .map(|h| h.join("Library/Caches/kiln/build-cache"))
    }
    #[cfg(target_os = "windows")]
    {
        local_app_data
            .filter(|p| !p.as_os_str().is_empty())
            .map(|d| d.join("kiln").join("build-cache"))
            .or_else(|| {
                home.filter(|p| !p.as_os_str().is_empty())
                    .map(|h| h.join(".cache").join("kiln").join("build-cache"))
            })
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = local_app_data;
        home.filter(|p| !p.as_os_str().is_empty())
            .map(|h| h.join(".cache/kiln/build-cache"))
    }
}

fn os_cache_build_dir(canonical_sdk: &Path, cache_root: &Path) -> PathBuf {
    let sdk_hash = crate::store::digest(canonical_sdk.to_string_lossy().as_bytes());
    cache_root.join(&sdk_hash[..16])
}

/// Resolve the Cargo `build.build-dir` for `root` and a given `phase`.
///
/// Final project binaries always stay under `<root>/.engine/target` (`--target-dir`).
/// Intermediate crates (`deps/`, `build/`, `.fingerprint/`) share an SDK-scoped cache
/// (`<sdk>/.engine-cache/build` for native phases, `<sdk>/.engine-cache/build-wasm` for
/// `WasmBuild`, or OS cache dirs keyed by SDK hash) so multiple games reuse compiled
/// engine/third-party crates AND host + Wasm builds run concurrently without blocking
/// on the same `.cargo-lock`. Set `ENGINE_ISOLATED_BUILD_DIR=1` to opt out.
pub fn resolve_build_dir_for_phase(root: &Path, phase: CargoPhase) -> BuildDirResolution {
    let donor_seed = std::env::var_os(super::cache_seed::SOURCE_VARIABLE).is_some();
    let isolated =
        env_flag_enabled(std::env::var_os(ISOLATED_BUILD_DIR_ENV).as_deref()) || donor_seed;
    let is_wasm = matches!(phase, CargoPhase::WasmBuild);
    if isolated || !super::has_manifest(root) {
        let base = target_directory(root);
        // Donor cache seeding writes both host and wasm32 slices under `.engine/target`;
        // otherwise isolated Wasm builds get a sibling subdir inside `.engine/target` so
        // concurrent native + Wasm builds never block on one `.cargo-lock` and project
        // cleanup (`rm -rf .engine/target`) still removes both.
        if is_wasm && !donor_seed && super::has_manifest(root) {
            return BuildDirResolution::ProjectPrivate(base.join("wasm-build"));
        }
        return BuildDirResolution::ProjectPrivate(base);
    }
    let sdk = super::manifest(root)
        .ok()
        .map(|(_, m)| m.engine_path)
        .filter(|p| !p.as_os_str().is_empty());
    let xdg = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let os_cache = os_cache_root_from(xdg.as_deref(), home.as_deref(), local_app_data.as_deref());
    resolve_build_dir_for_phase_with(root, sdk.as_deref(), isolated, os_cache.as_deref(), phase)
}

fn resolve_build_dir_for_phase_with(
    root: &Path,
    sdk: Option<&Path>,
    isolated: bool,
    os_cache_root: Option<&Path>,
    phase: CargoPhase,
) -> BuildDirResolution {
    let is_wasm = matches!(phase, CargoPhase::WasmBuild);
    let private = if is_wasm {
        target_directory(root).join("wasm-build")
    } else {
        target_directory(root)
    };
    if isolated {
        return BuildDirResolution::ProjectPrivate(private);
    }
    let Some(sdk) = sdk.filter(|p| !p.as_os_str().is_empty()) else {
        return BuildDirResolution::ProjectPrivate(private);
    };
    let Ok(canonical_sdk) = fs::canonicalize(sdk) else {
        return BuildDirResolution::ProjectPrivate(private);
    };
    if let Ok(canonical_root) = fs::canonicalize(root)
        && canonical_sdk == canonical_root
    {
        return BuildDirResolution::ProjectPrivate(private);
    }
    let sdk_sub = if is_wasm {
        ".engine-cache/build-wasm"
    } else {
        ".engine-cache/build"
    };
    if let Some(dir) = ensure_writable_dir(&canonical_sdk.join(sdk_sub)) {
        return BuildDirResolution::SharedSdk(dir);
    }
    if let Some(cache_root) = os_cache_root {
        let mut os_dir = os_cache_build_dir(&canonical_sdk, cache_root);
        if is_wasm {
            let name = os_dir
                .file_name()
                .map(|n| format!("{}-wasm", n.to_string_lossy()))
                .unwrap_or_else(|| "wasm".to_owned());
            os_dir.set_file_name(name);
        }
        if let Some(dir) = ensure_writable_dir(&os_dir) {
            return BuildDirResolution::SharedSdk(dir);
        }
    }
    BuildDirResolution::ProjectPrivate(private)
}

#[cfg(test)]
fn resolve_build_dir_with(
    root: &Path,
    sdk: Option<&Path>,
    isolated: bool,
    os_cache_root: Option<&Path>,
) -> BuildDirResolution {
    resolve_build_dir_for_phase_with(root, sdk, isolated, os_cache_root, CargoPhase::NativeBuild)
}

/// Resolve the shared SDK-scoped Cargo `build.build-dir` for native desktop player
/// and shell builds (`<sdk>/.engine-cache/build-desktop`, falling back to OS cache
/// or `<project>/.engine/desktop-target`). Honors `ENGINE_ISOLATED_BUILD_DIR=1`.
pub fn resolve_desktop_build_dir(project: &Path, sdk: &Path) -> BuildDirResolution {
    let isolated = env_flag_enabled(std::env::var_os(ISOLATED_BUILD_DIR_ENV).as_deref());
    let xdg = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let os_cache = os_cache_root_from(xdg.as_deref(), home.as_deref(), local_app_data.as_deref());
    resolve_desktop_build_dir_with(project, sdk, isolated, os_cache.as_deref())
}

fn resolve_desktop_build_dir_with(
    project: &Path,
    sdk: &Path,
    isolated: bool,
    os_cache_root: Option<&Path>,
) -> BuildDirResolution {
    let private = project.join(".engine/desktop-target");
    if isolated || sdk.as_os_str().is_empty() {
        return BuildDirResolution::ProjectPrivate(private);
    }
    let Ok(canonical_sdk) = fs::canonicalize(sdk) else {
        return BuildDirResolution::ProjectPrivate(private);
    };
    if let Ok(canonical_project) = fs::canonicalize(project)
        && canonical_sdk == canonical_project
    {
        return BuildDirResolution::ProjectPrivate(private);
    }
    if let Some(dir) = ensure_writable_dir(&canonical_sdk.join(".engine-cache/build-desktop")) {
        return BuildDirResolution::SharedSdk(dir);
    }
    if let Some(cache_root) = os_cache_root {
        let mut os_dir = os_cache_build_dir(&canonical_sdk, cache_root);
        let name = os_dir
            .file_name()
            .map(|n| format!("{}-desktop", n.to_string_lossy()))
            .unwrap_or_else(|| "desktop".to_owned());
        os_dir.set_file_name(name);
        if let Some(dir) = ensure_writable_dir(&os_dir) {
            return BuildDirResolution::SharedSdk(dir);
        }
    }
    BuildDirResolution::ProjectPrivate(private)
}

/// Configure `--target-dir` (keeping final executables in `target`) and a shared
/// SDK-scoped `build.build-dir` (`<sdk>/.engine-cache/build-desktop`) so desktop
/// player and shell builds reuse compiled `wgpu`/`engine_render`/`engine_desktop`
/// crates across games.
pub fn desktop_target_dir(command: &mut Process, project: &Path, sdk: &Path, target: &Path) {
    target_dir(command, target);
    let resolution = resolve_desktop_build_dir(project, sdk);
    if let BuildDirResolution::SharedSdk(shared) = &resolution {
        let arg = format!(
            "build.build-dir={}",
            toml::Value::String(shared.to_string_lossy().into_owned())
        );
        command.args(["--config", &arg]);
    }
    command
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .env_remove(ISOLATED_BUILD_DIR_ENV)
        .env_remove(DISABLE_FAST_LINKER_ENV)
        .env_remove(super::settings::DYLIB_OVERRIDE);
}

/// Resolve the shared SDK-scoped Cargo `build.build-dir` for Android/iOS mobile
/// player builds (`<sdk>/.engine-cache/build-mobile`, falling back to OS cache
/// or `<project>/.engine/desktop-target`). Honors `ENGINE_ISOLATED_BUILD_DIR=1`.
pub fn resolve_mobile_build_dir(project: &Path, sdk: &Path) -> BuildDirResolution {
    let isolated = env_flag_enabled(std::env::var_os(ISOLATED_BUILD_DIR_ENV).as_deref());
    let os_cache = resolve_os_cache_root();
    resolve_mobile_build_dir_with(project, sdk, isolated, os_cache.as_deref())
}

fn resolve_mobile_build_dir_with(
    project: &Path,
    sdk: &Path,
    isolated: bool,
    os_cache_root: Option<&Path>,
) -> BuildDirResolution {
    let private = project.join(".engine/desktop-target");
    if isolated || sdk.as_os_str().is_empty() {
        return BuildDirResolution::ProjectPrivate(private);
    }
    let Ok(canonical_sdk) = fs::canonicalize(sdk) else {
        return BuildDirResolution::ProjectPrivate(private);
    };
    if let Ok(canonical_project) = fs::canonicalize(project)
        && canonical_sdk == canonical_project
    {
        return BuildDirResolution::ProjectPrivate(private);
    }
    if let Some(dir) = ensure_writable_dir(&canonical_sdk.join(".engine-cache/build-mobile")) {
        return BuildDirResolution::SharedSdk(dir);
    }
    if let Some(cache_root) = os_cache_root {
        let mut os_dir = os_cache_build_dir(&canonical_sdk, cache_root);
        let name = os_dir
            .file_name()
            .map(|n| format!("{}-mobile", n.to_string_lossy()))
            .unwrap_or_else(|| "mobile".to_owned());
        os_dir.set_file_name(name);
        if let Some(dir) = ensure_writable_dir(&os_dir) {
            return BuildDirResolution::SharedSdk(dir);
        }
    }
    BuildDirResolution::ProjectPrivate(private)
}

/// Configure `--target-dir` (keeping final mobile libraries/binaries in `target`)
/// and a shared SDK-scoped `build.build-dir` (`<sdk>/.engine-cache/build-mobile`)
/// so Android/iOS builds reuse compiled `wgpu`/`engine_render`/engine crates across games.
pub fn mobile_target_dir(command: &mut Process, project: &Path, sdk: &Path, target: &Path) {
    target_dir(command, target);
    let resolution = resolve_mobile_build_dir(project, sdk);
    if let BuildDirResolution::SharedSdk(shared) = &resolution {
        let arg = format!(
            "build.build-dir={}",
            toml::Value::String(shared.to_string_lossy().into_owned())
        );
        command.args(["--config", &arg]);
    }
    command
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .env_remove(ISOLATED_BUILD_DIR_ENV)
        .env_remove(DISABLE_FAST_LINKER_ENV)
        .env_remove(super::settings::DYLIB_OVERRIDE);
}

/// Split total execution jobs across concurrent Wasm and Native Cargo builds
/// without oversubscribing host cores.
pub fn split_parallel_jobs(total: u16) -> (u16, u16) {
    let clamped = total.clamp(1, 64);
    let wasm = (clamped / 2).max(1);
    let native = clamped.saturating_sub(wasm).max(1);
    (wasm, native)
}

fn build_dir_config_arg(resolution: &BuildDirResolution, root: &Path) -> String {
    let raw = match resolution {
        BuildDirResolution::SharedSdk(path) => path.to_string_lossy().into_owned(),
        BuildDirResolution::ProjectPrivate(path) => {
            if let Ok(rel) = path.strip_prefix(root) {
                rel.to_string_lossy().replace('\\', "/")
            } else {
                ".engine/target".to_owned()
            }
        }
    };
    format!("build.build-dir={}", toml::Value::String(raw))
}

fn cargo_config_has_custom_linker(root: &Path) -> bool {
    let mut locations: Vec<PathBuf> = root.ancestors().map(|dir| dir.join(".cargo")).collect();
    if let Some(home) = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))
    {
        locations.push(home);
    }
    for dir in locations {
        for name in ["config", "config.toml"] {
            let file = dir.join(name);
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            if text.contains("rustflags") || text.contains("linker") {
                return true;
            }
        }
    }
    false
}

fn env_has_custom_linker<I, K, V>(vars: I) -> bool
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
{
    vars.into_iter().any(|(k, _)| {
        let key = k.as_ref();
        key == "RUSTFLAGS"
            || key == "CARGO_ENCODED_RUSTFLAGS"
            || (key.starts_with("CARGO_TARGET_")
                && (key.ends_with("_RUSTFLAGS") || key.ends_with("_LINKER")))
    })
}

#[cfg(test)]
fn fast_linker_config_arg(
    host_triple: &str,
    linker_name: &str,
    phase: CargoPhase,
    disabled: bool,
    custom_linker_configured: bool,
) -> Option<String> {
    if disabled || custom_linker_configured || matches!(phase, CargoPhase::WasmBuild) {
        return None;
    }
    if host_triple.is_empty() || !matches!(linker_name, "mold" | "lld") {
        return None;
    }
    Some(format!(
        "target.{host_triple}.rustflags=[\"-C\",\"link-arg=-fuse-ld={linker_name}\"]"
    ))
}

#[cfg(target_os = "linux")]
fn linux_host_triple() -> Option<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Some("x86_64-unknown-linux-gnu"),
        "aarch64" => Some("aarch64-unknown-linux-gnu"),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn detect_linux_fast_linker() -> Option<&'static str> {
    static DETECTED: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *DETECTED.get_or_init(|| {
        for (binary, flag) in [("mold", "mold"), ("ld.lld", "lld"), ("lld", "lld")] {
            let on_path = std::env::var_os("PATH").is_some_and(|paths| {
                std::env::split_paths(&paths).any(|dir| dir.join(binary).is_file())
            });
            if !on_path {
                continue;
            }
            let supported = Process::new("cc")
                .args([&format!("-fuse-ld={flag}"), "-Wl,--version"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success());
            if supported {
                return Some(flag);
            }
        }
        None
    })
}

pub fn apply_fast_linker(command: &mut Process, root: &Path, phase: CargoPhase) {
    apply_linker_and_dylib_flags(command, root, BuildProfile::Release, phase, false, &[]);
}

/// Apply optional Linux fast-linker flags and/or opt-in `dev` dynamic-linking
/// rustflags (`-C prefer-dynamic` + Unix `-Wl,-rpath,<dir>`) in a single
/// `target.<host>.rustflags` Cargo config argument so neither overrides the other.
/// Never overrides user-configured `RUSTFLAGS` or `.cargo/config.toml` linker settings.
pub fn apply_linker_and_dylib_flags(
    command: &mut Process,
    root: &Path,
    profile: BuildProfile,
    phase: CargoPhase,
    dylib_active: bool,
    rpath_dirs: &[PathBuf],
) {
    if matches!(phase, CargoPhase::WasmBuild) {
        return;
    }
    let dylib_active = dylib_active && profile == BuildProfile::Dev;
    #[cfg(target_os = "linux")]
    let fast_linker = if env_flag_enabled(std::env::var_os(DISABLE_FAST_LINKER_ENV).as_deref()) {
        None
    } else {
        detect_linux_fast_linker()
    };
    #[cfg(not(target_os = "linux"))]
    let fast_linker: Option<&'static str> = None;

    if fast_linker.is_none() && !dylib_active {
        return;
    }
    let custom = env_has_custom_linker(std::env::vars()) || cargo_config_has_custom_linker(root);
    #[cfg(target_os = "linux")]
    let triple = linux_host_triple().or_else(super::dylib::host_triple);
    #[cfg(not(target_os = "linux"))]
    let triple = super::dylib::host_triple();

    if let Some(triple) = triple
        && let Some(cfg) = super::dylib::dev_rustflags_config_arg(
            triple,
            fast_linker,
            dylib_active,
            rpath_dirs,
            custom,
        )
    {
        command.args(["--config", &cfg]);
    }
}

fn detect_cranelift_backend() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let Ok(output) = Process::new("rustc")
            .args([super::prerequisites::rust_selector(), "--print", "sysroot"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        else {
            return false;
        };
        if !output.status.success() {
            return false;
        }
        let sysroot = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
        let rustlib = sysroot.join("lib/rustlib");
        let Ok(entries) = fs::read_dir(&rustlib) else {
            return false;
        };
        for entry in entries.flatten() {
            let backends = entry.path().join("codegen-backends");
            let Ok(files) = fs::read_dir(&backends) else {
                continue;
            };
            for file in files.flatten() {
                if file
                    .file_name()
                    .to_string_lossy()
                    .contains("rustc_codegen_cranelift")
                {
                    return true;
                }
            }
        }
        false
    })
}

fn dev_codegen_backend_args(
    requested: Option<&std::ffi::OsStr>,
    profile: BuildProfile,
    phase: CargoPhase,
    cranelift_available: bool,
) -> Option<[&'static str; 4]> {
    if profile != BuildProfile::Dev
        || matches!(phase, CargoPhase::WasmBuild)
        || !cranelift_available
    {
        return None;
    }
    let value = requested?.to_str()?.trim();
    if value.eq_ignore_ascii_case("cranelift") {
        Some([
            "-Z",
            "codegen-backend",
            "--config",
            "profile.dev.codegen-backend=\"cranelift\"",
        ])
    } else {
        None
    }
}

/// Opt-in fast dev codegen backend via `ENGINE_CODEGEN_BACKEND=cranelift` when
/// the pinned toolchain ships the Cranelift codegen backend. Strictly dev-only
/// and native-only: never alters release builds, Wasm builds, or build identity.
pub fn apply_dev_codegen_backend(command: &mut Process, profile: BuildProfile, phase: CargoPhase) {
    let requested = std::env::var_os(CODEGEN_BACKEND_ENV);
    let wants_cranelift = requested
        .as_deref()
        .and_then(|v| v.to_str())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("cranelift"));
    if wants_cranelift
        && profile == BuildProfile::Dev
        && !matches!(phase, CargoPhase::WasmBuild)
        && let Some(args) = dev_codegen_backend_args(
            requested.as_deref(),
            profile,
            phase,
            detect_cranelift_backend(),
        )
    {
        command.args(args);
    }
    command.env_remove(CODEGEN_BACKEND_ENV);
}

const CAPTURE_BYTES: usize = 128 * 1024;
const MAX_LINE_BYTES: usize = 256 * 1024;
const MAX_DIAGNOSTICS: usize = 512;
const MAX_DIAGNOSTIC_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CargoPhase {
    NativeBuild,
    WasmBuild,
    DesktopBuild,
    RustTests,
}

impl CargoPhase {
    fn name(self) -> &'static str {
        match self {
            Self::NativeBuild => "native_build",
            Self::WasmBuild => "wasm_build",
            Self::DesktopBuild => "desktop_build",
            Self::RustTests => "rust_tests",
        }
    }

    fn failure(self) -> (&'static str, &'static str) {
        match self {
            Self::NativeBuild | Self::WasmBuild | Self::DesktopBuild => {
                ("build_failed", "Cargo rejected the application build")
            }
            Self::RustTests => ("test_failed", "Cargo could not complete the Rust tests"),
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct CargoMessageStats {
    pub fresh_artifacts: u64,
    pub compiled_artifacts: u64,
    pub oversized_lines: u64,
    pub invalid_utf8_lines: u64,
    pub malformed_json_lines: u64,
    pub compiler_diagnostics_seen: u64,
    pub compiler_diagnostics_dropped: u64,
    pub retained_diagnostic_bytes: usize,
}

#[derive(Debug, Default, Serialize)]
pub struct CargoReport {
    pub stdout: CapturedOutput,
    pub stderr: CapturedOutput,
    pub messages: CargoMessageStats,
    /// Libtest failure headers and panic introductions survive huge assertion diffs.
    pub test_failures: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct CargoSummary<'a> {
    pub stdout: CaptureMetadata<'a>,
    pub stderr: CaptureMetadata<'a>,
    pub messages: &'a CargoMessageStats,
}

impl CargoReport {
    /// Status and reload polling need accounting, not compiler progress text.
    pub fn summary(&self) -> CargoSummary<'_> {
        CargoSummary {
            stdout: self.stdout.metadata(),
            stderr: self.stderr.metadata(),
            messages: &self.messages,
        }
    }
}

#[derive(Debug, Default)]
pub struct CargoArtifacts {
    pub native: Option<PathBuf>,
    pub feedback_example: Option<PathBuf>,
    pub authoring_example: Option<PathBuf>,
    pub wasm: Option<PathBuf>,
    pub desktop: Option<PathBuf>,
    pub android: Option<PathBuf>,
    pub ios: Option<PathBuf>,
    pub dylib: Option<PathBuf>,
    pub report: CargoReport,
}

impl CargoArtifacts {
    /// Cargo's reported path is authoritative, including configured native
    /// targets. The caller still confines it to the project's private target.
    pub fn observe(&mut self, message: &Value) {
        if message["reason"] != "compiler-artifact" {
            return;
        }
        if message["fresh"] == true {
            self.report.messages.fresh_artifacts += 1;
        } else if message["fresh"] == false {
            self.report.messages.compiled_artifacts += 1;
        }
        match message["target"]["name"].as_str() {
            Some("engine_project") => {
                if let Some(path) = message["executable"].as_str() {
                    if message["target"]["kind"] == serde_json::json!(["example"]) {
                        self.feedback_example = Some(path.into());
                    } else {
                        self.native = Some(path.into());
                    }
                }
            }
            Some("engine_authoring")
                if message["target"]["kind"] == serde_json::json!(["example"]) =>
            {
                if let Some(path) = message["executable"].as_str() {
                    self.authoring_example = Some(path.into());
                }
            }
            Some("engine-game" | "engine-native") => {
                if let Some(path) = message["executable"].as_str() {
                    self.desktop = Some(path.into());
                }
            }
            Some("engine-ios") => {
                if let Some(path) = message["executable"].as_str() {
                    self.ios = Some(path.into());
                }
            }
            Some("engine_android") => {
                self.android = message["filenames"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(PathBuf::from)
                    .find(|path| path.extension().is_some_and(|extension| extension == "so"));
            }
            Some("engine_project_web") => {
                self.wasm = message["filenames"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(PathBuf::from)
                    .find(|path| {
                        path.extension()
                            .is_some_and(|extension| extension == "wasm")
                    });
            }
            Some("engine_dylib") => {
                self.dylib = message["filenames"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(PathBuf::from)
                    .find(|path| {
                        path.extension()
                            .is_some_and(|ext| matches!(ext.to_str(), Some("dylib" | "so" | "dll")))
                    });
            }
            _ => {}
        }
    }
}

/// Give a Cargo child its private target directory as an argument. Compiler
/// caches such as sccache key on every `CARGO_*` variable rustc inherits but
/// ignore output paths in arguments, so an environment variable would stop any
/// crate from sharing across projects. Only crates free of target paths share:
/// `docs/build-storage.md` records the two that remain.
pub fn target_dir(command: &mut Process, directory: &Path) {
    command
        .arg("--target-dir")
        .arg(directory)
        .env_remove("CARGO_TARGET_DIR");
}

#[cfg(test)]
pub fn project_target_dir(command: &mut Process, root: &Path) {
    project_target_dir_for_phase(command, root, CargoPhase::NativeBuild);
}

/// The pinned Cargo supports a separate build directory for fingerprints,
/// dependency libraries and incremental state. Project builds keep final
/// executables in `.engine/target` (`--target-dir`) while sharing intermediate
/// crates across games in a phase-specific SDK-scoped `build.build-dir` unless
/// opted out, so `CargoPhase::WasmBuild` and `CargoPhase::NativeBuild` can run
/// concurrently without serializing on one `.cargo-lock`.
pub fn project_target_dir_for_phase(command: &mut Process, root: &Path, phase: CargoPhase) {
    let resolution = resolve_build_dir_for_phase(root, phase);
    let build_dir_arg = build_dir_config_arg(&resolution, root);
    target_dir(command, &target_directory(root));
    command
        .current_dir(root)
        .args(["--config", &build_dir_arg])
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .env_remove(ISOLATED_BUILD_DIR_ENV)
        .env_remove(DISABLE_FAST_LINKER_ENV)
        .env_remove(super::settings::DYLIB_OVERRIDE);
}

/// Metadata can cache a rustc version probe even though it compiles nothing.
/// Keep that small file with project metadata so a retained publication can
/// serve feedback without creating or touching the private compiler target.
pub fn project_metadata(root: &Path) -> Process {
    let mut command = Process::new("cargo");
    command
        .arg(super::prerequisites::rust_selector())
        .args(["metadata", "--format-version", "1"])
        .args(["--config", r#"build.build-dir=".engine""#])
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .env_remove(super::cache_seed::SOURCE_VARIABLE)
        .env_remove(ISOLATED_BUILD_DIR_ENV)
        .env_remove(DISABLE_FAST_LINKER_ENV)
        .env_remove(super::settings::DYLIB_OVERRIDE)
        .current_dir(root);
    command
}

pub struct FactoryEnvironment<'a> {
    pub simulation: &'a str,
    pub authoring: &'a str,
    pub sources: Option<&'a super::identity::BuildInputs>,
}

impl<'a> FactoryEnvironment<'a> {
    pub fn native(inputs: &'a super::identity::BuildInputs) -> Self {
        Self {
            simulation: &inputs.identities.simulation,
            authoring: &inputs.identities.authoring,
            sources: Some(inputs),
        }
    }

    pub fn wasm(inputs: &'a super::identity::BuildInputs) -> Self {
        Self {
            simulation: &inputs.identities.simulation,
            authoring: &inputs.identities.simulation,
            sources: Some(inputs),
        }
    }
}

pub fn run_cargo(
    root: &Path,
    args: &[&str],
    bindings: FactoryEnvironment<'_>,
    diagnostics: &mut Vec<Value>,
    profile: BuildProfile,
    phase: CargoPhase,
) -> Result<CargoArtifacts, CliError> {
    run_cargo_with_jobs(root, args, bindings, diagnostics, profile, phase, None)
}

pub fn run_cargo_with_jobs(
    root: &Path,
    args: &[&str],
    bindings: FactoryEnvironment<'_>,
    diagnostics: &mut Vec<Value>,
    profile: BuildProfile,
    phase: CargoPhase,
    jobs_override: Option<u16>,
) -> Result<CargoArtifacts, CliError> {
    let settings = super::BuildSettings::for_project(root)?;
    let has_project_manifest = super::has_manifest(root);
    let project_manifest = if has_project_manifest {
        Some(super::manifest(root)?.1)
    } else {
        None
    };
    let dylib_active = profile == BuildProfile::Dev
        && matches!(phase, CargoPhase::NativeBuild | CargoPhase::RustTests)
        && settings.use_dylib(profile);
    let prepared_dylib = if dylib_active && let Some(manifest) = project_manifest.as_ref() {
        super::dylib::ensure_engine_dylib(root, manifest, profile, diagnostics)?
    } else {
        None
    };
    let mut rpath_dirs: Vec<PathBuf> = Vec::new();
    if dylib_active {
        if let Some(prepared) = &prepared_dylib {
            rpath_dirs.extend(prepared.search_dirs.iter().cloned());
        } else {
            rpath_dirs.extend(super::dylib::rustc_sysroot_lib_dirs().iter().cloned());
        }
        let shared = resolve_build_dir_for_phase(root, phase);
        let shared_deps = shared.path().join("debug/deps");
        if !rpath_dirs.iter().any(|seen| seen == &shared_deps) {
            rpath_dirs.push(shared_deps);
        }
    }

    let mut command = Process::new("cargo");
    command
        .arg(crate::prerequisites::rust_selector())
        .args(args)
        .args(["--profile", profile.name()]);
    project_target_dir_for_phase(&mut command, root, phase);
    command
        .arg("--message-format=json")
        .env("ENGINE_PROJECT_BUILD_ID", bindings.simulation)
        .env("ENGINE_PROJECT_AUTHORING_ID", bindings.authoring)
        .envs(profile.environment());
    settings.apply(&mut command);
    if let Some(jobs) = jobs_override {
        let clamped = jobs.clamp(1, 64);
        command.args(["--config", &format!("build.jobs={clamped}")]);
    }
    apply_linker_and_dylib_flags(
        &mut command,
        root,
        profile,
        phase,
        dylib_active,
        &rpath_dirs,
    );
    if dylib_active && matches!(phase, CargoPhase::RustTests) {
        super::dylib::apply_library_dirs_to_command(&mut command, &rpath_dirs);
    }
    apply_dev_codegen_backend(&mut command, profile, phase);
    use super::cli_source_stamp::{CLI, RENDERER};
    let wasm = matches!(phase, CargoPhase::WasmBuild);
    let cli_stamp = bindings
        .sources
        .filter(|_| !wasm)
        .and_then(|inputs| CLI.for_inputs(inputs));
    CLI.configure(&mut command, root, profile, cli_stamp.as_deref(), None)?;
    let renderer_stamp = bindings
        .sources
        .and_then(|inputs| RENDERER.for_inputs(inputs));
    RENDERER.configure(
        &mut command,
        root,
        profile,
        renderer_stamp.as_deref(),
        wasm.then_some("wasm32-unknown-unknown"),
    )?;
    if let Some(manifest) = project_manifest.as_ref()
        && matches!(
            phase,
            CargoPhase::NativeBuild | CargoPhase::WasmBuild | CargoPhase::RustTests
        )
    {
        super::physics_selection::build_features(manifest, phase, &mut command)?;
    }
    run_command(command, diagnostics, phase)
}

pub fn run_command(
    command: Process,
    diagnostics: &mut Vec<Value>,
    phase: CargoPhase,
) -> Result<CargoArtifacts, CliError> {
    run_command_with_reader(command, diagnostics, phase, |stderr| {
        std::thread::Builder::new()
            .name("cargo-stderr".into())
            .spawn(move || capture_stream(stderr))
    })
}

fn run_command_with_reader(
    mut command: Process,
    diagnostics: &mut Vec<Value>,
    phase: CargoPhase,
    start_stderr: impl FnOnce(ChildStderr) -> std::io::Result<JoinHandle<CapturedOutput>>,
) -> Result<CargoArtifacts, CliError> {
    let _progress = PhaseProgress::start(phase.name());
    // Orchestration hints must not become undeclared option_env!/build-script
    // inputs to otherwise identical compiled factories.
    command
        .env_remove(super::cache_seed::SOURCE_VARIABLE)
        .env_remove(ISOLATED_BUILD_DIR_ENV)
        .env_remove(DISABLE_FAST_LINKER_ENV)
        .env_remove(super::settings::DYLIB_OVERRIDE);
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            let mut error = super::prerequisites::start_error("cargo_start", &command, error);
            error.details["phase"] = json!(phase);
            error
        })?;
    let stderr = child.stderr.take().expect("Cargo stderr was piped");
    let stderr_thread = start_stderr(stderr).map_err(|error| {
        // Child::drop does not reap. Reader startup can fail after the compiler
        // was launched, so close its pipes and finish ownership on this branch.
        drop(child.stdout.take());
        let _ = child.kill();
        let cleanup_error = child.wait().err().map(|error| error.to_string());
        CliError::new(
            "cargo_output",
            "Could not start Cargo stderr reader",
            json!({
                "phase": phase,
                "stage": "stderr_reader_start",
                "pid": child.id(),
                "error": error.to_string(),
                "cleanup_error": cleanup_error
            }),
        )
    })?;
    let stdout = child.stdout.take().expect("Cargo stdout was piped");
    let mut artifacts = read_stdout(stdout, diagnostics);

    // A broken reader must not return early with an owned compiler still alive.
    // Closing the pipe and killing the direct child also lets stderr drain/reap.
    if artifacts.report.stdout.read_error.is_some() {
        let _ = child.kill();
    }
    let status = child.wait();
    if status.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    artifacts.report.stderr = stderr_thread.join().unwrap_or_else(|_| {
        CaptureBuffer::new(CAPTURE_BYTES).finish(Some("Cargo stderr reader panicked".into()))
    });
    emit(
        json!({"phase":phase,"status":"artifacts", "fresh_artifacts":artifacts.report.messages.fresh_artifacts,
        "compiled_artifacts":artifacts.report.messages.compiled_artifacts}),
    );
    let status = status.map_err(|error| {
        CliError::new(
            "cargo_wait",
            error.to_string(),
            failure_details(phase, diagnostics, &artifacts.report, None),
        )
    })?;
    if artifacts.report.stdout.read_error.is_some() || artifacts.report.stderr.read_error.is_some()
    {
        return Err(CliError::new(
            "cargo_output",
            "Could not read complete Cargo output",
            failure_details(phase, diagnostics, &artifacts.report, status.code()),
        ));
    }
    if !status.success() {
        let (code, message) = phase.failure();
        return Err(CliError::new(
            code,
            message,
            failure_details(phase, diagnostics, &artifacts.report, status.code()),
        ));
    }
    Ok(artifacts)
}

fn failure_details(
    phase: CargoPhase,
    diagnostics: &[Value],
    report: &CargoReport,
    exit_code: Option<i32>,
) -> Value {
    // Keep stderr's existing string shape. Stdout contains libtest's assertion
    // details, which are not Cargo compiler-message records. Metadata describes
    // the bounded tails without duplicating their potentially large text.
    json!({
        "phase": phase,
        "diagnostics": diagnostics,
        "test_failures": report.test_failures,
        "exit_code": exit_code,
        "stdout": report.stdout.text,
        "stderr": report.stderr.text,
        "output": report.summary()
    })
}

fn capture_stream(reader: impl Read) -> CapturedOutput {
    super::output::capture_stream(reader, CAPTURE_BYTES)
}

fn read_stdout(mut reader: impl Read, diagnostics: &mut Vec<Value>) -> CargoArtifacts {
    let mut artifacts = CargoArtifacts::default();
    artifacts.report.messages.retained_diagnostic_bytes = diagnostics
        .iter()
        .map(|value| crate::store::json_byte_len(value).unwrap_or(0))
        .sum();
    let mut capture = CaptureBuffer::new(CAPTURE_BYTES);
    let mut lines = CargoLines::default();
    let mut chunk = [0u8; 8192];
    let error = loop {
        match reader.read(&mut chunk) {
            Ok(0) => break None,
            Ok(count) => {
                capture.push(&chunk[..count]);
                lines.push(&chunk[..count], &mut artifacts, diagnostics);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => break Some(error.to_string()),
        }
    };
    // Only EOF completes a final unterminated line. A read failure must not
    // admit a partial compiler record as an artifact or diagnostic.
    if error.is_none() {
        lines.finish_line(&mut artifacts, diagnostics);
    }
    artifacts.report.stdout = capture.finish(error);
    artifacts
}

#[derive(Default)]
struct CargoLines {
    bytes: Vec<u8>,
    oversized: bool,
}

impl CargoLines {
    fn push(
        &mut self,
        mut bytes: &[u8],
        artifacts: &mut CargoArtifacts,
        diagnostics: &mut Vec<Value>,
    ) {
        while !bytes.is_empty() {
            let newline = bytes.iter().position(|byte| *byte == b'\n');
            let end = newline.unwrap_or(bytes.len());
            if !self.oversized {
                let available = MAX_LINE_BYTES.saturating_sub(self.bytes.len());
                self.bytes.extend_from_slice(&bytes[..end.min(available)]);
                self.oversized = end > available;
            }
            if newline.is_some() {
                self.finish_line(artifacts, diagnostics);
                bytes = &bytes[end + 1..];
            } else {
                break;
            }
        }
    }

    fn finish_line(&mut self, artifacts: &mut CargoArtifacts, diagnostics: &mut Vec<Value>) {
        observe_test_failure(&self.bytes, &mut artifacts.report);
        if self.oversized {
            artifacts.report.messages.oversized_lines += 1;
        } else if !self.bytes.is_empty() {
            parse_line(&self.bytes, artifacts, diagnostics);
        }
        self.bytes.clear();
        self.oversized = false;
    }
}

fn parse_line(bytes: &[u8], artifacts: &mut CargoArtifacts, diagnostics: &mut Vec<Value>) {
    let Ok(line) = std::str::from_utf8(bytes) else {
        artifacts.report.messages.invalid_utf8_lines += 1;
        return;
    };
    // Libtest emits ordinary text on the same stdout stream as Cargo JSON.
    // Keep that text in the capture; only object-shaped lines are candidates.
    if !line.trim_start().starts_with('{') {
        return;
    }
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        artifacts.report.messages.malformed_json_lines += 1;
        return;
    };
    artifacts.observe(&value);
    if value["reason"] == "compiler-message" {
        let stats = &mut artifacts.report.messages;
        stats.compiler_diagnostics_seen += 1;
        let diagnostic = &value["message"];
        let bytes = crate::store::json_byte_len(diagnostic).unwrap_or(0);
        if diagnostics.len() < MAX_DIAGNOSTICS
            && bytes <= MAX_DIAGNOSTIC_BYTES.saturating_sub(stats.retained_diagnostic_bytes)
        {
            diagnostics.push(diagnostic.clone());
            stats.retained_diagnostic_bytes += bytes;
        } else {
            stats.compiler_diagnostics_dropped += 1;
        }
    }
}

fn observe_test_failure(bytes: &[u8], report: &mut CargoReport) {
    let line = String::from_utf8_lossy(bytes);
    let text = line.trim();
    if (text.starts_with("---- ") && text.ends_with(" ----"))
        || (text.starts_with("thread '") && text.contains(" panicked at "))
        || (text.starts_with("test ") && text.ends_with(" ... FAILED"))
        || text.starts_with("assertion ")
    {
        // Keep failure identity independent of the bounded output tail. Retain
        // at most 128 entries of 1,024 characters even when a test puts its giant diff on the same line.
        if report.test_failures.len() < 128 {
            report.test_failures.push(text.chars().take(1024).collect());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Cursor};

    #[test]
    fn full_and_private_worker_executables_are_selected_independently() {
        let mut artifacts = CargoArtifacts::default();
        for (kind, name, executable) in [
            (
                "example",
                "engine_authoring",
                "/target/examples/engine_authoring",
            ),
            ("bin", "engine_project", "/target/engine_project"),
            (
                "example",
                "engine_project",
                "/target/examples/engine_project",
            ),
        ] {
            artifacts.observe(&serde_json::json!({
                "reason": "compiler-artifact", "target": {"kind": [kind], "name": name},
                "executable": executable
            }));
        }
        assert_eq!(
            artifacts.native,
            Some(PathBuf::from("/target/engine_project"))
        );
        assert_eq!(
            artifacts.feedback_example,
            Some(PathBuf::from("/target/examples/engine_project"))
        );
        assert_eq!(
            artifacts.authoring_example,
            Some(PathBuf::from("/target/examples/engine_authoring"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn cache_seed_location_is_not_a_compiler_or_build_script_input() {
        let mut command = Process::new("sh");
        command
            .args(["-c", "test -z \"$ENGINE_BUILD_CACHE_SOURCE\""])
            .env(super::super::cache_seed::SOURCE_VARIABLE, "/private/donor");
        run_command(command, &mut Vec::new(), CargoPhase::NativeBuild).unwrap();
    }

    #[test]
    fn target_dir_is_an_argument_and_replaces_an_inherited_variable() {
        let mut command = Process::new("cargo");
        command.env("CARGO_TARGET_DIR", "/elsewhere");
        target_dir(&mut command, Path::new("/private/target"));
        let args = command.get_args().collect::<Vec<_>>();
        assert_eq!(args, ["--target-dir", "/private/target"]);
        let variable = command
            .get_envs()
            .find(|(key, _)| *key == "CARGO_TARGET_DIR")
            .expect("the inherited variable is explicitly removed");
        assert_eq!(variable.1, None);
    }

    #[test]
    fn assertion_identity_survives_a_large_scene_diff() {
        let bytes = format!(
            "test scene_view ... FAILED\n---- scene_view stdout ----\nthread 'scene_view' panicked at tests/view.rs:12:3:\nassertion `left == right` failed\nleft: {}\nright: {}\n",
            "x".repeat(700_000),
            "y".repeat(700_000)
        );
        let report = read_stdout(Cursor::new(bytes), &mut vec![]).report;
        assert!(report.stdout.truncated);
        assert!(!report.stdout.text.contains("scene_view"));
        assert!(
            report
                .test_failures
                .iter()
                .any(|s| s.contains("tests/view.rs:12:3"))
        );
        assert!(report.test_failures.iter().any(|s| s.contains("assertion")));
    }

    #[test]
    fn compiler_records_distinguish_reused_and_compiled_artifacts() {
        let mut artifacts = CargoArtifacts::default();
        for fresh in [true, true, false] {
            artifacts.observe(&json!({"reason":"compiler-artifact","fresh":fresh}));
        }
        artifacts.observe(&json!({"reason":"build-finished","fresh":false}));
        artifacts.observe(&json!({"reason":"compiler-artifact"}));
        assert_eq!(artifacts.report.messages.fresh_artifacts, 2);
        assert_eq!(artifacts.report.messages.compiled_artifacts, 1);
    }

    fn fixture(source: &str) -> tempfile::TempDir {
        let project = tempfile::tempdir().unwrap();
        fs::create_dir(project.path().join("src")).unwrap();
        fs::write(
            project.path().join("Cargo.toml"),
            "[package]\nname = \"cargo_diagnostics_fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n",
        )
        .unwrap();
        fs::write(project.path().join("src/lib.rs"), source).unwrap();
        project
    }

    #[test]
    fn project_build_and_clean_keep_intermediates_in_the_private_target() {
        let project = fixture("pub fn version() -> u8 { 7 }");
        let root = project.path();
        fs::create_dir(root.join(".cargo")).unwrap();
        fs::write(
            root.join(".cargo/config.toml"),
            "[build]\nbuild-dir='outside-from-config'\n",
        )
        .unwrap();
        for operation in ["build", "clean"] {
            let mut command = Process::new("cargo");
            command
                .arg(super::super::prerequisites::rust_selector())
                .args([
                    operation,
                    "--offline",
                    "--package",
                    "cargo_diagnostics_fixture",
                ])
                .env(
                    "CARGO_BUILD_BUILD_DIR",
                    root.join("outside-from-environment"),
                );
            project_target_dir(&mut command, root);
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(!root.join("outside-from-config").exists());
            assert!(!root.join("outside-from-environment").exists());
            let deps = target_directory(root).join("debug/deps");
            let has_library = fs::read_dir(deps).unwrap().any(|e| {
                e.unwrap()
                    .path()
                    .extension()
                    .is_some_and(|ext| ext == "rlib")
            });
            assert_eq!(has_library, operation == "build");
        }
    }

    #[test]
    fn metadata_keeps_existing_compiler_and_external_directories_untouched() {
        let project = fixture("");
        let root = project.path();
        fs::create_dir(root.join(".cargo")).unwrap();
        fs::write(
            root.join(".cargo/config.toml"),
            "[build]\nbuild-dir='outside'\n",
        )
        .unwrap();
        fs::create_dir(root.join("outside")).unwrap();
        fs::create_dir_all(target_directory(root)).unwrap();
        let output = project_metadata(root).arg("--offline").output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(fs::read_dir(root.join("outside")).unwrap().count(), 0);
        assert_eq!(fs::read_dir(target_directory(root)).unwrap().count(), 0);
    }

    #[test]
    fn real_build_scripts_observe_the_same_job_limit_as_freshness() {
        // A caller can cap both builds without changing their project identity.
        let override_jobs = std::env::var_os(crate::settings::JOBS_OVERRIDE);
        for manifest_jobs in [None, Some(3)] {
            let expected_jobs =
                crate::settings::execution_jobs(manifest_jobs, override_jobs.as_deref()).unwrap();
            let config_jobs = if expected_jobs == 7 { 5 } else { 7 };
            let project = fixture(&format!(
                "#[test] fn jobs() {{ assert_eq!(env!(\"OBSERVED_JOBS\"), \"9\"); assert_eq!(env!(\"OBSERVED_NUM_JOBS\"), \"{expected_jobs}\"); }}",
            ));
            if let Some(pinned) = manifest_jobs {
                fs::create_dir(project.path().join("game")).unwrap();
                fs::write(project.path().join("scene.json"), "{}").unwrap();
                fs::write(project.path().join("engine.toml"),
                    format!("format_version=1\nname='jobs'\nentry_scene='scene.json'\ngame_crate='game'\nengine_path='.'\n[build]\njobs={pinned}\n")).unwrap();
            }
            fs::create_dir(project.path().join(".cargo")).unwrap();
            fs::write(
                project.path().join(".cargo/config.toml"),
                format!("[build]\njobs={config_jobs}\n[env]\nCARGO_BUILD_JOBS={{value='9',force=true}}\n"),
            )
            .unwrap();
            fs::write(project.path().join("build.rs"), r#"fn main() {
                println!("cargo:rustc-env=OBSERVED_JOBS={}", std::env::var("CARGO_BUILD_JOBS").unwrap());
                println!("cargo:rustc-env=OBSERVED_NUM_JOBS={}", std::env::var("NUM_JOBS").unwrap());
            }"#).unwrap();
            run_cargo(
                project.path(),
                &["test", "--offline"],
                FactoryEnvironment {
                    simulation: &"a".repeat(64),
                    authoring: &"b".repeat(64),
                    sources: None,
                },
                &mut Vec::new(),
                BuildProfile::Dev,
                CargoPhase::RustTests,
            )
            .unwrap();
        }
    }

    #[test]
    fn real_failed_assertion_retains_test_name_expected_actual_and_exit_status() {
        let project = fixture(
            "#[test]\nfn gameplay_contract() { assert_eq!(2 + 2, 5, \"relay count differs\"); }\n",
        );
        let error = run_cargo(
            project.path(),
            &["test", "--offline"],
            FactoryEnvironment {
                simulation: &"a".repeat(64),
                authoring: &"b".repeat(64),
                sources: None,
            },
            &mut Vec::new(),
            BuildProfile::Dev,
            CargoPhase::RustTests,
        )
        .unwrap_err();
        assert_eq!(error.code, "test_failed");
        assert_eq!(error.details["phase"], "rust_tests");
        assert_eq!(error.details["exit_code"], 101);
        let stdout = error.details["stdout"].as_str().unwrap();
        for evidence in [
            "gameplay_contract",
            "relay count differs",
            "left: 4",
            "right: 5",
        ] {
            assert!(stdout.contains(evidence), "missing {evidence}: {stdout}");
        }
        assert_eq!(error.details["output"]["stdout"]["truncated"], false);
        assert_eq!(error.details["output"]["stdout"]["read_error"], Value::Null);
        assert!(serde_json::from_str::<Value>(&serde_json::to_string(&error).unwrap()).is_ok());
    }

    #[test]
    fn real_compiler_failure_retains_structured_source_spans() {
        let project = fixture("pub fn broken() -> u32 { \"wrong type\" }\n");
        let mut diagnostics = Vec::new();
        let error = run_cargo(
            project.path(),
            &["build", "--offline"],
            FactoryEnvironment {
                simulation: &"a".repeat(64),
                authoring: &"b".repeat(64),
                sources: None,
            },
            &mut diagnostics,
            BuildProfile::Dev,
            CargoPhase::NativeBuild,
        )
        .unwrap_err();
        assert_eq!(error.code, "build_failed");
        assert_eq!(error.details["phase"], "native_build");
        assert!(diagnostics.iter().any(|diagnostic| {
            diagnostic["level"] == "error"
                && diagnostic["spans"].as_array().is_some_and(|spans| {
                    spans.iter().any(|span| {
                        span["file_name"]
                            .as_str()
                            .is_some_and(|name| name.replace('\\', "/") == "src/lib.rs")
                            && span["line_start"] == 1
                    })
                })
        }));
    }

    #[test]
    fn oversized_and_malformed_lines_do_not_hide_later_artifacts_or_assertions() {
        let tail = concat!(
            "\n{malformed JSON}\n",
            "{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"engine_project\"},\"executable\":\"/private/current/engine_project\"}\n",
            "test gameplay_contract ... FAILED\nassertion failed: expected 2, got 1\n"
        );
        let reader = std::io::repeat(b'x')
            .take((MAX_LINE_BYTES * 4) as u64)
            .chain(Cursor::new(b"\n\xff\n"))
            .chain(Cursor::new(tail));
        let artifacts = read_stdout(reader, &mut Vec::new());
        assert_eq!(
            artifacts.native.unwrap(),
            PathBuf::from("/private/current/engine_project")
        );
        assert_eq!(artifacts.report.messages.oversized_lines, 1);
        assert_eq!(artifacts.report.messages.invalid_utf8_lines, 1);
        assert_eq!(artifacts.report.messages.malformed_json_lines, 1);
        assert!(artifacts.report.stdout.truncated);
        assert_eq!(artifacts.report.stdout.retained_bytes, CAPTURE_BYTES);
        assert!(
            artifacts
                .report
                .stdout
                .text
                .ends_with("assertion failed: expected 2, got 1\n")
        );
    }

    #[test]
    fn diagnostic_budget_drops_excess_messages_but_keeps_count_and_artifact_path() {
        let mut diagnostics = Vec::new();
        let mut artifacts = CargoArtifacts::default();
        let diagnostic = json!({"reason":"compiler-message","message":{"level":"warning","rendered":"w".repeat(4096)}});
        let line = serde_json::to_vec(&diagnostic).unwrap();
        for _ in 0..600 {
            parse_line(&line, &mut artifacts, &mut diagnostics);
        }
        parse_line(b"{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"engine_project_web\"},\"filenames\":[\"/private/current/game.wasm\"]}", &mut artifacts, &mut diagnostics);
        let stats = artifacts.report.messages;
        assert_eq!(stats.compiler_diagnostics_seen, 600);
        assert!(stats.compiler_diagnostics_dropped > 0);
        assert_eq!(
            stats.compiler_diagnostics_dropped as usize + diagnostics.len(),
            600
        );
        assert!(diagnostics.len() <= MAX_DIAGNOSTICS);
        assert!(stats.retained_diagnostic_bytes <= MAX_DIAGNOSTIC_BYTES);
        assert_eq!(
            artifacts.wasm.unwrap(),
            PathBuf::from("/private/current/game.wasm")
        );
    }

    #[test]
    fn reader_failure_is_explicit_and_does_not_admit_an_unterminated_artifact() {
        struct FailingReader(Option<Cursor<Vec<u8>>>);
        impl Read for FailingReader {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                if let Some(reader) = &mut self.0 {
                    let count = reader.read(bytes)?;
                    if count != 0 {
                        return Ok(count);
                    }
                    self.0 = None;
                }
                Err(std::io::Error::other("fixture pipe failure"))
            }
        }
        let input = b"{\"reason\":\"compiler-artifact\",\"target\":{\"name\":\"engine_project\"},\"executable\":\"/not/complete\"}";
        let artifacts = read_stdout(
            FailingReader(Some(Cursor::new(input.to_vec()))),
            &mut Vec::new(),
        );
        assert!(artifacts.native.is_none());
        assert_eq!(
            artifacts.report.stdout.read_error.as_deref(),
            Some("fixture pipe failure")
        );
    }

    #[cfg(unix)]
    #[test]
    fn stderr_reader_start_failure_terminates_and_reaps_owned_child() {
        let mut command = Process::new("sleep");
        command.arg("30");
        let error =
            run_command_with_reader(command, &mut Vec::new(), CargoPhase::NativeBuild, |_| {
                Err(std::io::Error::other("fixture thread startup failure"))
            })
            .unwrap_err();
        assert_eq!(error.code, "cargo_output");
        assert_eq!(error.details["stage"], "stderr_reader_start");
        assert_eq!(error.details["cleanup_error"], Value::Null);
        let pid = error.details["pid"].as_u64().unwrap().to_string();
        let alive = Process::new("kill").args(["-0", &pid]).output().unwrap();
        assert!(!alive.status.success(), "owned child {pid} was not reaped");
    }

    #[test]
    fn shared_sdk_build_dir_uses_sdk_cache_falls_back_to_os_cache_and_honors_isolation() {
        let tmp = tempfile::tempdir().unwrap();
        let sdk = tmp.path().join("sdk");
        let project = tmp.path().join("game_a");
        let os_cache = tmp.path().join("os_cache");
        fs::create_dir_all(&sdk).unwrap();
        fs::create_dir_all(&project).unwrap();

        // 1. Writable SDK checkout uses `<sdk>/.engine-cache/build`.
        let shared = resolve_build_dir_with(&project, Some(&sdk), false, Some(&os_cache));
        assert_eq!(
            shared,
            BuildDirResolution::SharedSdk(
                fs::canonicalize(sdk.join(".engine-cache/build")).unwrap()
            )
        );
        assert!(build_dir_config_arg(&shared, &project).starts_with("build.build-dir="));

        // 2. Explicit isolation opts out back to project-private `.engine/target`.
        let isolated = resolve_build_dir_with(&project, Some(&sdk), true, Some(&os_cache));
        assert_eq!(
            isolated,
            BuildDirResolution::ProjectPrivate(target_directory(&project))
        );
        assert_eq!(
            build_dir_config_arg(&isolated, &project),
            r#"build.build-dir=".engine/target""#
        );

        // 3. Self-referential SDK (`sdk == project`) stays project-private.
        let self_sdk = resolve_build_dir_with(&project, Some(&project), false, Some(&os_cache));
        assert_eq!(
            self_sdk,
            BuildDirResolution::ProjectPrivate(target_directory(&project))
        );

        // 4. Unwritable/non-directory `.engine-cache` falls back to OS cache dir keyed by SDK hash.
        let ro_sdk = tmp.path().join("ro_sdk");
        fs::create_dir_all(&ro_sdk).unwrap();
        fs::write(ro_sdk.join(".engine-cache"), b"not-a-directory").unwrap();
        let fallback = resolve_build_dir_with(&project, Some(&ro_sdk), false, Some(&os_cache));
        let canonical_ro_sdk = fs::canonicalize(&ro_sdk).unwrap();
        let expected_os_dir =
            fs::canonicalize(os_cache_build_dir(&canonical_ro_sdk, &os_cache)).unwrap();
        assert_eq!(fallback, BuildDirResolution::SharedSdk(expected_os_dir));

        // 5. If both SDK cache and OS cache are unavailable, falls back to `.engine/target`.
        let blocked_cache = tmp.path().join("blocked_cache");
        fs::write(&blocked_cache, b"file-blocks-dir").unwrap();
        let last_resort =
            resolve_build_dir_with(&project, Some(&ro_sdk), false, Some(&blocked_cache));
        assert_eq!(
            last_resort,
            BuildDirResolution::ProjectPrivate(target_directory(&project))
        );
    }

    #[test]
    fn shared_sdk_build_dir_shares_intermediates_while_keeping_project_targets_isolated() {
        let tmp = tempfile::tempdir().unwrap();
        let sdk = tmp.path().join("sdk");
        fs::create_dir_all(sdk.join("crates/shared_dep/src")).unwrap();
        fs::write(
            sdk.join("crates/shared_dep/Cargo.toml"),
            "[package]\nname = \"shared_dep\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        fs::write(
            sdk.join("crates/shared_dep/src/lib.rs"),
            "pub fn answer() -> u32 { 42 }\n",
        )
        .unwrap();

        let make_game = |name: &str, extra: u32| {
            let root = tmp.path().join(name);
            fs::create_dir_all(root.join("game/src")).unwrap();
            fs::write(root.join("scene.json"), "{}").unwrap();
            fs::write(
                root.join("engine.toml"),
                format!(
                    "format_version = 1\nname = {name:?}\nentry_scene = \"scene.json\"\ngame_crate = \"game\"\nengine_path = {:?}\n",
                    sdk.to_str().unwrap()
                ),
            )
            .unwrap();
            fs::write(
                root.join("Cargo.toml"),
                "[workspace]\nmembers = [\"game\"]\nresolver = \"2\"\n",
            )
            .unwrap();
            fs::write(
                root.join("game/Cargo.toml"),
                format!(
                    "[package]\nname = \"game\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nshared_dep = {{ path = {:?} }}\n",
                    sdk.join("crates/shared_dep").to_str().unwrap()
                ),
            )
            .unwrap();
            fs::write(
                root.join("game/src/main.rs"),
                format!("fn main() {{ println!(\"{{}}\", shared_dep::answer() + {extra}); }}\n"),
            )
            .unwrap();
            root
        };

        let game_a = make_game("game_a", 1);
        let game_b = make_game("game_b", 2);
        let build = |root: &Path| {
            let mut cmd = Process::new("cargo");
            cmd.arg(super::super::prerequisites::rust_selector()).args([
                "build",
                "--offline",
                "-p",
                "game",
                "--message-format=json",
            ]);
            project_target_dir(&mut cmd, root);
            run_command(cmd, &mut Vec::new(), CargoPhase::NativeBuild).unwrap()
        };

        let first = build(&game_a);
        assert!(first.report.messages.compiled_artifacts >= 2);
        let second = build(&game_b);
        // `shared_dep` is reused fresh from `<sdk>/.engine-cache/build`; only `game` compiles.
        assert!(
            second.report.messages.fresh_artifacts >= 1,
            "expected shared_dep cache hit: {:?}",
            second.report.messages
        );
        assert!(sdk.join(".engine-cache/build/debug/deps").is_dir());
        assert!(
            target_directory(&game_a).join("debug/game").is_file()
                || target_directory(&game_a).join("debug/game.exe").is_file()
        );
        assert!(
            target_directory(&game_b).join("debug/game").is_file()
                || target_directory(&game_b).join("debug/game.exe").is_file()
        );
    }

    #[test]
    fn fast_linker_config_honors_custom_flags_wasm_and_opt_out() {
        assert_eq!(
            fast_linker_config_arg(
                "x86_64-unknown-linux-gnu",
                "mold",
                CargoPhase::NativeBuild,
                false,
                false
            )
            .as_deref(),
            Some("target.x86_64-unknown-linux-gnu.rustflags=[\"-C\",\"link-arg=-fuse-ld=mold\"]")
        );
        assert_eq!(
            fast_linker_config_arg(
                "aarch64-unknown-linux-gnu",
                "lld",
                CargoPhase::RustTests,
                false,
                false
            )
            .as_deref(),
            Some("target.aarch64-unknown-linux-gnu.rustflags=[\"-C\",\"link-arg=-fuse-ld=lld\"]")
        );
        // Never applied to Wasm, when opted out, or when custom linker/rustflags are set.
        assert!(
            fast_linker_config_arg(
                "x86_64-unknown-linux-gnu",
                "lld",
                CargoPhase::WasmBuild,
                false,
                false
            )
            .is_none()
        );
        assert!(
            fast_linker_config_arg(
                "x86_64-unknown-linux-gnu",
                "lld",
                CargoPhase::NativeBuild,
                true,
                false
            )
            .is_none()
        );
        assert!(
            fast_linker_config_arg(
                "x86_64-unknown-linux-gnu",
                "lld",
                CargoPhase::NativeBuild,
                false,
                true
            )
            .is_none()
        );
        assert!(env_has_custom_linker([(
            "RUSTFLAGS",
            "-C target-cpu=native"
        )]));
        assert!(env_has_custom_linker([(
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER",
            "clang"
        )]));
        assert!(!env_has_custom_linker([("PATH", "/usr/bin")]));

        let tmp = tempfile::tempdir().unwrap();
        assert!(!cargo_config_has_custom_linker(tmp.path()));
        fs::create_dir(tmp.path().join(".cargo")).unwrap();
        fs::write(
            tmp.path().join(".cargo/config.toml"),
            "[target.x86_64-unknown-linux-gnu]\nlinker = \"clang\"\n",
        )
        .unwrap();
        assert!(cargo_config_has_custom_linker(tmp.path()));
    }

    #[test]
    fn wasm_phase_uses_separate_sibling_build_dir_and_splits_jobs_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let sdk = tmp.path().join("sdk");
        let project = tmp.path().join("game_a");
        let os_cache = tmp.path().join("os_cache");
        fs::create_dir_all(&sdk).unwrap();
        fs::create_dir_all(&project).unwrap();

        let native = resolve_build_dir_for_phase_with(
            &project,
            Some(&sdk),
            false,
            Some(&os_cache),
            CargoPhase::NativeBuild,
        );
        let wasm = resolve_build_dir_for_phase_with(
            &project,
            Some(&sdk),
            false,
            Some(&os_cache),
            CargoPhase::WasmBuild,
        );
        assert_ne!(native.path(), wasm.path());
        assert_eq!(
            wasm,
            BuildDirResolution::SharedSdk(
                fs::canonicalize(sdk.join(".engine-cache/build-wasm")).unwrap()
            )
        );

        let isolated_wasm = resolve_build_dir_for_phase_with(
            &project,
            Some(&sdk),
            true,
            Some(&os_cache),
            CargoPhase::WasmBuild,
        );
        assert_eq!(
            isolated_wasm,
            BuildDirResolution::ProjectPrivate(target_directory(&project).join("wasm-build"))
        );
        assert_eq!(
            build_dir_config_arg(&isolated_wasm, &project),
            r#"build.build-dir=".engine/target/wasm-build""#
        );

        // OS cache fallback also gives Wasm its own `-wasm` sibling directory.
        let ro_sdk = tmp.path().join("ro_sdk");
        fs::create_dir_all(&ro_sdk).unwrap();
        fs::write(ro_sdk.join(".engine-cache"), b"file").unwrap();
        let os_native = resolve_build_dir_for_phase_with(
            &project,
            Some(&ro_sdk),
            false,
            Some(&os_cache),
            CargoPhase::NativeBuild,
        );
        let os_wasm = resolve_build_dir_for_phase_with(
            &project,
            Some(&ro_sdk),
            false,
            Some(&os_cache),
            CargoPhase::WasmBuild,
        );
        assert_ne!(os_native.path(), os_wasm.path());
        assert!(
            os_wasm
                .path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("-wasm")
        );

        // Job splitting never oversubscribes cores when total >= 2.
        assert_eq!(split_parallel_jobs(1), (1, 1));
        assert_eq!(split_parallel_jobs(2), (1, 1));
        assert_eq!(split_parallel_jobs(5), (2, 3));
        assert_eq!(split_parallel_jobs(18), (9, 9));
    }

    #[test]
    fn desktop_build_dir_shares_sdk_cache_and_honors_isolation() {
        let tmp = tempfile::tempdir().unwrap();
        let sdk = tmp.path().join("sdk");
        let game_a = tmp.path().join("game_a");
        let game_b = tmp.path().join("game_b");
        let os_cache = tmp.path().join("os_cache");
        fs::create_dir_all(&sdk).unwrap();
        fs::create_dir_all(&game_a).unwrap();
        fs::create_dir_all(&game_b).unwrap();

        let res_a = resolve_desktop_build_dir_with(&game_a, &sdk, false, Some(&os_cache));
        let res_b = resolve_desktop_build_dir_with(&game_b, &sdk, false, Some(&os_cache));
        assert_eq!(res_a, res_b);
        assert_eq!(
            res_a,
            BuildDirResolution::SharedSdk(
                fs::canonicalize(sdk.join(".engine-cache/build-desktop")).unwrap()
            )
        );

        let isolated = resolve_desktop_build_dir_with(&game_a, &sdk, true, Some(&os_cache));
        assert_eq!(
            isolated,
            BuildDirResolution::ProjectPrivate(game_a.join(".engine/desktop-target"))
        );

        // Read-only SDK falls back to an OS cache `-desktop` sibling directory.
        let ro_sdk = tmp.path().join("ro_sdk");
        fs::create_dir_all(&ro_sdk).unwrap();
        fs::write(ro_sdk.join(".engine-cache"), b"file").unwrap();
        let os_res = resolve_desktop_build_dir_with(&game_a, &ro_sdk, false, Some(&os_cache));
        assert!(matches!(os_res, BuildDirResolution::SharedSdk(_)));
        assert!(
            os_res
                .path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("-desktop")
        );

        // `desktop_target_dir` keeps `--target-dir` project-private while setting `build.build-dir`.
        let mut cmd = Process::new("cargo");
        let target = game_a.join(".engine/desktop-target");
        desktop_target_dir(&mut cmd, &game_a, &sdk, &target);
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--target-dir" && w[1] == target.to_string_lossy())
        );
        assert!(args.iter().any(|a| a.starts_with("build.build-dir=")));
    }

    #[test]
    fn mobile_build_dir_shares_sdk_cache_across_projects_and_honors_isolation() {
        let tmp = tempfile::tempdir().unwrap();
        let sdk = tmp.path().join("sdk");
        let game_a = tmp.path().join("game_a");
        let game_b = tmp.path().join("game_b");
        let os_cache = tmp.path().join("os_cache");
        fs::create_dir_all(&sdk).unwrap();
        fs::create_dir_all(&game_a).unwrap();
        fs::create_dir_all(&game_b).unwrap();

        let res_a = resolve_mobile_build_dir_with(&game_a, &sdk, false, Some(&os_cache));
        let res_b = resolve_mobile_build_dir_with(&game_b, &sdk, false, Some(&os_cache));
        assert_eq!(res_a, res_b);
        assert_eq!(
            res_a,
            BuildDirResolution::SharedSdk(
                fs::canonicalize(sdk.join(".engine-cache/build-mobile")).unwrap()
            )
        );

        let isolated = resolve_mobile_build_dir_with(&game_a, &sdk, true, Some(&os_cache));
        assert_eq!(
            isolated,
            BuildDirResolution::ProjectPrivate(game_a.join(".engine/desktop-target"))
        );

        let ro_sdk = tmp.path().join("ro_sdk");
        fs::create_dir_all(&ro_sdk).unwrap();
        fs::write(ro_sdk.join(".engine-cache"), b"file").unwrap();
        let os_res = resolve_mobile_build_dir_with(&game_a, &ro_sdk, false, Some(&os_cache));
        assert!(matches!(os_res, BuildDirResolution::SharedSdk(_)));
        assert!(
            os_res
                .path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("-mobile")
        );

        let mut cmd = Process::new("cargo");
        let target = game_a.join(".engine/desktop-target");
        mobile_target_dir(&mut cmd, &game_a, &sdk, &target);
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--target-dir" && w[1] == target.to_string_lossy())
        );
        assert!(args.iter().any(|a| a.starts_with("build.build-dir=")));
    }

    #[test]
    fn dev_codegen_backend_is_dev_native_opt_in_only() {
        use std::ffi::OsStr;
        let cranelift = Some(OsStr::new("cranelift"));
        assert!(
            dev_codegen_backend_args(cranelift, BuildProfile::Dev, CargoPhase::NativeBuild, true)
                .is_some()
        );
        assert!(
            dev_codegen_backend_args(cranelift, BuildProfile::Dev, CargoPhase::DesktopBuild, true)
                .is_some()
        );
        assert!(
            dev_codegen_backend_args(cranelift, BuildProfile::Dev, CargoPhase::WasmBuild, true)
                .is_none()
        );
        assert!(
            dev_codegen_backend_args(
                cranelift,
                BuildProfile::Release,
                CargoPhase::NativeBuild,
                true
            )
            .is_none()
        );
        assert!(
            dev_codegen_backend_args(cranelift, BuildProfile::Dev, CargoPhase::NativeBuild, false)
                .is_none()
        );
        assert!(
            dev_codegen_backend_args(
                Some(OsStr::new("llvm")),
                BuildProfile::Dev,
                CargoPhase::NativeBuild,
                true
            )
            .is_none()
        );
        assert!(
            dev_codegen_backend_args(None, BuildProfile::Dev, CargoPhase::NativeBuild, true)
                .is_none()
        );
    }
}
