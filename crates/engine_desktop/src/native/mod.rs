//! Native desktop entrypoint: Rust simulation, shared wgpu renderer and OS devices.
mod admission;
#[cfg(feature = "native")]
mod offscreen;
mod pages;
mod presentation_faults;
mod resources;
pub use pages::PageLoader;
#[cfg(feature = "mobile")]
pub mod mobile;
#[cfg(all(feature = "mobile", target_os = "ios"))]
pub mod mobile_scene;
#[cfg(any(feature = "mobile", test))]
mod mobile_viewport;
mod runtime;
#[cfg(feature = "native")]
mod window;
#[cfg(feature = "native")]
use crate::RendererBackend;
use crate::{Result, VerifiedPackage};
pub use runtime::{PlayerRuntime, SlotSave};
#[cfg(feature = "native")]
use serde_json::json;
use std::path::PathBuf;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowMode {
    #[default]
    Windowed,
    Fullscreen,
    Borderless,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PresentModeOption {
    #[default]
    Fifo,
    Mailbox,
    Immediate,
    Auto,
}

impl PresentModeOption {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fifo => "fifo",
            Self::Mailbox => "mailbox",
            Self::Immediate => "immediate",
            Self::Auto => "auto",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceMode {
    #[default]
    Full,
    Digest,
    None,
}

#[derive(Default)]
pub struct Options {
    pub resources: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub verify: bool,
    pub offscreen: bool,
    pub script: Option<PathBuf>,
    pub report: Option<PathBuf>,
    pub game_owns_escape: bool,
    pub window_mode: WindowMode,
    pub present_mode: PresentModeOption,
    pub trace_mode: Option<TraceMode>,
    pub fps_overlay: bool,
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
pub(super) fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Options> {
    let mut options = Options::default();
    let mut args = args.into_iter();
    let mut saw_fullscreen = false;
    let mut saw_borderless = false;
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
            "--game-owns-escape" => options.game_owns_escape = true,
            "--fullscreen" => {
                saw_fullscreen = true;
                options.window_mode = WindowMode::Fullscreen;
            }
            "--borderless" => {
                saw_borderless = true;
                options.window_mode = WindowMode::Borderless;
            }
            "--present-mode" => {
                let value = args
                    .next()
                    .ok_or("Missing present mode (expected fifo, mailbox, immediate, or auto)")?;
                options.present_mode = match value.as_str() {
                    "fifo" => PresentModeOption::Fifo,
                    "mailbox" => PresentModeOption::Mailbox,
                    "immediate" => PresentModeOption::Immediate,
                    "auto" => PresentModeOption::Auto,
                    _ => {
                        return Err(format!(
                            "Invalid --present-mode '{value}': expected fifo, mailbox, immediate, or auto"
                        ));
                    }
                };
            }
            "--trace" => {
                let value = args
                    .next()
                    .ok_or("Missing trace mode (expected full, digest, or none)")?;
                options.trace_mode = Some(match value.as_str() {
                    "full" => TraceMode::Full,
                    "digest" => TraceMode::Digest,
                    "none" => TraceMode::None,
                    _ => {
                        return Err(format!(
                            "Invalid --trace '{value}': expected full, digest, or none"
                        ));
                    }
                });
            }
            "--fps-overlay" => options.fps_overlay = true,
            _ => return Err(format!("Unknown native player argument: {arg}")),
        }
    }
    if saw_fullscreen && saw_borderless {
        return Err("--fullscreen and --borderless cannot be combined".into());
    }
    if options.offscreen && (options.script.is_none() || options.report.is_none()) {
        return Err("--offscreen requires --script and --report".into());
    }
    if options.script.is_some() && options.report.is_none() {
        return Err("Script requires --report".into());
    }
    Ok(options)
}
#[cfg(feature = "native")]
fn run(factory: Option<engine_runtime::ApplicationFactory>) -> Result<()> {
    if let Some(factory) = factory {
        engine_runtime::install_application(factory)?;
    }
    let options = parse_args(std::env::args().skip(1))?;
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
    let mut runtime = PlayerRuntime::from_package(&package)?;
    runtime.apply_build_validation_policy()?;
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
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn linux_data_root(
    xdg_data_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Result<PathBuf> {
    if let Some(xdg) = xdg_data_home.filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(xdg));
    }
    Ok(PathBuf::from(home.ok_or("Missing HOME")?).join(".local/share"))
}
#[cfg(feature = "native")]
pub(super) fn data_dir(app_id: &str) -> Result<PathBuf> {
    #[cfg(target_os = "macos")]
    let root = PathBuf::from(std::env::var_os("HOME").ok_or("Missing HOME")?)
        .join("Library/Application Support");
    #[cfg(target_os = "windows")]
    let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("Missing LOCALAPPDATA")?);
    #[cfg(target_os = "linux")]
    let root = linux_data_root(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"))?;
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    let root: PathBuf = return Err("Native desktop saves require macOS, Windows, or Linux".into());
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

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn parse(args: &[&str]) -> Result<Options> {
        parse_args(args.iter().map(|arg| (*arg).to_owned()))
    }

    #[test]
    fn parse_args_accepts_window_present_trace_escape_and_fps_flags() {
        let opts = parse(&[
            "--fullscreen",
            "--present-mode",
            "mailbox",
            "--game-owns-escape",
            "--fps-overlay",
            "--trace",
            "digest",
        ])
        .unwrap();
        assert_eq!(opts.window_mode, WindowMode::Fullscreen);
        assert_eq!(opts.present_mode, PresentModeOption::Mailbox);
        assert!(opts.game_owns_escape);
        assert!(opts.fps_overlay);
        assert_eq!(opts.trace_mode, Some(TraceMode::Digest));

        let borderless = parse(&["--borderless", "--present-mode", "auto"]).unwrap();
        assert_eq!(borderless.window_mode, WindowMode::Borderless);
        assert_eq!(borderless.present_mode, PresentModeOption::Auto);
        assert_eq!(borderless.present_mode.as_str(), "auto");

        let immediate = parse(&["--present-mode", "immediate", "--trace", "none"]).unwrap();
        assert_eq!(immediate.present_mode, PresentModeOption::Immediate);
        assert_eq!(immediate.trace_mode, Some(TraceMode::None));
    }

    #[test]
    fn parse_args_rejects_conflicting_window_modes_and_invalid_values() {
        assert!(parse(&["--fullscreen", "--borderless"]).is_err());
        assert!(parse(&["--present-mode", "invalid"]).is_err());
        assert!(parse(&["--present-mode"]).is_err());
        assert!(parse(&["--trace", "verbose"]).is_err());
        assert!(parse(&["--trace"]).is_err());
    }

    #[test]
    fn linux_data_root_prefers_xdg_data_home_and_falls_back_to_home() {
        assert_eq!(
            linux_data_root(
                Some(OsString::from("/custom/xdg")),
                Some(OsString::from("/home/player"))
            )
            .unwrap(),
            PathBuf::from("/custom/xdg")
        );
        assert_eq!(
            linux_data_root(
                Some(OsString::from("")),
                Some(OsString::from("/home/player"))
            )
            .unwrap(),
            PathBuf::from("/home/player").join(".local/share")
        );
        assert_eq!(
            linux_data_root(None, Some(OsString::from("/home/player"))).unwrap(),
            PathBuf::from("/home/player").join(".local/share")
        );
        assert!(linux_data_root(None, None).is_err());
    }
}
