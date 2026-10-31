//! Complete checkpoint and geometry update equivalence across native and Wasm.
use engine_core::{EngineBuilder, InputState, ProceduralMesh, SystemDescriptor};
use engine_model::Scene;
use serde_json::{Value, json};
const ID: &str = "dd000000-0000-4000-8000-000000000001";
fn report() -> Result<Value, String> {
    report_with_resolution(None)
}
fn report_with_resolution(resolution: Option<Value>) -> Result<Value, String> {
    report_with_material(resolution.map(|value| json!({"resolution":value})), None)
}
fn report_with_material(pipeline: Option<Value>, material: Option<Value>) -> Result<Value, String> {
    let mut source: Value = serde_json::from_str(include_str!(
        "../../../scripts/fixtures/procedural-triangle.scene.json"
    ))
    .map_err(|e| e.to_string())?;
    if let Some(pipeline) = pipeline {
        source["entities"][ID]["components"]["engine.render_pipeline@1"] = pipeline;
    }
    if let Some(material) = material {
        source["entities"][ID]["components"]["engine.material@1"] = material;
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
        json!({"size":[48,48],"fit":"integer","filter":"nearest","snap_camera":true,"subpixel_compensation":true,"overscan":1}),
        json!({"size":[64,48],"fit":"contain","filter":"linear","snap_camera":true,"subpixel_compensation":true,"overscan":4}),
        json!({"scale":0.5,"overscan":2}),
        json!({"size":[320,180],"filter":"nearest","fit":"integer","snap_camera":true}),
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
        if std::env::args().any(|arg| arg == "--post") {
            run_post_continuation()
        } else if std::env::args().any(|arg| arg == "--outline") {
            run_outline_continuation()
        } else if std::env::args().any(|arg| arg == "--toon") {
            run_toon_continuation()
        } else if std::env::args().any(|arg| arg == "--unlit") {
            run_unlit_continuation()
        } else if std::env::args().any(|arg| arg == "--resolution") {
            run_resolution_continuation()
        } else {
            run_procedural_geometry()
        }
    );
}

/// Material and post choices travel through the same complete snapshots and
/// restored moving geometry as the pre-existing fixture; no device state is saved.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_unlit_continuation() -> String {
    let result: Result<Vec<_>, String> = [
        ("pbr", "aces"),
        ("unlit", "aces"),
        ("unlit", "none"),
        ("pbr", "none"),
    ]
    .into_iter()
    .map(|(shading, tone)| {
        report_with_material(
            Some(json!({"post":{"tone_mapping":tone}})),
            Some(json!({"color":[0.02,0.25,0.8],"roughness":0.5,"metallic":0,"shading":shading})),
        )
    })
    .collect();
    match result {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}

/// Inline and asset-backed ramps are authored checkpoint data. This CPU proof
/// compares declarations and continuation; GPU fixtures separately admit pixels.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_toon_continuation() -> String {
    let cases = [
        json!({"thresholds":[0,0.5,1],"bands":[[0.02,0.04,0.08],[0.2,0.4,0.6],[0.8,0.9,1]]}),
        json!({"thresholds":[0,0.5],"bands":[[0.1,0.2,0.3],[0.8,0.7,0.6]],"texture_mode":"multiply","light_scale":0.5,"ambient_scale":0.25}),
        json!({"thresholds":[0,0.5,1],"palette":"a".repeat(64),"row":2,"row_offset":1}),
    ];
    let result: Result<Vec<_>, String> = cases.into_iter().map(|toon| {
        report_with_material(
            Some(json!({"post":{"tone_mapping":"none"}})),
            Some(json!({"color":[0.02,0.25,0.8],"roughness":0.5,"metallic":0,"shading":"toon","toon":toon})),
        )
    }).collect();
    match result {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}

/// Outline styles are checkpointed declarations; masks and derived GPU edges are not.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_outline_continuation() -> String {
    let cases = [(1, "opaque"), (2, "mask"), (4, "blend")];
    let result: Result<Vec<_>, String> = cases.into_iter().map(|(width, alpha)| {
        report_with_material(
            Some(json!({"resolution":{"size":[64,64],"filter":"nearest","snap_camera":true},"post":{"tone_mapping":"none"}})),
            Some(json!({"color":[0.02,0.25,0.8],"roughness":0.5,"metallic":0,"shading":"unlit","alpha_mode":alpha,"outline":{"color":[0.8,0.1,0.03],"width":width}})),
        )
    }).collect();
    match result {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}

/// Effect asset IDs, pass order and overrides survive complete checkpoint continuation.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_post_continuation() -> String {
    let result: Result<Vec<_>, String> = (1..=4).map(|count| {
        let effects: Vec<_> = (0..count).map(|index| json!({"program":format!("{index:064x}"),"parameters":{"offset":index as f32 / 16.}})).collect();
        report_with_material(Some(json!({"post":{"effects":effects},"resolution":{"size":[64,48]}})), None)
    }).collect();
    match result {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
