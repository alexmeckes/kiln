#[path = "conformance_demos/audio_mixer_demo.rs"]
mod demo_impl;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_audio_mixer_demo() -> String {
    demo_impl::run()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_audio_bundles() -> String {
    demo_impl::run_bundles()
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!(
        "{}",
        if std::env::args().any(|a| a == "--bundles") {
            run_audio_bundles()
        } else {
            run_audio_mixer_demo()
        }
    );
}

#[cfg(target_arch = "wasm32")]
fn main() {}
