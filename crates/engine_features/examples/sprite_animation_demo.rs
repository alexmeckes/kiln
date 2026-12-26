#[path = "conformance_demos/sprite_animation_demo.rs"]
mod demo_impl;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_sprite_animation_demo() -> String {
    demo_impl::run()
}

fn main() {
    println!("{}", run_sprite_animation_demo());
}
