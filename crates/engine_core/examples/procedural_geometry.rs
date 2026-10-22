//! Complete checkpoint and geometry update equivalence across native and Wasm.
use engine_core::{EngineBuilder, InputState, ProceduralMesh, SystemDescriptor};
use engine_model::Scene;
use serde_json::{Value, json};
const ID: &str = "dd000000-0000-4000-8000-000000000001";
fn report() -> Result<Value, String> {
    let scene: Scene = serde_json::from_str(include_str!(
        "../../../scripts/fixtures/procedural-triangle.scene.json"
    ))
    .map_err(|e| e.to_string())?;
    let mut builder = EngineBuilder::new();
    builder.add_system(
        SystemDescriptor::new("geometry.update"),
        |world, context| {
            let mut mesh = world
                .get::<ProceduralMesh>(ID)
                .ok_or("Missing mesh")?
                .clone();
            mesh.vertices[1].position[0] = 1. + context.tick as f32 / 64.;
            world.insert(ID, mesh)
        },
    )?;
    let mut engine = builder.build(scene, 17)?;
    engine.advance(3, InputState::default())?;
    let saved = engine.checkpoint()?;
    let presentation = engine.presentation();
    let mut restored = engine.restored_candidate(saved.clone())?;
    if restored.presentation() != presentation || restored.checkpoint()? != saved {
        return Err("Geometry roundtrip diverged".into());
    }
    engine.advance(7, InputState::default())?;
    restored.advance(7, InputState::default())?;
    if restored.snapshot()? != engine.snapshot()?
        || restored.checkpoint()? != engine.checkpoint()?
    {
        return Err("Geometry continuation diverged".into());
    }
    Ok(
        json!({"checkpoint_roundtrip":true,"presentation":presentation,"saved":saved,"continued":engine.snapshot()?,"continued_checkpoint":engine.checkpoint()?,"continued_presentation":engine.presentation()}),
    )
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_procedural_geometry() -> String {
    match report() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_procedural_geometry());
}
