#[path = "conformance_demos/interaction_patterns.rs"]
mod demo_impl;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_interaction_patterns() -> String {
    demo_impl::run()
}

fn main() {
    println!("{}", run_interaction_patterns());
}
