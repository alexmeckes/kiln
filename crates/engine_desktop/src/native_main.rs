#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
fn main() {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    engine_desktop::native::main_entry(None);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    panic!("Native desktop player currently requires macOS or Windows");
}
