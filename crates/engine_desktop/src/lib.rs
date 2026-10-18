//! Bounded offline player packages, HTTP transport and application-scoped saves.
//!
//! Platform window dependencies belong to the binary. These contracts remain
//! testable on SDK hosts without WebKit, WebView2 or a display server.
#[cfg(all(feature = "native", any(target_os = "macos", target_os = "windows")))]
pub mod native;
#[cfg(all(feature = "native", any(target_os = "macos", target_os = "windows")))]
pub mod native_audio;
#[cfg(all(feature = "native", any(target_os = "macos", target_os = "windows")))]
pub mod native_input;
#[cfg(all(feature = "native", any(target_os = "macos", target_os = "windows")))]
pub mod native_ui;
mod package;
mod server;
mod storage;

#[cfg(feature = "native")]
pub use package::verify_native_package;
pub use package::{
    DesktopConfig, DesktopPayload, RendererBackend, VerifiedPackage, verify_package,
};
pub use server::{DesktopServer, serve};
pub use storage::{SaveStore, SlotRevisionGuard, StorageRequest};

pub type Result<T> = std::result::Result<T, String>;

pub(crate) fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}
