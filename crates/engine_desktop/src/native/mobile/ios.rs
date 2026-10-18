//! UIKit paths and safe-area coordinates. No simulation or device callbacks here.
use crate::{Result, VerifiedPackage};
use std::path::{Path, PathBuf};
use winit::{dpi::PhysicalSize, event_loop::EventLoop, window::Window};

pub(super) struct Platform;
impl Platform {
    pub const RUNTIME: &'static str = "ios-native";
    pub const RETAIN_WINDOW: bool = true;

    pub fn root(&self) -> Result<PathBuf> {
        // iOS sets HOME to this application's private data container. Never put
        // mutable saves in the signed application bundle or the purgeable cache.
        Ok(
            PathBuf::from(std::env::var_os("HOME").ok_or("Missing iOS data container")?)
                .join("Library/Application Support/engine"),
        )
    }
    pub fn package(&self, _: &Path) -> Result<VerifiedPackage> {
        let executable = std::env::current_exe().map_err(|e| e.to_string())?;
        let resources = executable
            .parent()
            .ok_or("Missing app bundle")?
            .join("EngineContent");
        crate::verify_native_package(&resources.join("desktop.json"), &resources.join("player"))
    }
    pub fn event_loop(&self) -> Result<EventLoop<()>> {
        EventLoop::new().map_err(|e| e.to_string())
    }
    pub fn pixels(window: &Window) -> PhysicalSize<u32> {
        // Winit's iOS inner_size is the safe area, whereas the Metal layer and
        // touch coordinates span the full window. Pad only the UI, not the GPU.
        window.outer_size()
    }
    pub fn content_rect(&self, window: &Window) -> [i32; 4] {
        let inner = window.inner_position().unwrap_or_default();
        let outer = window.outer_position().unwrap_or_default();
        let size = window.inner_size();
        let x = inner.x - outer.x;
        let y = inner.y - outer.y;
        [x, y, x + size.width as i32, y + size.height as i32]
    }
}
