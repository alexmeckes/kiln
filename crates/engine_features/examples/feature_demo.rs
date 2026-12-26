#[path = "conformance_demos/feature_demo.rs"]
mod demo_impl;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_feature_demo() -> String {
    demo_impl::run()
}

fn main() {
    println!("{}", run_feature_demo());
}
