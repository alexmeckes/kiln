//! One compiled SDK toolchain pin and actionable preflight diagnostics.
use super::{BINDGEN_VERSION, Manifest, executable_name};
use crate::CliError;
use serde_json::json;
use std::{path::PathBuf, process::Command, sync::OnceLock};

pub(crate) fn rust_channel() -> &'static str {
    static CHANNEL: OnceLock<String> = OnceLock::new();
    CHANNEL.get_or_init(|| {
        let pin: toml::Value = toml::from_str(include_str!("../../../../rust-toolchain.toml"))
            .expect("SDK toolchain pin must be valid TOML");
        pin["toolchain"]["channel"]
            .as_str()
            .expect("SDK toolchain channel")
            .to_owned()
    })
}

pub(crate) fn rust_selector() -> &'static str {
    static SELECTOR: OnceLock<String> = OnceLock::new();
    SELECTOR.get_or_init(|| format!("+{}", rust_channel()))
}

pub(crate) fn bindgen_path(manifest: &Manifest) -> PathBuf {
    std::env::var_os("WASM_BINDGEN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            manifest
                .engine_path
                .join(".tools/bin")
                .join(executable_name("wasm-bindgen"))
        })
}

pub(crate) fn bindgen_install_command(manifest: &Manifest) -> Vec<String> {
    vec![
        "cargo".into(),
        rust_selector().into(),
        "install".into(),
        "wasm-bindgen-cli".into(),
        "--version".into(),
        BINDGEN_VERSION.into(),
        "--locked".into(),
        "--root".into(),
        manifest.engine_path.join(".tools").display().to_string(),
    ]
}

pub(crate) fn bindgen_missing(manifest: &Manifest, reason: impl std::fmt::Display) -> CliError {
    let install_cmd = format!(
        "cargo install wasm-bindgen-cli --version {BINDGEN_VERSION} --locked --root .tools"
    );
    CliError::new(
        "bindgen_missing",
        format!(
            "Cannot execute wasm-bindgen at {} (or matching wasm-bindgen {BINDGEN_VERSION} on PATH): {reason}. Run `{install_cmd}` inside the engine checkout, or use --native-only for native-only work.",
            bindgen_path(manifest).display()
        ),
        json!({
            "executable": bindgen_path(manifest),
            "expected_version": BINDGEN_VERSION,
            "override_variable": "WASM_BINDGEN",
            "command": bindgen_install_command(manifest),
            "install_command": install_cmd,
            "hint": "Install the pinned tool (`cargo install wasm-bindgen-cli --version 0.2.129 --locked --root .tools`), put a matching wasm-bindgen on PATH, point WASM_BINDGEN at it, or pass --native-only for native-only commands."
        }),
    )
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

pub(crate) fn check_bindgen(manifest: &Manifest) -> Result<PathBuf, CliError> {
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

pub(super) fn start_error(code: &str, command: &Command, error: std::io::Error) -> CliError {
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
            name: "fixture".into(),
            entry_scene: "main.scene.json".into(),
            game_crate: "game".into(),
            engine_path: dir.path().to_path_buf(),
            tests: vec![],
            build: Default::default(),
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
}
