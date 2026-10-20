#[path = "support/demo.rs"]
mod demo;
use engine_core::random::RandomStream;
use engine_core::{EngineWorld, InputState, SystemDescriptor, TickContext};
use serde::{Deserialize, Serialize};
#[derive(Clone, Serialize, Deserialize)]
struct RandomHud {
    stream: RandomStream,
    value: f32,
}
fn draw_random(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let hud = world.resource_mut::<RandomHud>().unwrap();
    hud.value = hud.stream.unit_f32();
    Ok(())
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_feature_demo() -> String {
    let execute = || -> Result<serde_json::Value, String> {
        let mut builder = demo::builder()?;
        builder.register_resource(
            "fixture.random@1",
            RandomHud {
                stream: RandomStream::seeded(17),
                value: 0.,
            },
            |hud| {
                if (0. ..1.).contains(&hud.value) {
                    Ok(())
                } else {
                    Err("Invalid random fraction".into())
                }
            },
        )?;
        builder.add_system(
            SystemDescriptor::new("fixture.random").before("features.ui"),
            draw_random,
        )?;
        let mut scene = demo::scene(&builder, true)?;
        let ui = scene
            .entities
            .get_mut(demo::ENTITY)
            .unwrap()
            .components
            .get_mut(engine_features::UI)
            .unwrap();
        ui["binding"] = serde_json::json!({"resource":"fixture.random@1","pointer":"/value","format":"Roll {value:.3}"});
        ui["anchor"] = serde_json::json!("top_center");
        let mut run = builder.build(scene, 17)?;
        run.advance(3, InputState::default())?;
        run.step(demo::input("pause"))?;
        run.step(demo::input("seek"))?;
        run.step(demo::input("play"))?;
        run.step(demo::input("score"))?;
        let checkpoint = run.checkpoint()?;
        run.advance(17, InputState::default())?;
        let expected = run.snapshot()?;
        run.restore(checkpoint)?;
        run.advance(17, InputState::default())?;
        if run.snapshot()? != expected {
            return Err("Feature checkpoint continuation differs".into());
        }
        Ok(
            serde_json::json!({"catalog":run.catalog(),"snapshot":expected,"checkpoint":run.checkpoint()?,"checkpoint_roundtrip":true}),
        )
    };
    match execute() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_feature_demo());
}
