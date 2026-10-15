#[allow(dead_code)]
#[path = "../../engine_runtime/examples/support/network_fixture.rs"]
mod fixture;
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    engine_runtime::install_application(fixture::builder).unwrap();
    engine_web::link_application();
}
fn main() {}
