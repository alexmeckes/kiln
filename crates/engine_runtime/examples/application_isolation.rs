//! Reuse the existing motion fixture to check generic and bundled compositions.
#[path = "../../engine_core/examples/support/motion.rs"]
mod motion;
use engine_core::{EngineBuilder, InputState, Plugin};
use engine_runtime::Simulation;
use serde_json::{Value, json};

fn factory() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    motion::MotionPlugin.build(&mut builder)?;
    Ok(builder)
}
fn has_arena(catalog: &Value) -> bool {
    catalog["components"]
        .as_object()
        .unwrap()
        .keys()
        .any(|key| key.starts_with("game."))
}
fn state(sim: &Simulation) -> Result<Value, String> {
    Ok(json!({"snapshot":sim.engine().snapshot()?,"checkpoint":sim.try_checkpoint()?}))
}
fn run() -> Result<Value, String> {
    let fallback = engine_runtime::application_catalog()?;
    assert_eq!(has_arena(&fallback), cfg!(feature = "bundled-arena"));
    assert!(!has_arena(&engine_model::default_registry().catalog()));
    engine_runtime::install_application(factory)?;
    let catalog = engine_runtime::application_catalog()?;
    assert!(!has_arena(&catalog));
    let scene = motion::scene(&factory()?)?;
    let mut sim = Simulation::new(scene.clone(), 7)?;
    let mut samples = vec![state(&sim)?];
    for _ in 0..5 {
        sim.engine_mut().step(InputState::default())?;
        samples.push(state(&sim)?);
    }
    let save = sim.save_game("isolation")?;
    let mut restored = Simulation::new(scene, 7)?;
    restored.load_game(save)?;
    assert_eq!(state(&sim)?, state(&restored)?);
    for _ in 0..7 {
        sim.engine_mut().step(InputState::default())?;
        restored.engine_mut().step(InputState::default())?;
        assert_eq!(state(&sim)?, state(&restored)?);
        samples.push(state(&sim)?);
    }
    assert_eq!(
        sim.engine()
            .world()
            .resource::<motion::MotionStats>()
            .unwrap()
            .steps,
        12
    );
    Ok(
        json!({"passed":true,"bundled_arena":cfg!(feature="bundled-arena"),"fallback_components":fallback["components"].as_object().unwrap().len(),"catalog":catalog,"samples":samples,"continuation_ticks":7}),
    )
}
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn run_fixture() -> Result<String, wasm_bindgen::JsValue> {
    run()
        .and_then(|value| serde_json::to_string(&value).map_err(|error| error.to_string()))
        .map_err(|error| wasm_bindgen::JsValue::from_str(&error))
}
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!(
        "{}",
        serde_json::to_string(&run().expect("Isolation fixture")).unwrap()
    );
}

// Wasm binary startup must not install the application before the exported
// fixture is called. Installation is deliberately once per runtime/thread.
#[cfg(target_arch = "wasm32")]
fn main() {}
