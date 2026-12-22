//! Optional `wasm-opt` post-processing pass for release Wasm builds.
//!
//! Runs after `wasm-bindgen` on `BuildProfile::Release` builds whenever `wasm-opt`
//! is available on `PATH`, under `<sdk>/.tools/wasm-opt`, or via `ENGINE_WASM_OPT_BIN`.
//! Opt out with `ENGINE_DISABLE_WASM_OPT=1` or override the optimization flag via
//! `ENGINE_WASM_OPT_LEVEL` (`z`/`-Oz` default, `s`/`-Os`, `2`/`-O2`, `3`/`-O3`, `4`/`-O4`).
//! Missing binaries or non-zero exits never fail a build: the original `.wasm` file
//! stays intact and the receipt records the exact fallback status.

use super::{BuildProfile, progress::PhaseProgress};
use serde::Serialize;
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};
use uuid::Uuid;

pub(super) const DISABLE_WASM_OPT_ENV: &str = "ENGINE_DISABLE_WASM_OPT";
pub(super) const WASM_OPT_LEVEL_ENV: &str = "ENGINE_WASM_OPT_LEVEL";
pub(super) const WASM_OPT_BIN_ENV: &str = "ENGINE_WASM_OPT_BIN";

const WASM_OPT_FEATURE_FLAGS: &[&str] = &[
    "--enable-bulk-memory",
    "--enable-sign-ext",
    "--enable-mutable-globals",
    "--enable-nontrapping-float-to-int",
];

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct WasmOptReport {
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_bytes: Option<i64>,
    pub elapsed_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl WasmOptReport {
    pub(super) fn skipped_dev() -> Self {
        Self {
            status: "skipped_dev",
            level: None,
            binary: None,
            before_bytes: None,
            after_bytes: None,
            saved_bytes: None,
            elapsed_ms: 0.0,
            note: None,
        }
    }

    pub(super) fn skipped_reused() -> Self {
        Self {
            status: "skipped_reused",
            level: None,
            binary: None,
            before_bytes: None,
            after_bytes: None,
            saved_bytes: None,
            elapsed_ms: 0.0,
            note: None,
        }
    }

    pub(super) fn skipped_native_only() -> Self {
        Self {
            status: "skipped_native_only",
            level: None,
            binary: None,
            before_bytes: None,
            after_bytes: None,
            saved_bytes: None,
            elapsed_ms: 0.0,
            note: None,
        }
    }

    fn disabled(before_bytes: Option<u64>) -> Self {
        Self {
            status: "disabled",
            level: None,
            binary: None,
            before_bytes,
            after_bytes: before_bytes,
            saved_bytes: before_bytes.map(|_| 0),
            elapsed_ms: 0.0,
            note: Some(format!("Skipped because {DISABLE_WASM_OPT_ENV} is enabled")),
        }
    }

    fn not_installed(before_bytes: Option<u64>) -> Self {
        Self {
            status: "not_installed",
            level: None,
            binary: None,
            before_bytes,
            after_bytes: before_bytes,
            saved_bytes: before_bytes.map(|_| 0),
            elapsed_ms: 0.0,
            note: None,
        }
    }
}

fn env_flag_enabled(value: Option<&OsStr>) -> bool {
    let Some(raw) = value.and_then(OsStr::to_str) else {
        return false;
    };
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && !trimmed.eq_ignore_ascii_case("0")
        && !trimmed.eq_ignore_ascii_case("false")
        && !trimmed.eq_ignore_ascii_case("no")
        && !trimmed.eq_ignore_ascii_case("off")
}

fn resolve_opt_level(raw: Option<&OsStr>) -> &'static str {
    let Some(text) = raw.and_then(OsStr::to_str) else {
        return "-Oz";
    };
    match text.trim().to_ascii_lowercase().as_str() {
        "z" | "oz" | "-oz" => "-Oz",
        "s" | "os" | "-os" => "-Os",
        "2" | "o2" | "-o2" => "-O2",
        "3" | "o3" | "-o3" => "-O3",
        "4" | "o4" | "-o4" => "-O4",
        _ => "-Oz",
    }
}

fn is_usable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn candidate_binary_names() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &["wasm-opt.exe", "wasm-opt.cmd", "wasm-opt.bat", "wasm-opt"]
    }
    #[cfg(not(windows))]
    {
        &["wasm-opt"]
    }
}

