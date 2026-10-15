#[allow(dead_code)]
#[path = "../../engine_features/examples/support/advanced_pose.rs"]
mod pose;
#[path = "support/advanced_animation.rs"]
mod warp;
use engine_core::InputState;
use serde_json::{Value, json};
fn run() -> Result<Value, String> {
    let mut cases = Vec::new();
    for kind in ["body_rig", "body_graph", "surface"] {
        let source = if kind == "surface" {
            pose::surface_scene()
        } else {
            pose::body_scene(kind == "body_graph")
        };
        let build = || {
            if kind == "surface" {
                Ok(pose::surface_builder())
            } else {
                pose::fixture::builder()
            }
        };
        let mut e = build()?.build(source.clone(), 17)?;
        e.advance(7, InputState::default())?;
        let checkpoint = e.checkpoint()?;
        let cp =
            serde_json::from_str(&serde_json::to_string(&checkpoint).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        let mut restored = build()?.restore_checkpoint(source, cp)?;
        let mut frames = Vec::new();
        for tick in 0..35 {
            let input = match tick {
                4 => pose::fixture::input(&[("pause", 1.)]),
                5 => pose::fixture::input(&[("target", 0.8)]),
                8 => pose::fixture::input(&[("sample", 1.)]),
                12 => pose::fixture::input(&[("resume", 1.)]),
                _ => InputState::default(),
            };
            e.step(input.clone())?;
            restored.step(input)?;
            if e.checkpoint()? != restored.checkpoint()? {
                return Err(format!("{kind} continuation diverged"));
            }
            frames.push(e.snapshot()?);
        }
        cases.push(
            json!({"kind":kind,"checkpoint":checkpoint,"frames":frames,"final":e.checkpoint()?}),
        );
    }
    Ok(json!({"poses":cases,"warp":warp::conformance()?}))
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_advanced_animation() -> String {
    serde_json::to_string(&run().expect("advanced animation conformance")).unwrap()
}
fn main() {
    println!("{}", run_advanced_animation());
}
