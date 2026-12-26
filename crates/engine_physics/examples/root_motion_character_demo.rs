#[path = "conformance_demos/root_motion_character_demo.rs"]
mod demo_impl;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_root_motion_character_demo() -> String {
    demo_impl::run()
}

fn main() {
    println!("{}", run_root_motion_character_demo());
}
