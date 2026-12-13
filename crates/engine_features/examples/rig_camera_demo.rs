#[path = "support/rig_demo.rs"]
mod demo;
use engine_core::{Engine, InputState, Snapshot};

fn checked_snapshot(run: &Engine) -> Result<Snapshot, String> {
    let hash = run.state_hash()?;
    let snapshot = run.snapshot()?;
    if hash != snapshot.state_hash {
        return Err(format!(
            "Rig digest disagrees with snapshot at tick {}",
            run.tick()
        ));
    }
    Ok(snapshot)
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_rig_camera_demo() -> String {
    let execute = || -> Result<serde_json::Value, String> {
        let builder = demo::builder()?;
        let mut scene = demo::scene(&builder)?;
        let camera = scene
            .entities
            .get_mut(demo::CAMERA)
            .unwrap()
            .components
            .get_mut(engine_features::FOLLOW_CAMERA)
            .unwrap();
        camera["projection"] = serde_json::json!("orthographic");
        camera["ortho_height"] = serde_json::json!(15.);
        let mut run = builder.build(scene, 29)?;
        let mut frames = vec![checked_snapshot(&run)?];
        run.step(demo::input(&[("run", 1.), ("move", 1.), ("orbit", 1.)]))?;
        run.advance(
            2,
            demo::input(&[("move", 1.), ("orbit", 0.7), ("pitch", -0.3)]),
        )?;
        frames.push(checked_snapshot(&run)?);
        // Interrupt an unfinished fade; its captured pose is checkpointed.
        run.step(demo::input(&[("strike", 1.)]))?;
        let checkpoint = serde_json::from_str(
            &serde_json::to_string(&run.checkpoint()?).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        run.advance(9, demo::input(&[("move", 0.5), ("orbit", -0.7)]))?;
        let expected = checked_snapshot(&run)?;
        run.restore(checkpoint)?;
        run.advance(9, demo::input(&[("move", 0.5), ("orbit", -0.7)]))?;
        if checked_snapshot(&run)? != expected {
            return Err("Rig/camera checkpoint continuation differs".into());
        }
        frames.push(expected);
        run.step(demo::input(&[("run", 1.)]))?;
        run.step(demo::input(&[("pause", 1.)]))?;
        run.advance(3, InputState::default())?;
        run.step(demo::input(&[("seek", 1.)]))?;
        run.step(demo::input(&[("resume", 1.)]))?;
        run.advance(50, demo::input(&[("pitch", 1.), ("orbit", 1.)]))?;
        frames.push(checked_snapshot(&run)?);
        run.step(demo::input(&[("remove_target", 1.)]))?;
        run.advance(2, demo::input(&[("orbit", 1.)]))?;
        frames.push(checked_snapshot(&run)?);
        Ok(serde_json::json!({
            "catalog":run.catalog(),"frames":frames,
            "final_camera":engine_features::follow_camera_view(run.world())?,
            "checkpoint_roundtrip":true
        }))
    };
    match execute() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_rig_camera_demo());
}
