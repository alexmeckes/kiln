#![allow(dead_code)]
use engine_core::{EngineBuilder, InputState};
use engine_model::Scene;
use engine_physics2d::*;
use serde_json::{Value, json};
pub const BODY: &str = "77000000-0000-4000-8000-000000000002";
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(Physics2dPlugin)?;
    Ok(b)
}
pub fn scene() -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"77000000-0000-4000-8000-000000000000","label":"Lighting expansion fixture","entities":{
"77000000-0000-4000-8000-000000000001":{"label":"Light","parent":null,"components":{"engine.transform3d@1":{"translation":[-2,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.light2d@1":{"radius":8,"height":1,"soft_radius":0.5},"engine.light2d_environment@1":{"ambient":[0.02,0.02,0.02]}}},
"77000000-0000-4000-8000-000000000002":{"label":"Physical caster","parent":null,"components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[0.4,2,1]},"engine.rigid_body2d@1":{"kind":"kinematic","velocity":[0,1],"angular_velocity":0.4},"engine.collider2d@1":{"shape":"box"},"engine.collider_occluder2d@1":{}}},
"77000000-0000-4000-8000-000000000003":{"label":"Normal receiver","parent":null,"components":{"engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.sprite@1":{"texture":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","size":[10,8]},"engine.light2d_receiver@1":{"normal_texture":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}}
}})).unwrap()
}
pub fn run() -> Result<Value, String> {
    let source = scene();
    let mut engine = builder()?.build(source.clone(), 7)?;
    let initial = engine.snapshot()?;
    engine.advance(17, InputState::default())?;
    let saved = engine.checkpoint()?;
    let mut restored = engine.restored_candidate(saved.clone())?;
    if restored.checkpoint()? != saved {
        return Err("Lighting restore changed state".into());
    }
    let presentation = engine.presentation();
    if presentation != restored.presentation() {
        return Err("Lighting restore changed collider outline".into());
    }
    let index = presentation.iter().position(|e| e.id == BODY).unwrap();
    if presentation[index].light2d_occluder.is_none() {
        return Err("Missing physics-derived shadow".into());
    }
    if engine.world().scene()?.entities[BODY]
        .components
        .contains_key(engine_model::LIGHT2D_OCCLUDER)
    {
        return Err("Shadow projection polluted authored state".into());
    }
    for _ in 0..13 {
        engine.advance(1, InputState::default())?;
        restored.advance(1, InputState::default())?;
        if engine.snapshot()? != restored.snapshot()?
            || engine.checkpoint()? != restored.checkpoint()?
        {
            return Err("Lighting continuation diverged".into());
        }
    }
    Ok(
        json!({"scene":source,"initial":initial,"saved":saved,"presentation":presentation,"final":engine.snapshot()?,"final_checkpoint":engine.checkpoint()?}),
    )
}
