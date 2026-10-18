//! UIKit's event loop must run on the executable's main thread.
fn main() {
    #[cfg(target_os = "ios")]
    engine_desktop::native::mobile::ios_entry(None);
    #[cfg(not(target_os = "ios"))]
    panic!("Build engine-ios for an iOS target");
}
