#[path = "../../engine_features/examples/support/perception_budgeted.rs"]
mod fixture;
fn builder() -> Result<engine_core::EngineBuilder, String> {
    let mut builder = engine_core::EngineBuilder::new();
    builder.add_plugin(engine_physics2d::Physics2dPlugin)?;
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.add_plugin(engine_features::PerceptionPlugin)?;
    builder.add_plugin(engine_features::PerceptionBudgetedPlugin { sight_budget: 128 })?;
    builder.enable_player_controls("fixture.pause")?;
    Ok(builder)
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_perception_budgeted() -> String {
    match fixture::run(builder, true) {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_perception_budgeted());
}
#[cfg(test)]
mod tests {
    #[test]
    fn complete_physical_budgeted_sight_fixture() {
        super::fixture::run(super::builder, true).unwrap();
    }
}
