#[path = "support/behavior.rs"]
mod fixture;
use engine_features::*;
use serde_json::{Value, json};
fn run_dimension(two_dimensional: bool) -> Result<Value, String> {
    let scene = fixture::scene(two_dimensional);
    let mut engine = fixture::builder()?.build(scene, 73)?;
    let mut frames = vec![engine.snapshot()?];
    engine.step(fixture::input(true))?;
    frames.push(engine.snapshot()?);
    let queued = engine.checkpoint()?;
    engine.advance(4, fixture::input(true))?;
    let waiting = engine.checkpoint()?;
    engine = engine.edited_candidate(|world| {
        set_behavior_parameter(world, fixture::SWITCH, "delay", BehaviorValue::Integer(5))?;
        pause_behavior(world, fixture::SWITCH, true)
    })?;
    engine.advance(3, fixture::input(false))?;
    frames.push(engine.snapshot()?);
    let paused = engine.checkpoint()?;
    engine = engine.edited_candidate(|world| pause_behavior(world, fixture::SWITCH, false))?;
    engine.advance(8, fixture::input(false))?;
    let continued = engine.snapshot()?;
    engine.restore(paused.clone())?;
    engine = engine.edited_candidate(|world| pause_behavior(world, fixture::SWITCH, false))?;
    engine.advance(8, fixture::input(false))?;
    if engine.snapshot()? != continued {
        return Err("Paused behavior checkpoint diverged".into());
    }
    engine.restore(queued.clone())?;
    engine.advance(4, fixture::input(true))?;
    if engine.checkpoint()? != waiting {
        return Err("Behavior queued signal checkpoint diverged".into());
    }
    engine.advance(5, fixture::input(true))?;
    frames.push(engine.snapshot()?);
    let owner = inspect_behavior(engine.world(), fixture::SWITCH)?;
    if owner.state != "idle" || owner.transitions != 3 {
        return Err("Mechanism did not complete exactly one cycle".into());
    }
    Ok(
        json!({"dimension":if two_dimensional {"2d"} else {"3d"},"frames":frames,"queued":queued,"waiting":waiting,"paused":paused,"continued":continued,"checkpoint_roundtrip":true}),
    )
}
fn run() -> Result<Value, String> {
    let registry = BehaviorRegistry::builtin();
    let mut invalid = fixture::scene(false);
    invalid
        .entities
        .get_mut(fixture::SWITCH)
        .unwrap()
        .components
        .get_mut(BEHAVIOR)
        .unwrap()["states"][0]["transitions"][0]["to"] = json!("missing");
    let rejected = fixture::builder()?.build(invalid, 73).is_err();
    if !rejected {
        return Err("Invalid behavior graph was admitted".into());
    }
    Ok(
        json!({"registry":registry.descriptors(),"dimensions":[run_dimension(true)?,run_dimension(false)?],"invalid_graph_rejected":rejected}),
    )
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_behavior_demo() -> String {
    match run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_behavior_demo());
}
