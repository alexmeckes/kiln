#[path = "conformance_demos/controller_conformance_demo.rs"]
mod demo_impl;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_controller_conformance() -> String {
    demo_impl::run()
}

fn main() {
    println!("{}", run_controller_conformance());
}
