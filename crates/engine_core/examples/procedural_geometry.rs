//! Complete checkpoint and geometry update equivalence across native and Wasm.
use engine_core::{EngineBuilder, InputState, ProceduralMesh, SystemDescriptor};
use engine_model::Scene;
use serde_json::{Value, json};
const ID: &str = "dd000000-0000-4000-8000-000000000001";
fn report() -> Result<Value, String> {
    report_with_resolution(None)
}
fn report_with_resolution(resolution: Option<Value>) -> Result<Value, String> {
    let mut source: Value = serde_json::from_str(include_str!(
        "../../../scripts/fixtures/procedural-triangle.scene.json"
    ))
    .map_err(|e| e.to_string())?;
    if let Some(resolution) = resolution {
        source["entities"][ID]["components"]["engine.render_pipeline@1"] =
            json!({"resolution":resolution});
    }
    let scene: Scene = serde_json::from_value(source).map_err(|e| e.to_string())?;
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
/// The same moving triangle proves authored sizing survives complete saves and
/// restored continuation; resolved device viewport sizes never enter the save.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_resolution_continuation() -> String {
    let cases = [
        json!({"scale":0.5}),
        json!({"size":[320,180],"filter":"nearest","fit":"integer"}),
        json!({"size":[160,120],"filter":"linear","fit":"contain","backdrop":[0.1,0.2,0.3]}),
    ];
    let reports: Result<Vec<_>, String> = cases
        .into_iter()
        .map(|value| {
            let policy: engine_model::RenderResolution =
                serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
            let mut report = report_with_resolution(Some(value))?;
            report["resolved_viewports"] = json!(
                [[320, 180], [1000, 700], [1, 1], [16384, 16384]]
                    .map(|surface| policy.resolve(surface))
            );
            Ok(report)
        })
        .collect();
    match reports {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!(
        "{}",
        if std::env::args().any(|arg| arg == "--resolution") {
            run_resolution_continuation()
        } else {
            run_procedural_geometry()
        }
    );
}
