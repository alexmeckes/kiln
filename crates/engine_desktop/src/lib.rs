//! Bounded offline player packages, HTTP transport and application-scoped saves.
//!
//! Platform window dependencies belong to the binary. These contracts remain
//! testable on SDK hosts without WebKit, WebView2 or a display server.
#[cfg(feature = "capabilities")]
pub mod capabilities;
#[cfg(feature = "capture")]
pub mod lab_core;
#[cfg(feature = "capture")]
pub mod lab_tape;
#[cfg(feature = "player")]
pub mod native;
#[cfg(feature = "player")]
pub use engine_desktop_audio as native_audio;
#[cfg(feature = "capture")]
pub mod native_capture;
#[cfg(all(
    feature = "native",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
pub mod native_gamepad;
#[cfg(feature = "player")]
pub mod native_input;
#[cfg(any(feature = "capture", feature = "player"))]
pub mod native_ui;
mod package;
#[cfg(feature = "capabilities")]
pub mod screen_report;
mod server;
pub mod steam_host;
mod storage;

pub use engine_model::{LimitsPreset, ResourceLimits};
#[cfg(feature = "player")]
pub use package::verify_native_package;
pub use package::{
    DesktopConfig, DesktopPayload, RendererBackend, RestorePolicy, UiRaster, UiRasterFilter,
    UiRasterMode, VerifiedPackage, verify_package,
};
pub use server::{DesktopServer, serve};
pub use steam_host::{
    CoopLobbyHandoff, DesktopSteamHost, DesktopSteamTick, HostedCoopLobby, KILN_LOBBY_RELAY_KEY,
    KILN_LOBBY_ROOM_KEY, SteamLaunchConfig, SteamLaunchSource,
};
pub use storage::{SaveStore, SlotRevisionGuard, StorageRequest};

pub type Result<T> = std::result::Result<T, String>;

pub(crate) fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}
