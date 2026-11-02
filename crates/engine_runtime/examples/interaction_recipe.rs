#[allow(dead_code)]
#[path = "support/interaction_recipe.rs"]
mod fixture;
#[path = "support/ui_focus_call.rs"]
mod ui_focus_call;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_interaction_recipe() -> String {
    serde_json::to_string(&fixture::run().expect("interaction fixture")).unwrap()
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub struct InteractionHarness {
    engine: engine_core::Engine,
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
impl InteractionHarness {
    #[cfg_attr(
        target_arch = "wasm32",
        wasm_bindgen::prelude::wasm_bindgen(constructor)
    )]
    pub fn new() -> Result<InteractionHarness, String> {
        Ok(Self {
            engine: fixture::builder()?.build(fixture::scene(), 71)?,
        })
    }
    pub fn map_input(&self, sample: &str) -> Result<String, String> {
        serde_json::to_string(&fixture::input(
            &self.engine,
            serde_json::from_str(sample).map_err(|e| e.to_string())?,
        )?)
        .map_err(|e| e.to_string())
    }
    pub fn step(&mut self, input: &str) -> Result<(), String> {
        self.engine
            .step(serde_json::from_str(input).map_err(|e| e.to_string())?)
    }
    pub fn view(&self) -> String {
        fixture::view(&self.engine).to_string()
    }
    pub fn scene_json(&self) -> Result<String, String> {
        serde_json::to_string(&self.engine.world().scene()?).map_err(|e| e.to_string())
    }
    pub fn checkpoint(&self) -> Result<String, String> {
        serde_json::to_string(&self.engine.checkpoint()?).map_err(|e| e.to_string())
    }
    pub fn restore(&mut self, json: &str) -> Result<(), String> {
        self.engine = fixture::builder()?.restore_checkpoint(
            fixture::scene(),
            serde_json::from_str(json).map_err(|e| e.to_string())?,
        )?;
        Ok(())
    }
    pub fn ui_layout(&self, json: &str) -> Result<String, String> {
        let q = serde_json::from_str(json).map_err(|e| e.to_string())?;
        serde_json::to_string(&engine_features::resolve_world_ui_layout(
            self.engine.world(),
            &q,
        )?)
        .map_err(|e| e.to_string())
    }
    pub fn ui_focus(&self, json: &str) -> Result<String, String> {
        ui_focus_call::ui_focus(json)
    }
    pub fn ui_font_data(&self, italic: bool) -> Vec<u8> {
        engine_features::ui_font_bytes(italic).to_vec()
    }
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--replay") {
        let tape: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(&args[2]).unwrap()).unwrap();
        println!("{}", fixture::replay(&tape).unwrap());
    } else {
        println!("{}", run_interaction_recipe());
    }
}
