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

pub(crate) fn bindgen_missing(manifest: &Manifest, reason: impl std::fmt::Display) -> CliError {
    CliError::new(
        "bindgen_missing",
        format!(
            "Cannot execute wasm-bindgen at {}: {reason}",
            bindgen_path(manifest).display()
        ),
        json!({
            "executable": bindgen_path(manifest),
            "expected_version": BINDGEN_VERSION,
            "override_variable": "WASM_BINDGEN",
            "command": ["cargo", rust_selector(), "install", "wasm-bindgen-cli", "--version",
                BINDGEN_VERSION, "--locked", "--root", manifest.engine_path.join(".tools")],
            "hint": "Install the pinned tool, or point WASM_BINDGEN at that executable, then retry."
        }),
    )
}

pub(crate) fn check_bindgen(manifest: &Manifest) -> Result<PathBuf, CliError> {
    let path = bindgen_path(manifest);
    let output = Command::new(&path)
        .arg("--version")
        .output()
        .map_err(|error| bindgen_missing(manifest, error))?;
    let actual = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || actual != format!("wasm-bindgen {BINDGEN_VERSION}") {
        let mut error = bindgen_missing(manifest, "installed version does not match the SDK");
        error.code = "bindgen_version".into();
        error.details["actual"] = json!(actual);
        error.details["exit_code"] = json!(output.status.code());
        return Err(error);
    }
    Ok(path)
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
