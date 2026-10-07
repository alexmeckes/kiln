#[path = "support/root_motion_demo.rs"]
mod demo;
#[path = "support/root_motion_yaw_demo.rs"]
mod yaw_demo;

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_root_motion_demo() -> String {
    let execute = || -> Result<serde_json::Value, String> {
        let mut engine = demo::builder()?.build(demo::scene(), 31)?;
        let mut frames = vec![engine.snapshot()?];
        for (ticks, speed, upper) in [(1, 0., 0.), (3, 0.3, 0.7), (2, 1., 1.), (7, 0.6, 0.)] {
            engine.advance(ticks, demo::input(&[("speed", speed), ("upper", upper)]))?;
            frames.push(engine.snapshot()?);
        }
        engine.step(demo::input(&[("pause", 1.), ("speed", 1.)]))?;
        engine.advance(3, demo::input(&[("sample", 1.), ("speed", 0.25)]))?;
        frames.push(engine.snapshot()?);
        let checkpoint = serde_json::from_str(
            &serde_json::to_string(&engine.checkpoint()?).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        let finish = |engine: &mut engine_core::Engine| -> Result<(), String> {
            engine.step(demo::input(&[("seek", 1.), ("speed", 0.75), ("upper", 1.)]))?;
            engine.step(demo::input(&[("restart", 1.), ("speed", 0.25)]))?;
            engine.advance(19, demo::input(&[("resume", 1.), ("speed", 0.75)]))?;
            Ok(())
        };
        finish(&mut engine)?;
        let expected = engine.snapshot()?;
        engine.restore(checkpoint)?;
        finish(&mut engine)?;
        if engine.snapshot()? != expected {
            return Err("Root-motion checkpoint continuation differs".into());
        }
        frames.push(expected);
        let mut yaw = yaw_demo::builder()?.build(yaw_demo::scene(), 31)?;
        let mut yaw_frames = vec![yaw.snapshot()?];
        for (ticks, speed) in [(1, 1.), (7, 1.), (5, 0.35)] {
            yaw.advance(ticks, yaw_demo::input(&[("speed", speed)]))?;
            yaw_frames.push(yaw.snapshot()?);
        }
        yaw.step(yaw_demo::input(&[("pause", 1.), ("seek", 1.)]))?;
        yaw_frames.push(yaw.snapshot()?);
        let yaw_checkpoint = serde_json::from_str(
            &serde_json::to_string(&yaw.checkpoint()?).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        let finish_yaw = |engine: &mut engine_core::Engine| -> Result<(), String> {
            engine.step(yaw_demo::input(&[("sample", 1.), ("speed", 0.8)]))?;
            engine.step(yaw_demo::input(&[("restart", 1.)]))?;
            engine.advance(23, yaw_demo::input(&[("resume", 1.), ("speed", 0.8)]))?;
            Ok(())
        };
        finish_yaw(&mut yaw)?;
        let yaw_expected = yaw.snapshot()?;
        yaw.restore(yaw_checkpoint)?;
        finish_yaw(&mut yaw)?;
        if yaw.snapshot()? != yaw_expected {
            return Err("Yaw root-motion checkpoint continuation differs".into());
        }
        yaw_frames.push(yaw_expected);
        Ok(serde_json::json!({
            "catalog":engine.catalog(), "frames":frames, "checkpoint_roundtrip":true,
            "source_joint":demo::HIP, "unextracted_descendant":demo::HAND,
            "yaw": {"catalog":yaw.catalog(), "frames":yaw_frames, "checkpoint_roundtrip":true},
        }))
    };
    match execute() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}

fn main() {
    println!("{}", run_root_motion_demo());
}
