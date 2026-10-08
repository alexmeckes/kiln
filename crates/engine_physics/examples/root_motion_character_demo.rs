#[path = "support/controller_character.rs"]
mod controller;
#[path = "support/root_motion_character.rs"]
mod fixture;

use engine_core::{Engine, InputState, Transform};
use engine_physics::{CharacterMotion, CharacterMotor};
use serde_json::{Value, json};

fn verify_visual_binding(engine: &Engine) -> Result<(), String> {
    if engine.world().get::<Transform>(fixture::RIG_OWNER) != Some(&fixture::rig_transform()) {
        return Err("The visual rig's local compensation changed".into());
    }
    let hip = engine.world().get::<Transform>(fixture::HIP).unwrap();
    // Y is deliberately unextracted and still belongs to the evaluated graph.
    if hip.translation[0] != 0. || hip.translation[2] != 0. || hip.rotation != [0., 0., 0., 1.] {
        return Err("Extracted translation or yaw remained on the visual joint".into());
    }
    Ok(())
}

/// Compare every complete snapshot and checkpoint of a restored continuation,
/// not just the final capsule position or an extracted presentation projection.
fn continuation(engine: &mut Engine, ticks: u64) -> Result<Value, String> {
    let checkpoint = serde_json::from_str(
        &serde_json::to_string(&engine.checkpoint()?).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let mut restored = engine.restored_candidate(checkpoint)?;
    let mut state_hashes = Vec::new();
    for tick in 0..ticks {
        let input = if tick < ticks / 2 {
            fixture::input(0.45, 0.75, 0.6)
        } else {
            InputState::default()
        };
        engine.step(input.clone())?;
        restored.step(input)?;
        let snapshot = engine.snapshot()?;
        if snapshot != restored.snapshot()? || engine.checkpoint()? != restored.checkpoint()? {
            return Err(format!(
                "Complete restored continuation differs at relative tick {tick}"
            ));
        }
        verify_visual_binding(engine)?;
        state_hashes.push(snapshot.state_hash);
    }
    Ok(
        json!({"ticks":ticks, "complete_states_and_checkpoints_equal":true, "state_hashes":state_hashes}),
    )
}

fn execute() -> Result<Value, String> {
    let mut engine = fixture::builder()?.build(fixture::scene(), 23)?;
    let mut frames = vec![engine.snapshot()?];
    engine.advance(60, InputState::default())?;
    frames.push(engine.snapshot()?);
    engine.advance(60, fixture::input(0., 1., 0.))?;
    let receipt = engine
        .world()
        .get::<CharacterMotion>(fixture::BODY)
        .unwrap()
        .receipt
        .as_ref()
        .unwrap();
    if !receipt.blocked
        || receipt.requested_displacement[2] >= -0.049
        || receipt.applied_displacement[2].abs() > 0.001
    {
        return Err("The sustained animated stride did not stop against the wall".into());
    }
    frames.push(engine.snapshot()?);
    let contact = continuation(&mut engine, 60)?;
    frames.push(engine.snapshot()?);
    let mut jump = fixture::input(0.3, 0.5, -0.4);
    jump.actions.insert("fixture.jump".into(), 1.);
    engine.step(jump)?;
    engine.advance(12, fixture::input(0.3, 0.5, -0.4))?;
    if engine
        .world()
        .get::<CharacterMotor>(fixture::BODY)
        .unwrap()
        .grounded
    {
        return Err("Expected an airborne save boundary".into());
    }
    frames.push(engine.snapshot()?);
    let airborne = continuation(&mut engine, 80)?;
    frames.push(engine.snapshot()?);
    let mut pause = fixture::input(1., 1., 1.);
    pause.actions.insert("fixture.pause".into(), 1.);
    engine.step(pause)?;
    engine.advance(8, fixture::input(1., 1., 1.))?;
    let receipt = engine
        .world()
        .get::<CharacterMotion>(fixture::BODY)
        .unwrap()
        .receipt
        .as_ref()
        .unwrap();
    if receipt.requested_displacement != [0.; 3] || receipt.delta_yaw != 0. {
        return Err("Paused graph supplied stale character intent".into());
    }
    frames.push(engine.snapshot()?);
    let mut resume = fixture::input(-0.5, 0.7, -0.6);
    resume.actions.insert("fixture.resume".into(), 1.);
    engine.advance(15, resume)?;
    verify_visual_binding(&engine)?;
    frames.push(engine.snapshot()?);
    Ok(json!({
        "catalog": engine.catalog(),
        "frames": frames,
        "final_checkpoint": engine.checkpoint()?,
        "continuations": {"blocked_contact":contact, "airborne":airborne},
        "controller": controller::exercise()?,
        "checks": ["wall_blocks_animated_stride", "historical_turn_receipts", "visual_local_compensation",
            "stripped_visual_root", "paused_zero_intent", "jump_gravity", "complete_checkpoint_continuations"]
    }))
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_root_motion_character_demo() -> String {
    match execute() {
        Ok(result) => json!({"ok":true, "result":result}).to_string(),
        Err(error) => json!({"ok":false, "error":error}).to_string(),
    }
}

fn main() {
    println!("{}", run_root_motion_character_demo());
}
