#[allow(dead_code)]
#[path = "support/network_lifecycle_fixture.rs"]
mod fixture;

/// The browser drives the same probe in stages so real byte preloading happens
/// between authoritative operations, rather than after a completed Rust tape.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub struct NetworkLifecycle(fixture::Lifecycle);

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
impl NetworkLifecycle {
    #[cfg_attr(
        target_arch = "wasm32",
        wasm_bindgen::prelude::wasm_bindgen(constructor)
    )]
    pub fn new() -> Result<NetworkLifecycle, String> {
        Ok(Self(fixture::Lifecycle::new()?))
    }
    pub fn bootstrap(&self) -> String {
        self.0.bootstrap().to_string()
    }
    pub fn travel(&mut self) -> Result<String, String> {
        Ok(self.0.travel()?.to_string())
    }
    pub fn restore(&mut self) -> Result<String, String> {
        Ok(self.0.restore()?.to_string())
    }
    pub fn return_world(&mut self) -> Result<String, String> {
        Ok(self.0.return_world()?.to_string())
    }
}
fn main() {
    println!("{}", fixture::run().expect("Combined network lifecycle"));
}
