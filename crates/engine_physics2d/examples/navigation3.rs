#[allow(dead_code)]
#[path = "support/navigation_dynamic2d.rs"]
mod carving;
#[allow(dead_code)]
#[path = "support/navigation_crowd2d.rs"]
mod crowd;
#[allow(dead_code)]
#[path = "support/navigation2d.rs"]
mod navigation_base;
#[allow(dead_code)]
#[path = "support/navigation3.rs"]
mod platforms;
fn run() -> Result<serde_json::Value, String> {
    let mut result = platforms::run()?;
    let cases = result["cases"].as_array_mut().unwrap();
    cases.push(carving::run()?);
    cases.push(crowd::run()?);
    Ok(result)
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation3() -> String {
    serde_json::to_string(&run().expect("navigation expansion proof")).unwrap()
}
fn main() {
    println!("{}", run_navigation3());
}
