#[path = "../../engine_features/examples/support/audio_physics.rs"]
mod fixture;
fn builder() -> Result<engine_core::EngineBuilder, String> {
    let mut b = engine_core::EngineBuilder::new();
    b.add_plugin(engine_features::FeaturesPlugin)?;
    b.add_plugin(engine_physics2d::Physics2dPlugin)?;
    fixture::configure(&mut b, true)?;
    Ok(b)
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_audio_occlusion() -> String {
    match builder().and_then(|b| fixture::run(b, true)) {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_audio_occlusion());
}
#[cfg(test)]
mod tests {
    #[test]
    fn sensors_masks_and_preview_scope() {
        super::fixture::check_filters(super::builder, true);
    }
    #[test]
    fn physical_occlusion_and_saved_continuation() {
        super::fixture::run(super::builder().unwrap(), true).unwrap();
    }
}
