//! One compiled SDK toolchain pin and actionable preflight diagnostics.
use super::{BINDGEN_VERSION, Manifest, executable_name};
use crate::CliError;
use serde_json::{Value, json};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

pub fn rust_channel() -> &'static str {
    static CHANNEL: OnceLock<String> = OnceLock::new();
    CHANNEL.get_or_init(|| {
        let pin: toml::Value = toml::from_str(include_str!("../../../rust-toolchain.toml"))
            .expect("SDK toolchain pin must be valid TOML");
        pin["toolchain"]["channel"]
            .as_str()
            .expect("SDK toolchain channel")
            .to_owned()
    })
}

pub fn rust_selector() -> &'static str {
    static SELECTOR: OnceLock<String> = OnceLock::new();
    SELECTOR.get_or_init(|| format!("+{}", rust_channel()))
}

pub fn bindgen_path(manifest: &Manifest) -> PathBuf {
    std::env::var_os("WASM_BINDGEN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            manifest
                .engine_path
                .join(".tools/bin")
                .join(executable_name("wasm-bindgen"))
        })
}

pub fn bindgen_install_command(manifest: &Manifest) -> Vec<String> {
    vec![
        "cargo".into(),
        rust_selector().into(),
        "install".into(),
        "wasm-bindgen-cli".into(),
        "--version".into(),
        BINDGEN_VERSION.into(),
        "--locked".into(),
        "--root".into(),
        super::display_path(&manifest.engine_path.join(".tools"))
            .display()
            .to_string(),
    ]
}

pub fn bindgen_install_command_string() -> String {
    format!("cargo install wasm-bindgen-cli --version {BINDGEN_VERSION} --locked --root .tools")
}

pub fn bindgen_missing(manifest: &Manifest, reason: impl std::fmt::Display) -> CliError {
    let executable = super::display_path(&bindgen_path(manifest));
    let install_cmd = bindgen_install_command_string();
    CliError::new(
        "bindgen_missing",
        format!(
            "Cannot execute wasm-bindgen at {} (or matching wasm-bindgen {BINDGEN_VERSION} on PATH): {reason}. Run `{install_cmd}` inside the engine checkout, or use --native-only for native-only work.",
            executable.display()
        ),
        json!({
            "executable": executable,
            "expected_version": BINDGEN_VERSION,
            "override_variable": "WASM_BINDGEN",
            "command": bindgen_install_command(manifest),
            "install_command": install_cmd,
            "hint": "Install the pinned tool (`cargo install wasm-bindgen-cli --version 0.2.129 --locked --root .tools`), put a matching wasm-bindgen on PATH, point WASM_BINDGEN at it, or pass --native-only for native-only commands."
        }),
    )
}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn find_on_path_env(name: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let paths = path_env?;
    let file_name = executable_name(name);
    std::env::split_paths(paths)
        .map(|dir| dir.join(&file_name))
        .find(|candidate| is_executable_file(candidate))
}

/// Presence-only probe of `wasm-bindgen` resolution provenance for read-only
/// diagnostics (`engine doctor`). Never executes any external binary.
pub fn probe_bindgen(manifest: &Manifest) -> Value {
    probe_bindgen_with(
        manifest,
        std::env::var_os("WASM_BINDGEN").as_deref(),
        std::env::var_os("PATH").as_deref(),
    )
}

fn probe_bindgen_with(
    manifest: &Manifest,
    env_override: Option<&OsStr>,
    path_env: Option<&OsStr>,
) -> Value {
    let bundled = manifest
        .engine_path
        .join(".tools/bin")
        .join(executable_name("wasm-bindgen"));
    let (source, found, path) = if let Some(over) = env_override {
        let p = PathBuf::from(over);
        let ok = is_executable_file(&p);
        ("env", ok, p)
    } else if is_executable_file(&bundled) {
        ("bundled", true, bundled)
    } else if let Some(on_path) = find_on_path_env("wasm-bindgen", path_env) {
        ("path", true, on_path)
    } else {
        ("missing", false, bundled)
    };
    json!({
        "source": source,
        "found": found,
        "path": path,
        "expected_version": BINDGEN_VERSION,
        "override_variable": "WASM_BINDGEN",
        "install_command": bindgen_install_command_string(),
        "native_only_hint": "Pass --native-only on `engine build` (or use `engine feedback` / `engine test --rust-only`) for native-only work without Wasm."
    })
}

fn check_bindgen_candidate(
    path: &std::path::Path,
) -> Result<Result<PathBuf, (String, Option<i32>)>, std::io::Error> {
    let output = Command::new(path).arg("--version").output()?;
    let actual = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if output.status.success() && actual == format!("wasm-bindgen {BINDGEN_VERSION}") {
        Ok(Ok(path.to_path_buf()))
    } else {
        Ok(Err((actual, output.status.code())))
    }
}

