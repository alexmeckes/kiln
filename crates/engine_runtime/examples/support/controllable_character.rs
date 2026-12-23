//! A character, camera, HUD and wall: bounded engine proof, not a game.
#![allow(dead_code)]
use engine_core::{Engine, EngineBuilder, InputState, Transform};
use engine_features::{InputMap, InputSample, SpriteAnimationState, UiState};
use engine_runtime::recipes::*;
use serde_json::{Value, json};
pub const ACTOR: &str = "ca200000-0000-4000-8000-000000000001";
pub const VISUAL: &str = "ca200000-0000-4000-8000-000000000002";
pub const CAMERA: &str = "ca200000-0000-4000-8000-000000000003";
pub const HUD: &str = "ca200000-0000-4000-8000-000000000004";
pub fn options() -> CharacterRecipeOptions {
    serde_json::from_str(include_str!(
        "../../../../scripts/fixtures/controllable-character-options.json"
    ))
    .unwrap()
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.enable_player_controls("pause")?;
    b.add_plugin(engine_physics2d::Physics2dPlugin)?;
    b.add_plugin(engine_features::FeaturesPlugin)?;
    b.add_plugin(ControllableCharacterPlugin)?;
    Ok(b)
}
pub fn scene() -> engine_model::Scene {
    let mut entities = prepare_character_entities(&options(), "pause").unwrap();
    entities.insert("ca200000-0000-4000-8000-000000000005".into(),serde_json::from_value(json!({"label":"Wall","components":{
        "engine.transform3d@1":Transform {translation:[2.,0.,0.],scale:[0.2,20.,1.],..Default::default()},
        "engine.rigid_body2d@1":{"kind":"fixed"},"engine.collider2d@1":{"shape":"box"}
    }})).unwrap());
    engine_model::Scene {
        schema_version: 1,
        id: "ca200000-0000-4000-8000-000000000000".into(),
        label: "Controllable character fixture".into(),
        entities,
    }
}
fn input(e: &Engine, keys: &[&str]) -> InputState {
    engine_features::map_input(
        e.world().get::<InputMap>(ACTOR).unwrap(),
        &InputSample {
            keys: keys.iter().map(|k| (*k).into()).collect(),
            ..Default::default()
        },
    )
    .unwrap()
}
fn step(e: &mut Engine, keys: &[&str]) -> Result<(), String> {
    let i = input(e, keys);
    e.step(i)
}
fn check(ok: bool, msg: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(msg.into()) }
}
fn position(e: &Engine) -> [f32; 3] {
    e.world().get::<Transform>(ACTOR).unwrap().translation
}
fn clip(e: &Engine) -> &str {
    &e.world().get::<SpriteAnimationState>(VISUAL).unwrap().clip
}
pub fn run() -> Result<Value, String> {
    let source = scene();
    let mut e = builder()?.build(source.clone(), 71)?;
    let initial = e.checkpoint()?;
    step(&mut e, &["KeyD", "KeyW"])?;
    let p = position(&e);
    check(
        (p[0] * p[0] + p[1] * p[1]).sqrt() <= 3. / 60. + 0.000001,
        "Diagonal input exceeded controller speed",
    )?;
    check(
        clip(&e) == "move",
        "Actual motion did not select movement clip",
    )?;
    check(
        e.world().get::<Transform>(CAMERA).unwrap().translation[..2] == p[..2],
        "Camera did not follow completed motion",
    )?;
    let moving = e.checkpoint()?;
    // Drive into a wall, then require actual stopped motion to select idle.
    for _ in 0..60 {
        step(&mut e, &["KeyD"])?;
    }
    check(
        position(&e)[0] < 1.5 && clip(&e) == "idle",
        "Wall collision or blocked idle selection failed",
    )?;
    let blocked = e.checkpoint()?;
    step(&mut e, &["Escape"])?;
    let paused = e.checkpoint()?;
    let frozen_tick = e.tick();
    step(&mut e, &["KeyA"])?;
    check(
        e.tick() == frozen_tick
            && position(&e)
                == position(&builder()?.restore_checkpoint(source.clone(), paused.clone())?),
        "Pause advanced movement or time",
    )?;
    // Save through JSON, including the released pause latch, and resume both.
    let saved = e.checkpoint()?;
    let mut restored = builder()?.restore_checkpoint(
        source.clone(),
        serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap(),
    )?;
    for keys in [
        &["Escape"][..],
        &["KeyR", "KeyD"],
        &["KeyR"],
        &[],
        &["KeyR"],
        &[],
        &["KeyA"],
    ] {
        for runtime in [&mut e, &mut restored] {
            step(runtime, keys)?;
        }
        check(
            e.checkpoint()? == restored.checkpoint()?,
            "Saved pause/respawn continuation diverged",
        )?;
        if keys.contains(&"KeyR") && !keys.contains(&"KeyD") {
            check(
                position(&e)[..2] == [0., 0.],
                "Respawn failed to stop motor intent",
            )?;
        }
    }
    check(
        e.world().resource::<CharacterState>().unwrap().respawns == 2,
        "Held respawn repeated or release failed to rearm",
    )?;
    check(
        e.world().get::<UiState>(HUD).unwrap().text == "Respawns: 2",
        "HUD binding did not resolve state",
    )?;
    check(
        position(&e)[0] < 0.,
        "Input did not resume after restore/respawn",
    )?;
    // Retaining the held respawn edge must not respawn twice after save/restore.
    step(&mut e, &["KeyR"])?;
    let held = e.checkpoint()?;
    let mut held_restore = builder()?.restore_checkpoint(source, held.clone())?;
    for runtime in [&mut e, &mut held_restore] {
        step(runtime, &["KeyR", "KeyD"])?;
    }
    check(
        e.checkpoint()? == held_restore.checkpoint()?
            && e.world().resource::<CharacterState>().unwrap().respawns == 3
            && position(&e)[0] > 0.,
        "Saved held respawn edge was lost",
    )?;
    Ok(
        json!({"passed":true,"initial":initial,"moving":moving,"blocked":blocked,"paused":paused,"saved":saved,"held":held,"final":e.checkpoint()?,"snapshot":e.snapshot()?,"checks":["mapped input and diagonal speed","physical wall and blocked idle","completed-motion camera","pause and JSON save continuation","edge-triggered respawn without solver writes","resource HUD","held edge restoration"]}),
    )
}
