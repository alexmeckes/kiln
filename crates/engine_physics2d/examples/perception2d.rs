#[path = "../../engine_features/examples/support/perception.rs"]
#[allow(dead_code)]
mod fixture;
use engine_core::Plugin;
fn builder() -> Result<engine_core::EngineBuilder, String> {
    let mut b = engine_core::EngineBuilder::new();
    engine_physics2d::Physics2dPlugin.build(&mut b)?;
    engine_features::FeaturesPlugin.build(&mut b)?;
    engine_features::PerceptionPlugin.build(&mut b)?;
    Ok(b)
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_perception() -> String {
    match builder().and_then(|b| fixture::physical_run(b, true)) {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_perception());
}
#[cfg(test)]
mod tests {
    #[test]
    fn physical_sight_and_saved_continuation() {
        super::fixture::physical_run(super::builder().unwrap(), true).unwrap();
    }
    #[test]
    fn masks_and_sensors() {
        super::fixture::physical_filters(super::builder, true);
    }
}
