use engine_core::{EngineBuilder, InputState};
use serde_json::json;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_environment() -> String {
    let scene=serde_json::from_value(json!({"schema_version":1,"id":"e7500000-0000-4000-8000-000000000000","label":"Image lighting registry fixture","entities":{
        "e7500000-0000-4000-8000-000000000001":{"label":"Environment","components":{"engine.environment_lighting@1":{"texture":"a".repeat(64),"intensity":2.,"rotation":0.4}}},
        "e7500000-0000-4000-8000-000000000002":{"label":"Probe and lit object","components":{"engine.transform3d@1":{"translation":[1,2,3],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.shape@1":{"kind":"box","color":[1,1,1]},"engine.reflection_probe@1":{"texture":"b".repeat(64),"priority":3,"radius":8},"engine.lightmap@1":{"texture":"c".repeat(64),"transform":{"offset":[0.1,0.2],"scale":[0.5,0.5]}}}}
    }})).unwrap();
    let mut engine = EngineBuilder::new().build(scene, 17).unwrap();
    engine.advance(3, InputState::default()).unwrap();
    let saved = engine.checkpoint().unwrap();
    let mut restored = engine.restored_candidate(saved.clone()).unwrap();
    engine.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    serde_json::to_string(&json!({"saved":saved,"final":engine.checkpoint().unwrap(),"presentation":engine.presentation()})).unwrap()
}
fn main() {
    println!("{}", run_environment());
}