pub fn check_bindgen(manifest: &Manifest) -> Result<PathBuf, CliError> {
    let explicit_override = std::env::var_os("WASM_BINDGEN").is_some();
    let path = bindgen_path(manifest);
    match check_bindgen_candidate(&path) {
        Ok(Ok(verified)) => Ok(verified),
        Ok(Err((actual, exit_code))) => {
            let mut error = bindgen_missing(manifest, "installed version does not match the SDK");
            error.code = "bindgen_version".into();
            error.details["actual"] = json!(actual);
            error.details["exit_code"] = json!(exit_code);
            Err(error)
        }
        Err(primary_err) => {
            if !explicit_override {
                let on_path = PathBuf::from(executable_name("wasm-bindgen"));
                if let Ok(outcome) = check_bindgen_candidate(&on_path) {
                    return match outcome {
                        Ok(verified) => Ok(verified),
                        Err((actual, exit_code)) => {
                            let mut error = bindgen_missing(
                                manifest,
                                "wasm-bindgen on PATH does not match the SDK version",
                            );
                            error.code = "bindgen_version".into();
                            error.details["executable"] = json!(on_path);
                            error.details["actual"] = json!(actual);
                            error.details["exit_code"] = json!(exit_code);
                            Err(error)
                        }
                    };
                }
            }
            Err(bindgen_missing(manifest, primary_err))
        }
    }
}

pub fn start_error(code: &str, command: &Command, error: std::io::Error) -> CliError {
    CliError::new(
        code,
        format!(
            "Could not start {}: {error}",
            command.get_program().to_string_lossy()
        ),
        json!({
            "executable": command.get_program().to_string_lossy(),
            "arguments": command.get_args().map(|s| s.to_string_lossy()).collect::<Vec<_>>(),
            "hint": "Install Rust with rustup and put its bin directory (normally ~/.cargo/bin) on PATH."
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindgen_missing_includes_exact_install_remediation_and_native_only_hint() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = Manifest {
            format_version: 1,
            runtime: Default::default(),
            name: "fixture".into(),
            entry_scene: "main.scene.json".into(),
            game_crate: "game".into(),
            engine_path: dir.path().to_path_buf(),
            engine_git: None,
            tests: vec![],
            build: Default::default(),
            limits: Default::default(),
        };
        let err = bindgen_missing(&manifest, "not found");
        assert_eq!(err.code, "bindgen_missing");
        assert_eq!(err.details["expected_version"], BINDGEN_VERSION);
        let install = err.details["install_command"].as_str().unwrap();
        assert_eq!(
            install,
            format!(
                "cargo install wasm-bindgen-cli --version {BINDGEN_VERSION} --locked --root .tools"
            )
        );
        assert!(err.message.contains(install));
        assert!(err.message.contains("--native-only"));
    }

    #[test]
    fn probe_bindgen_reports_env_bundled_path_and_missing_sources() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = Manifest {
            format_version: 1,
            runtime: Default::default(),
            name: "fixture".into(),
            entry_scene: "main.scene.json".into(),
            game_crate: "game".into(),
            engine_path: dir.path().to_path_buf(),
            engine_git: None,
            tests: vec![],
            build: Default::default(),
            limits: Default::default(),
        };
        let make_exec = |path: &Path| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"stub").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        };

        // Missing everywhere
        let missing = probe_bindgen_with(&manifest, None, None);
        assert_eq!(missing["source"], "missing");
        assert_eq!(missing["found"], false);
        assert_eq!(missing["expected_version"], BINDGEN_VERSION);
        assert!(
            missing["install_command"]
                .as_str()
                .unwrap()
                .contains(BINDGEN_VERSION)
        );
        assert!(
            missing["native_only_hint"]
                .as_str()
                .unwrap()
                .contains("--native-only")
        );

        // Found on PATH
        let path_dir = dir.path().join("bin");
        let path_bin = path_dir.join(executable_name("wasm-bindgen"));
        make_exec(&path_bin);
        let path_env = std::env::join_paths([&path_dir]).unwrap();
        let from_path = probe_bindgen_with(&manifest, None, Some(path_env.as_os_str()));
        assert_eq!(from_path["source"], "path");
        assert_eq!(from_path["found"], true);

        // Bundled takes priority over PATH
        let bundled_bin = dir
            .path()
            .join(".tools/bin")
            .join(executable_name("wasm-bindgen"));
        make_exec(&bundled_bin);
        let from_bundled = probe_bindgen_with(&manifest, None, Some(path_env.as_os_str()));
        assert_eq!(from_bundled["source"], "bundled");
        assert_eq!(from_bundled["found"], true);

        // Explicit env override takes priority over bundled
        let env_bin = dir
            .path()
            .join("custom")
            .join(executable_name("wasm-bindgen"));
        make_exec(&env_bin);
        let from_env = probe_bindgen_with(
            &manifest,
            Some(env_bin.as_os_str()),
            Some(path_env.as_os_str()),
        );
        assert_eq!(from_env["source"], "env");
        assert_eq!(from_env["found"], true);
    }
}
