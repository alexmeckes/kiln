//! Native desktop entrypoint: Rust simulation, shared wgpu renderer and OS devices.
mod admission;
#[cfg(feature = "native")]
mod offscreen;
mod pages;
mod resources;
pub use pages::PageLoader;
#[cfg(all(feature = "mobile", any(target_os = "android", target_os = "ios")))]
pub mod mobile;
#[cfg(all(feature = "mobile", target_os = "ios"))]
pub mod mobile_scene;
#[cfg(any(target_os = "android", target_os = "ios", test))]
mod mobile_viewport;
mod runtime;
#[cfg(feature = "native")]
mod window;
#[cfg(feature = "native")]
use crate::RendererBackend;
use crate::{Result, VerifiedPackage};
pub use runtime::PlayerRuntime;
#[cfg(feature = "native")]
use serde_json::json;
use std::path::PathBuf;
#[derive(Default)]
pub struct Options {
    pub resources: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub verify: bool,
    pub offscreen: bool,
    pub script: Option<PathBuf>,
    pub report: Option<PathBuf>,
}
#[cfg(feature = "native")]
pub fn main_entry(factory: Option<engine_runtime::ApplicationFactory>) {
    if let Err(error) = run(factory) {
        eprintln!(
            "{}",
            json!({"ok":false,"error":{"code":"native_player","message":error}})
        );
        std::process::exit(1);
    }
}
#[cfg(feature = "native")]
fn run(factory: Option<engine_runtime::ApplicationFactory>) -> Result<()> {
    if let Some(factory) = factory {
        engine_runtime::install_application(factory)?;
    }
    let mut options = Options::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--resources" => {
                options.resources = Some(args.next().ok_or("Missing resources path")?.into())
            }
            "--data-dir" => {
                options.data_dir = Some(args.next().ok_or("Missing save directory")?.into())
            }
            "--verify" => options.verify = true,
            "--offscreen" => options.offscreen = true,
            "--script" => options.script = Some(args.next().ok_or("Missing script")?.into()),
            "--report" => options.report = Some(args.next().ok_or("Missing report")?.into()),
            _ => return Err(format!("Unknown native player argument: {arg}")),
        }
    }
    if options.offscreen && (options.script.is_none() || options.report.is_none()) {
        return Err("--offscreen requires --script and --report".into());
    }
    if options.script.is_some() && options.report.is_none() {
        return Err("Script requires --report".into());
    }
    let resources = match &options.resources {
        Some(p) => p.clone(),
        None => {
            let executable = std::env::current_exe().map_err(|e| e.to_string())?;
            let directory = executable.parent().ok_or("Missing executable directory")?;
            #[cfg(target_os = "macos")]
            let directory = directory
                .parent()
                .ok_or("Missing app bundle")?
                .join("Resources");
            directory.to_path_buf()
        }
    };
    let package = crate::package::verify_native_package(
        &resources.join("desktop.json"),
        &resources.join("player"),
    )?;
    if package.config.backend != RendererBackend::Native {
        return Err("Native player requires a native package".into());
    }
    let runtime = PlayerRuntime::from_package(&package)?;
    crate::native_ui::NativeUi::validate(runtime.engine().world())?;
    crate::native_input::NativeInput::validate(runtime.engine().world())?;
    admission::verify_content(&package, &runtime)?;
    if options.verify {
        println!(
            "{}",
            json!({"ok":true,"result":{"verified":true,"runtime":"native","app_id":package.config.app_id,"catalog_hash":engine_core::canonical_hash(&runtime.engine().catalog())?,"content_admission":"passed","device_admission":"not_run"}})
        );
        return Ok(());
    }
    if options.offscreen {
        offscreen::run(package, runtime, options)
    } else {
        window::run(package, runtime, options)
    }
}
#[cfg(feature = "native")]
pub(super) fn data_dir(app_id: &str) -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let root = PathBuf::from(std::env::var_os("HOME").ok_or("Missing HOME")?)
        .join("Library/Application Support");
    #[cfg(target_os = "windows")]
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("Missing LOCALAPPDATA")?);
    Ok(root.join(app_id).join("saves"))
}
impl VerifiedPackage {
    pub fn file(&self, path: &str) -> Result<&[u8]> {
        self.files
            .get(path)
            .map(|b| b.as_ref())
            .ok_or_else(|| format!("Missing verified payload: {path}"))
    }
}
