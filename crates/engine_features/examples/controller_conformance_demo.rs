#[path = "support/controller_conformance.rs"]
mod fixture;
#[path = "support/presentation_surfaces.rs"]
mod surfaces;

fn live_continuation() -> Result<serde_json::Value, String> {
    let scene = fixture::live_scene();
    let inputs = fixture::tape();
    let mut engine = fixture::builder()?.build(scene.clone(), 43)?;
    let mut frames = vec![engine.snapshot()?];
    let mut checkpoints = Vec::new();
    for (index, input) in inputs.iter().enumerate() {
        engine.step(input.clone())?;
        frames.push(engine.snapshot()?);
        if [6, 7, 9, 12, 14, 20].contains(&(index + 1)) {
            checkpoints.push((index + 1, engine.checkpoint()?));
        }
    }
    for (cut, checkpoint) in &checkpoints {
        let mut restored = fixture::builder()?.build(scene.clone(), 43)?;
        restored.restore(
            serde_json::from_str(&serde_json::to_string(checkpoint).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?,
        )?;
        if restored.snapshot()? != frames[*cut] {
            return Err("Live fade immediate restore differs".into());
        }
        for (index, input) in inputs.iter().enumerate().skip(*cut) {
            restored.step(input.clone())?;
            if restored.snapshot()? != frames[index + 1] {
                return Err("Live fade continuation differs".into());
            }
        }
    }
    Ok(serde_json::json!({"frames":frames,"checkpoints":checkpoints,"exact_continuation":true}))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_controller_conformance() -> String {
    let execute = || -> Result<serde_json::Value, String> {
        let builder = fixture::builder()?;
        let mut engine = builder.build(fixture::scene(), 43)?;
        let inputs = fixture::tape();
        let mut frames = vec![engine.snapshot()?];
        let mut checkpoints = Vec::new();
        // Cuts cover a loop marker, interrupted fade, paused pending controls,
        // explicit sample/seek, phase handoff and the held one-shot endpoint.
        let cuts = [4, 6, 7, 9, 12, 14, 20, 26];
        for (index, input) in inputs.iter().enumerate() {
            engine.step(input.clone())?;
            frames.push(engine.snapshot()?);
            if cuts.contains(&(index + 1)) {
                checkpoints.push((index + 1, engine.checkpoint()?));
            }
        }
        let mut continuation_checks = Vec::new();
        for (cut, checkpoint) in &checkpoints {
            let roundtrip = serde_json::from_str(
                &serde_json::to_string(checkpoint).map_err(|error| error.to_string())?,
            )
            .map_err(|error| error.to_string())?;
            let mut restored = fixture::builder()?.build(fixture::scene(), 43)?;
            restored.restore(roundtrip)?;
            if restored.snapshot()? != frames[*cut] {
                return Err(format!("Controller immediate restore differs at cut {cut}"));
            }
            for (index, input) in inputs.iter().enumerate().skip(*cut) {
                restored.step(input.clone())?;
                if restored.snapshot()? != frames[index + 1] {
                    return Err(format!(
                        "Controller complete continuation differs at cut {cut}, tick {}",
                        index + 1
                    ));
                }
            }
            continuation_checks.push(
                serde_json::json!({"cut":cut,"compared_ticks":inputs.len()-cut,"passed":true}),
            );
        }
        let mut curved = fixture::builder()?.build(fixture::curved_scene(), 43)?;
        let mut curved_frames = vec![curved.snapshot()?];
        let mut curved_checkpoints = Vec::new();
        for tick in 1..=9 {
            curved.step(fixture::input(&[("speed", 1.)]))?;
            if tick == 1 {
                let output = curved
                    .world()
                    .get::<engine_features::RootMotionState>(fixture::OWNER)
                    .unwrap();
                let expected =
                    glam::Quat::from_rotation_y(0.4).conjugate() * glam::Vec3::new(0.3, 0., -0.3);
                if (glam::Vec3::from_array(output.delta) - expected).length() > 1.0e-6
                    || output.delta_yaw <= 0.
                {
                    return Err(
                        "Synchronized yaw interval did not retain its initial body frame".into(),
                    );
                }
            }
            curved_frames.push(curved.snapshot()?);
            if [1, 3, 4, 5].contains(&tick) {
                curved_checkpoints.push((tick, curved.checkpoint()?));
            }
        }
        for (cut, checkpoint) in &curved_checkpoints {
            let mut restored = fixture::builder()?.build(fixture::curved_scene(), 43)?;
            restored.restore(
                serde_json::from_str(
                    &serde_json::to_string(checkpoint).map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string())?,
            )?;
            if restored.snapshot()? != curved_frames[*cut] {
                return Err("Curved controller immediate restore differs".into());
            }
            for expected in curved_frames.iter().skip(cut + 1) {
                restored.step(fixture::input(&[("speed", 1.)]))?;
                if restored.snapshot()? != *expected {
                    return Err("Curved controller restored interval differs".into());
                }
            }
        }
        Ok(serde_json::json!({
            "live_fades":live_continuation()?,
            "ui_surfaces":surfaces::conformance()?,
            "catalog":engine.catalog(),
            "frames":frames,
            "checkpoints":checkpoints,
            "continuations":continuation_checks,
            "final_checkpoint":engine.checkpoint()?,
            "curved_yaw":{"frames":curved_frames,"checkpoints":curved_checkpoints,"checkpoint_roundtrip":true},
        }))
    };
    match execute() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}

fn main() {
    println!("{}", run_controller_conformance());
}