pub(super) fn find_wasm_opt_with(
    sdk: &Path,
    explicit_bin: Option<&OsStr>,
    path_env: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(explicit) = explicit_bin.filter(|v| !v.is_empty()) {
        let candidate = PathBuf::from(explicit);
        if is_usable_file(&candidate) {
            return Some(candidate);
        }
    }
    let tools_dir = sdk.join(".tools");
    for name in candidate_binary_names() {
        let candidate = tools_dir.join(name);
        if is_usable_file(&candidate) {
            return Some(candidate);
        }
    }
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            for name in candidate_binary_names() {
                let candidate = dir.join(name);
                if is_usable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

/// Optimize `wasm_path` in place using `wasm-opt` when on `BuildProfile::Release`.
/// Atomic replacement guarantees a failed run never corrupts the packaged `.wasm`.
pub(super) fn optimize_wasm(wasm_path: &Path, sdk: &Path, profile: BuildProfile) -> WasmOptReport {
    let disable_env = std::env::var_os(DISABLE_WASM_OPT_ENV);
    let level_env = std::env::var_os(WASM_OPT_LEVEL_ENV);
    let bin_env = std::env::var_os(WASM_OPT_BIN_ENV);
    let path_env = std::env::var_os("PATH");
    optimize_wasm_with(
        wasm_path,
        sdk,
        profile,
        disable_env.as_deref(),
        level_env.as_deref(),
        bin_env.as_deref(),
        path_env.as_deref(),
    )
}

pub(super) fn optimize_wasm_with(
    wasm_path: &Path,
    sdk: &Path,
    profile: BuildProfile,
    disable_env: Option<&OsStr>,
    level_env: Option<&OsStr>,
    explicit_bin: Option<&OsStr>,
    path_env: Option<&OsStr>,
) -> WasmOptReport {
    if profile != BuildProfile::Release {
        return WasmOptReport::skipped_dev();
    }
    let before_bytes = fs::metadata(wasm_path).ok().map(|m| m.len());
    if env_flag_enabled(disable_env) {
        return WasmOptReport::disabled(before_bytes);
    }
    let Some(binary) = find_wasm_opt_with(sdk, explicit_bin, path_env) else {
        return WasmOptReport::not_installed(before_bytes);
    };
    let Some(before) = before_bytes else {
        return WasmOptReport {
            status: "failed_fallback",
            level: None,
            binary: Some(binary.display().to_string()),
            before_bytes: None,
            after_bytes: None,
            saved_bytes: None,
            elapsed_ms: 0.0,
            note: Some(format!(
                "Wasm artifact not found at {}",
                wasm_path.display()
            )),
        };
    };

    let _progress = PhaseProgress::start("package_wasm_opt");
    let level = resolve_opt_level(level_env);
    let started = Instant::now();
    let parent = wasm_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = wasm_path
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("engine_web_bg.wasm");
    let temp_path = parent.join(format!(".{stem}.opt-{}.tmp", Uuid::new_v4()));

    let output = Command::new(&binary)
        .arg(level)
        .args(WASM_OPT_FEATURE_FLAGS)
        .arg(wasm_path)
        .arg("-o")
        .arg(&temp_path)
        .output();
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;

    let fail_fallback = |note: String| {
        let _ = fs::remove_file(&temp_path);
        WasmOptReport {
            status: "failed_fallback",
            level: Some(level.to_owned()),
            binary: Some(binary.display().to_string()),
            before_bytes: Some(before),
            after_bytes: Some(before),
            saved_bytes: Some(0),
            elapsed_ms,
            note: Some(note),
        }
    };

    let output = match output {
        Ok(out) => out,
        Err(err) => return fail_fallback(format!("Failed to launch wasm-opt: {err}")),
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let summary = stderr.trim();
        let note = if summary.is_empty() {
            format!("wasm-opt exited with status {:?}", output.status.code())
        } else {
            let truncated: String = summary.chars().take(512).collect();
            format!(
                "wasm-opt exited with status {:?}: {truncated}",
                output.status.code()
            )
        };
        return fail_fallback(note);
    }

    let after = match fs::metadata(&temp_path) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => meta.len(),
        _ => return fail_fallback("wasm-opt succeeded without writing a non-empty output".into()),
    };

    if let Err(err) = replace_file_atomically(&temp_path, wasm_path) {
        return fail_fallback(format!(
            "Failed to replace wasm with optimized output: {err}"
        ));
    }

    let saved = (before as i64).saturating_sub(after as i64);
    WasmOptReport {
        status: "optimized",
        level: Some(level.to_owned()),
        binary: Some(binary.display().to_string()),
        before_bytes: Some(before),
        after_bytes: Some(after),
        saved_bytes: Some(saved),
        elapsed_ms,
        note: None,
    }
}

fn replace_file_atomically(src: &Path, dst: &Path) -> std::io::Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        #[cfg(windows)]
        Err(_) => {
            if dst.exists() {
                fs::remove_file(dst)?;
            }
            fs::rename(src, dst)
        }
        #[cfg(not(windows))]
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn write_mock_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, body).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    #[test]
    fn skips_dev_and_respects_disable_and_missing_binary() {
        let dir = tempfile::tempdir().unwrap();
        let wasm = dir.path().join("engine_web_bg.wasm");
        let original = b"\0asm\x01\0\0\0payload-bytes-0123456789";
        fs::write(&wasm, original).unwrap();

        let dev_report = optimize_wasm_with(
            &wasm,
            dir.path(),
            BuildProfile::Dev,
            None,
            None,
            None,
            Some(OsStr::new("")),
        );
        assert_eq!(dev_report.status, "skipped_dev");
        assert_eq!(fs::read(&wasm).unwrap(), original);

        let disabled = optimize_wasm_with(
            &wasm,
            dir.path(),
            BuildProfile::Release,
            Some(OsStr::new("1")),
            None,
            None,
            Some(OsStr::new("")),
        );
        assert_eq!(disabled.status, "disabled");
        assert_eq!(disabled.before_bytes, Some(original.len() as u64));
        assert_eq!(disabled.saved_bytes, Some(0));

        let missing = optimize_wasm_with(
            &wasm,
            dir.path(),
            BuildProfile::Release,
            None,
            None,
            None,
            Some(OsStr::new("")),
        );
        assert_eq!(missing.status, "not_installed");
        assert_eq!(missing.before_bytes, Some(original.len() as u64));
        assert_eq!(fs::read(&wasm).unwrap(), original);
    }

    #[test]
    fn resolves_optimization_levels_with_oz_default() {
        assert_eq!(resolve_opt_level(None), "-Oz");
        assert_eq!(resolve_opt_level(Some(OsStr::new(""))), "-Oz");
        assert_eq!(resolve_opt_level(Some(OsStr::new("z"))), "-Oz");
        assert_eq!(resolve_opt_level(Some(OsStr::new("-O3"))), "-O3");
        assert_eq!(resolve_opt_level(Some(OsStr::new("3"))), "-O3");
        assert_eq!(resolve_opt_level(Some(OsStr::new("O2"))), "-O2");
        assert_eq!(resolve_opt_level(Some(OsStr::new("Os"))), "-Os");
        assert_eq!(resolve_opt_level(Some(OsStr::new("bogus"))), "-Oz");
    }

    #[cfg(unix)]
    #[test]
    fn mock_wasm_opt_optimizes_atomically_and_supports_sdk_tools_and_level() {
        let dir = tempfile::tempdir().unwrap();
        let sdk = dir.path().join("sdk");
        let tools = sdk.join(".tools");
        fs::create_dir_all(&tools).unwrap();

        let args_log = dir.path().join("args.txt");
        let mock = tools.join("wasm-opt");
        write_mock_script(
            &mock,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nout=\"\"\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"-o\" ]; then\n    out=\"$2\"\n    shift 2\n  else\n    shift\n  fi\ndone\nprintf '\\000asm\\001\\000\\000\\000opt' > \"$out\"\n",
                args_log.display()
            ),
        );

        let wasm = dir.path().join("engine_web_bg.wasm");
        let before_bytes = vec![0x61u8; 256];
        fs::write(&wasm, &before_bytes).unwrap();

        // Discovers `<sdk>/.tools/wasm-opt` even with empty PATH and forwards `-O3` + feature flags.
        let report = optimize_wasm_with(
            &wasm,
            &sdk,
            BuildProfile::Release,
            None,
            Some(OsStr::new("O3")),
            None,
            Some(OsStr::new("")),
        );
        assert_eq!(report.status, "optimized");
        assert_eq!(report.level.as_deref(), Some("-O3"));
        assert_eq!(report.before_bytes, Some(256));
        assert_eq!(report.after_bytes, Some(11));
        assert_eq!(report.saved_bytes, Some(245));
        assert_eq!(fs::read(&wasm).unwrap(), b"\0asm\x01\0\0\0opt");

        let recorded = fs::read_to_string(&args_log).unwrap();
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(lines[0], "-O3");
        for flag in WASM_OPT_FEATURE_FLAGS {
            assert!(
                lines.contains(flag),
                "expected flag {flag} in args: {lines:?}"
            );
        }
        // No leftover temp files in directory.
        let leftover: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover.is_empty(), "leftover temp files: {leftover:?}");
    }

    #[cfg(unix)]
    #[test]
    fn mock_wasm_opt_failure_falls_back_cleanly_without_modifying_wasm() {
        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let mock = bin_dir.join("wasm-opt");
        write_mock_script(
            &mock,
            "#!/bin/sh\necho 'simulated binaryen parse error' >&2\nexit 2\n",
        );

        let wasm = dir.path().join("engine_web_bg.wasm");
        let original = b"\0asm\x01\0\0\0untouched-original-wasm-payload";
        fs::write(&wasm, original).unwrap();

        let report = optimize_wasm_with(
            &wasm,
            dir.path(),
            BuildProfile::Release,
            None,
            None,
            None,
            Some(bin_dir.as_os_str()),
        );
        assert_eq!(report.status, "failed_fallback");
        assert_eq!(report.level.as_deref(), Some("-Oz"));
        assert_eq!(report.before_bytes, Some(original.len() as u64));
        assert_eq!(report.after_bytes, Some(original.len() as u64));
        assert_eq!(report.saved_bytes, Some(0));
        assert!(
            report
                .note
                .as_deref()
                .is_some_and(|n| n.contains("simulated binaryen parse error"))
        );
        assert_eq!(fs::read(&wasm).unwrap(), original);
        // Temp file cleaned up on failure.
        let leftover: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover.is_empty());
    }
}
