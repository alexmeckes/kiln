//! Complete native/Wasm contract proof, independent of a game or GPU device.
use engine_core::{EngineBuilder, InputState};
use engine_model::Scene;
use serde_json::{Value, json};

fn report() -> Result<Value, String> {
    let scene: Scene = serde_json::from_value(json!({
        "schema_version":1,"id":"e4210000-0000-4000-8000-000000000000","label":"2D lighting contract",
        "entities":{
            "e4210000-0000-4000-8000-000000000001":{"label":"Parent","parent":null,"components":{
                "engine.transform3d@1":{"translation":[3,-2,0],"rotation":[0,0,0.24740396,0.9689124],"scale":[2,1.5,1]},
                "engine.light2d_environment@1":{"ambient":[0.03,0.04,0.05]}
            }},
            "e4210000-0000-4000-8000-000000000002":{"label":"Lamp and polygon","parent":"e4210000-0000-4000-8000-000000000001","components":{
                "engine.transform3d@1":{"translation":[1,2,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                "engine.light2d@1":{"radius":8,"intensity":2,"receiver_mask":5,"shadow_mask":2,"min_layer":-3,"max_layer":7},
                "engine.light2d_occluder@1":{"vertices":[[-0.2,-1],[0.2,-1],[0.2,1],[-0.2,1]],"mask":2}
            }},
            "e4210000-0000-4000-8000-000000000003":{"label":"Receiver","parent":null,"components":{
                "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                "engine.sprite@1":{"texture":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":[8,6],"layer":3},
                "engine.light2d_receiver@1":{"mask":4}
            }}
        }
    })).map_err(|e|e.to_string())?;
    let mut engine = EngineBuilder::new().build(scene, 17)?;
    engine.advance(3, InputState::default())?;
    let saved = engine.checkpoint()?;
    let presented = engine.presentation();
    let mut restored = engine.restored_candidate(saved.clone())?;
    if restored.presentation() != presented || restored.checkpoint()? != saved {
        return Err("Lighting checkpoint roundtrip changed presentation or state".into());
    }
    engine.advance(7, InputState::default())?;
    restored.advance(7, InputState::default())?;
    if restored.snapshot()? != engine.snapshot()?
        || restored.checkpoint()? != engine.checkpoint()?
    {
        return Err("Lighting continuation diverged".into());
    }
    let lamp = &presented[1];
    let vertices = engine_model::lighting2d_occluder_vertices(
        lamp.light2d_occluder
            .as_ref()
            .ok_or("Missing occluder projection")?,
        lamp.world_matrix.ok_or("Missing composed matrix")?,
    )?;

    Ok(
        json!({"checkpoint_roundtrip":true,"presentation":presented,"world_polygon":vertices,"checkpoint":saved,"continued":engine.snapshot()?,"continued_checkpoint":engine.checkpoint()?}),
    )
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_lighting2d() -> String {
    match report() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_lighting2d());
}

#[cfg(test)]
mod tests {
    #[test]
    fn lighting_checkpoint_and_continuation_are_complete() {
        let report = super::report().unwrap();
        assert_eq!(report["checkpoint_roundtrip"], true);
    }
}
