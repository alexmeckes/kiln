#[path = "support/blend_demo.rs"]
mod demo;
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_animation_blend_demo() -> String {
    let execute = |scene| -> Result<serde_json::Value, String> {
        let mut engine = demo::builder()?.build(scene, 29)?;
        let mut frames = vec![engine.snapshot()?];
        for (ticks, speed, upper) in [(1, 0., 0.), (3, 0.3, 0.7), (2, 1., 1.), (7, 0.6, 0.)] {
            engine.advance(
                ticks,
                demo::input(&[("speed", speed), ("upper", upper), ("additive", 0.65)]),
            )?;
            frames.push(engine.snapshot()?);
        }
        engine.step(demo::input(&[("pause", 1.), ("speed", 1.)]))?;
        engine.advance(4, demo::input(&[("upper", 1.)]))?;
        frames.push(engine.snapshot()?);
        let checkpoint = serde_json::from_str(
            &serde_json::to_string(&engine.checkpoint()?).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let finish = |engine: &mut engine_core::Engine| -> Result<(), String> {
            engine.step(demo::input(&[
                ("seek", 1.),
                ("speed", 0.25),
                ("upper", 1.),
                ("additive", 0.9),
            ]))?;
            engine.step(demo::input(&[
                ("restart", 1.),
                ("upper", 0.5),
                ("additive", 0.3),
            ]))?;
            engine.advance(
                19,
                demo::input(&[
                    ("resume", 1.),
                    ("speed", 0.75),
                    ("upper", 0.25),
                    ("additive", 0.8),
                ]),
            )?;
            Ok(())
        };
        finish(&mut engine)?;
        let expected = engine.snapshot()?;
        engine.restore(checkpoint)?;
        finish(&mut engine)?;
        if engine.snapshot()? != expected {
            return Err("Blend graph checkpoint continuation differs".into());
        }
        frames.push(expected);
        Ok(
            serde_json::json!({"catalog":engine.catalog(),"frames":frames,"checkpoint_roundtrip":true}),
        )
    };
    let both = || -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({
            "override": execute(demo::scene())?,
            "additive": execute(demo::additive_scene())?
        }))
    };
    match both() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_animation_blend_demo());
}
