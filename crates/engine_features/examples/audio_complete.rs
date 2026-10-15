#[allow(dead_code)]
#[path = "support/audio_expansion.rs"]
mod base;
use engine_core::Transform;
use engine_features::*;
use engine_model::EntityDef;
use serde_json::json;
use std::collections::BTreeMap;
fn proof() -> Result<serde_json::Value, String> {
    let mut scene = base::scene();
    let mixer = scene
        .entities
        .get_mut(base::MIXER)
        .unwrap()
        .components
        .get_mut(AUDIO_MIXER)
        .unwrap();
    mixer["cues"]["varied"]["spatial"]["room_mask"] = json!(1);
    mixer["cues"]["slow"]["speed"] = json!(2.);
    mixer["cues"]["fast"]["speed"] = json!(0.5);
    mixer["cues"]["fast"]["dsp"] = json!({"reverb":{"impulse":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}});
    mixer["cues"]["fast"]["concurrency"] = json!(1);
    mixer["cues"]["varied"]["concurrency"] = json!(7);
    scene.entities.insert(
        "78000000-0000-4000-8000-000000000004".into(),
        EntityDef {
            label: "Room".into(),
            parent: None,
            components: BTreeMap::from([
                (AUDIO_ROOM.into(), json!(AudioRoom::default())),
                (engine_model::TRANSFORM.into(), json!(Transform::default())),
            ]),
        },
    );
    let mut engine = base::builder()?.build(scene, 11)?;
    let initial = extract_audio_mix(engine.world())?;
    engine.advance(3, Default::default())?;
    let save = engine.checkpoint()?;
    let mut restored = engine.restored_candidate(save.clone())?;
    let mut samples = vec![];
    for action in ["pause", "", "resume", "move", "mask", "", "", "", ""] {
        engine.step(base::input(action))?;
        restored.step(base::input(action))?;
        let checkpoint = engine.checkpoint()?;
        let mix = extract_audio_mix(engine.world())?;
        if checkpoint != restored.checkpoint()? || mix != extract_audio_mix(restored.world())? {
            return Err("Expanded audio saved continuation diverged".into());
        }
        samples.push(json!({"checkpoint":checkpoint,"mix":mix}));
    }
    Ok(json!({"ok":true,"initial":initial,"save":save,"samples":samples}))
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_audio_complete() -> String {
    serde_json::to_string(&proof().unwrap()).unwrap()
}
fn main() {
    println!("{}", run_audio_complete());
}
