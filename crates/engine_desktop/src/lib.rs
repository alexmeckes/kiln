//! Bounded offline player packages, HTTP transport and application-scoped saves.
//!
//! Platform window dependencies belong to the binary. These contracts remain
//! testable on SDK hosts without WebKit, WebView2 or a display server.
mod package;
mod server;
mod storage;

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
