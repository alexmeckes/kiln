//! Thin native window for the engine's exact standalone Wasm player.
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
#[cfg(any(target_os = "macos", target_os = "windows"))]
mod window;

use engine_desktop::{Result, verify_package};
use serde_json::json;
use std::path::PathBuf;

#[derive(Default)]
struct Options {
    verify: bool,
    data_dir: Option<PathBuf>,
    smoke_report: Option<PathBuf>,
    smoke_phase: Option<String>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!(
            "{}",
            json!({"ok":false,"error":{"code":"desktop_startup","message":error}})
        );
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut options = Options::default();
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--verify" => options.verify = true,
            "--data-dir" => {
                options.data_dir = Some(PathBuf::from(
                    arguments.next().ok_or("--data-dir requires a path")?,
                ))
            }
            "--smoke-report" => {
                options.smoke_report = Some(PathBuf::from(
                    arguments.next().ok_or("--smoke-report requires a path")?,
                ))
            }
            "--smoke-phase" => {
                options.smoke_phase = Some(
                    arguments
                        .next()
                        .ok_or("--smoke-phase requires ready, save, restore or performance")?,
                )
            }
            _ => return Err(format!("Unknown argument: {argument}")),
        }
    }
    if options
        .smoke_phase
        .as_deref()
        .is_some_and(|phase| !matches!(phase, "ready" | "save" | "restore" | "performance"))
        || (options.smoke_phase.is_some() && options.smoke_report.is_none())
    {
        return Err(
            "--smoke-phase requires --smoke-report and ready, save, restore or performance".into(),
        );
    }
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let directory = executable
        .parent()
        .ok_or("Executable has no parent directory")?;
    #[cfg(target_os = "macos")]
    let resources = directory
        .parent()
        .ok_or("macOS executable requires an application bundle")?
        .join("Resources");
    #[cfg(not(target_os = "macos"))]
    let resources = directory.to_owned();
    let package = verify_package(&resources.join("desktop.json"), &resources.join("player"))?;
    if package.config.backend == engine_desktop::RendererBackend::Native {
        return Err("Native packages require the native player executable".into());
    }
    if options.verify {
        println!(
            "{}",
            json!({"ok":true,"result":{"verified":true,"app_id":package.config.app_id,"app_version":package.config.app_version,"backend":package.config.backend,"payloads":package.config.payloads.len(),"bytes":package.config.payloads.iter().map(|p|p.bytes).sum::<u64>()}})
        );
        return Ok(());
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    return window::run(package, options);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Err("Desktop windows are supported on macOS and Windows".into())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn default_data_dir(app_id: &str) -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let root = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is unavailable")?)
        .join("Library/Application Support");
    #[cfg(target_os = "windows")]
    let root =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is unavailable")?);
    Ok(root.join(app_id).join("saves"))
}
