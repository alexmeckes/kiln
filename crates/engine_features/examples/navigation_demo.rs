#[path = "conformance_demos/navigation_demo.rs"]
mod demo_impl;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation_demo() -> String {
    demo_impl::run()
}

fn main() {
    println!("{}", run_navigation_demo());
}
