#[path = "support/fixture.rs"]
mod fixture;
use engine_core::InputState;

/// The same Rust workload executes natively and through wasm-bindgen. It includes
/// complete solver resources, contacts, rotating shapes and continuation after load.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_physics2d_demo() -> String {
    let execute = || -> Result<serde_json::Value, String> {
        let mut run = fixture::builder()?.build(fixture::scene(), 17)?;
        let mut samples = Vec::new();
        for tick in [0, 1, 30, 83, 180, 360] {
            run.advance(tick - run.world().tick() as u32, InputState::default())?;
            samples.push(
                serde_json::json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?}),
            );
        }
        let checkpoint = run.checkpoint()?;
        let parsed =
            serde_json::from_str(&serde_json::to_string(&checkpoint).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        let mut restored = fixture::builder()?.restore_checkpoint(fixture::scene(), parsed)?;
        run.advance(120, InputState::default())?;
        restored.advance(120, InputState::default())?;
        if run.snapshot()? != restored.snapshot()? || run.checkpoint()? != restored.checkpoint()? {
            return Err("2D physics checkpoint continuation mismatch".into());
        }
        let final_state = run.snapshot()?;
        if !final_state
            .events
            .iter()
            .any(|event| event.kind == "physics2d.collision.started")
            || !final_state
                .events
                .iter()
                .any(|event| event.kind == "physics2d.sensor.entered")
        {
            return Err("2D conformance did not exercise collision and sensor events".into());
        }
        Ok(
            serde_json::json!({"catalog":run.catalog(),"samples":samples,"continuation":final_state,"continuation_checkpoint":run.checkpoint()?,"checkpoint_roundtrip":true}),
        )
    };
    match execute() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    if std::env::args().any(|arg| arg == "--scene") {
        // Emit a draft for public Project authoring; never writes a scene itself.
        println!(
            "{}",
            serde_json::to_string_pretty(&fixture::scene()).unwrap()
        );
    } else {
        println!("{}", run_physics2d_demo());
    }
}
