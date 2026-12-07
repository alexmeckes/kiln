#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
fn main() {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    engine_desktop::native::main_entry(None);
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    panic!("Native desktop player currently requires macOS, Windows, or Linux");
}
