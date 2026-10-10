#[path = "support/character_motion_demo.rs"]
mod demo;

use engine_core::{Engine, InputState, Transform};
use engine_model::EntityDef;
use glam::Quat;
use serde_json::json;
use std::collections::BTreeMap;

fn execute(parented: bool) -> Result<serde_json::Value, String> {
    let mut scene = demo::scene();
    if parented {
        scene.entities.insert(
            demo::ANCHOR.into(),
            EntityDef {
                label: "Rotated positive-uniform nonphysical anchor".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [0., 0., 4.],
                        rotation: Quat::from_rotation_y(0.6).to_array(),
                        scale: [2.; 3],
                    }),
                )]),
            },
        );
        let player = scene.entities.get_mut(demo::PLAYER).unwrap();
        player.parent = Some(demo::ANCHOR.into());
        player.components.get_mut("engine.transform3d@1").unwrap()["scale"] =
            json!([0.4, 0.9, 0.4]);
        player.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
            json!([-1, 0.5, 0]);
    }
    let mut engine = demo::builder()?.build(scene, 73)?;
    let mut frames = vec![engine.snapshot()?];
    engine.advance(30, InputState::default())?;
    frames.push(engine.snapshot()?);
    for (ticks, x, z, turn) in [(60, 1., 0., 1.), (8, 1., 1., 0.), (20, -1., 0., -1.)] {
        engine.advance(ticks, demo::input(x, z, turn, false))?;
        frames.push(engine.snapshot()?);
    }
    engine.step(demo::input(0., 0., 1., true))?;
    engine.advance(6, demo::input(0., 1., 1., false))?;
    frames.push(engine.snapshot()?);
    let checkpoint = engine.checkpoint()?;
    let decoded =
        serde_json::from_str(&serde_json::to_string(&checkpoint).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let finish = |engine: &mut Engine| -> Result<(), String> {
        engine.advance(15, demo::input(0., 1., 1., false))?;
        engine.advance(
            55,
            InputState {
                actions: BTreeMap::from([("motion.skip".into(), 1.)]),
                messages: Vec::new(),
            },
        )?;
        Ok(())
    };
    finish(&mut engine)?;
    let expected = engine.snapshot()?;
    engine.restore(decoded)?;
    finish(&mut engine)?;
    if engine.snapshot()? != expected {
        return Err("Physical motion checkpoint continuation differs".into());
    }
    frames.push(expected);
    Ok(json!({
        "catalog": engine.catalog(),
        "frames": frames,
        "checkpoint": checkpoint,
        "checkpoint_roundtrip": true,
    }))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_character_motion_demo() -> String {
    let result = (|| -> Result<_, String> {
        Ok(json!({"root": execute(false)?, "parented": execute(true)?}))
    })();
    match result {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}

fn main() {
    println!("{}", run_character_motion_demo());
}
