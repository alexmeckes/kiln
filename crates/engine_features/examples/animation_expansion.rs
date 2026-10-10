//! Independent engine contracts: sampled pose modifiers, explicit blended event
//! streams and mesh weight playback. No game rules or renderer are involved.
#[allow(dead_code)]
#[path = "support/controller_conformance.rs"]
mod controller;
#[allow(dead_code)]
#[path = "support/ik_demo.rs"]
mod ik;
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;
const MESH: &str = "7d000000-0000-4000-8000-000000000001";
const CONSTRAINT: &str = "7d000000-0000-4000-8000-000000000002";
fn source(graph: bool) -> Scene {
    let mut scene = ik::scene(graph);
    scene.entities.get_mut(ik::IK).unwrap().components.insert(
        FOOT_PLANT.into(),
        json!({"contact":[3,2,0],"generation":0,"blend_ticks":4}),
    );
    scene.entities.insert(CONSTRAINT.into(),EntityDef{label:"Tip orientation".into(),parent:None,components:BTreeMap::from([(JOINT_CONSTRAINT.into(),json!({"rig":ik::RIG_ID,"joint":ik::TIP,"order":0,"kind":{"kind":"copy_rotation","target":ik::TARGET},"weight":0.7,"enabled":true}))])});
    scene.entities.insert(MESH.into(),EntityDef{label:"Weight animation".into(),parent:None,components:BTreeMap::from([
        ("engine.transform3d@1".into(),json!(Transform::default())),("engine.mesh@1".into(),json!({"asset":"a".repeat(64),"node_index":0})),(engine_core::MORPH_WEIGHTS.into(),json!({"weights":[0,0]})),
        (MORPH_ANIMATION.into(),json!({"rest_weights":[0,0],"autoplay":"face","clips":{
            "face":{"duration_ticks":10,"looped":true,"keys":[{"tick":0,"value":[0,0]},{"tick":10,"value":[0.8,-0.3]}]},
            "blink":{"duration_ticks":8,"looped":false,"keys":[{"tick":0,"value":[0,1]},{"tick":8,"value":[0,0]}]}
        }}))
    ])});
    scene
}
fn builder() -> Result<EngineBuilder, String> {
    let mut b = ik::builder()?;
    for name in [
        "foot_release",
        "foot_capture",
        "morph_fade",
        "morph_seek",
        "morph_pause",
        "morph_resume",
    ] {
        b.register_action(name, "Animation contract control", 0., 1.)?;
    }
    b.add_system(
        SystemDescriptor::new("animation.contract_controls")
            .before("ik.controls")
            .before("features.morph_animation"),
        |world, c| {
            if c.input.action("foot_release") > 0. {
                world.get_mut::<FootPlant>(ik::IK).unwrap().contact = None;
            }
            if c.input.action("foot_capture") > 0. {
                let foot = world.get_mut::<FootPlant>(ik::IK).unwrap();
                foot.contact = Some([3.3, 2., 0.]);
                foot.generation += 1;
            }
            if c.input.action("morph_fade") > 0. {
                play_morph_animation(world, MESH, "blink", 5, true)?;
            }
            if c.input.action("morph_seek") > 0. {
                seek_morph_animation(world, MESH, 3)?;
            }
            if c.input.action("morph_pause") > 0. {
                pause_morph_animation(world, MESH)?;
            }
            if c.input.action("morph_resume") > 0. {
                resume_morph_animation(world, MESH)?;
            }
            Ok(())
        },
    )?;
    Ok(b)
}
fn input(tick: u32) -> InputState {
    let mut actions = vec![("move_owner", 0.002), ("target", 0.8)];
    match tick {
        6 => actions.push(("morph_fade", 1.)),
        8 => actions.push(("foot_release", 1.)),
        11 => actions.push(("pause", 1.)),
        13 => actions.push(("foot_capture", 1.)),
        14 => actions.push(("sample", 1.)),
        17 => actions.push(("resume", 1.)),
        21 => actions.push(("morph_fade", 1.)),
        22 => actions.push(("morph_pause", 1.)),
        25 => actions.push(("morph_seek", 1.)),
        28 => actions.push(("morph_resume", 1.)),
        34 => actions.push(("foot_release", 1.)),
        39 => actions.push(("foot_capture", 1.)),
        _ => {}
    }
    ik::input(&actions)
}
fn run() -> Result<Value, String> {
    let mut workloads = Vec::new();
    for graph in [false, true] {
        let mut engine = builder()?.build(source(graph), 29)?;
        let mut samples = Vec::new();
        for tick in 0..24 {
            if [0, 1, 7, 9, 12, 15, 18, 23].contains(&tick) {
                samples
                    .push(json!({"snapshot":engine.snapshot()?,"checkpoint":engine.checkpoint()?}));
            }
            engine.step(input(tick))?;
        }
        let save = serde_json::from_str(
            &serde_json::to_string(&engine.checkpoint()?).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let mut restored = builder()?.restore_checkpoint(source(graph), save)?;
        for tick in 24..70 {
            engine.step(input(tick))?;
            restored.step(input(tick))?;
            if engine.checkpoint()? != restored.checkpoint()? {
                return Err("Animation expansion restore mismatch".into());
            }
        }
        workloads.push(json!({"graph":graph,"samples":samples,"continuation":engine.snapshot()?,"checkpoint":engine.checkpoint()?}));
    }
    let mut scene = controller::scene();
    scene
        .entities
        .get_mut(controller::OWNER)
        .unwrap()
        .components
        .get_mut(ANIMATION_CONTROLLER)
        .unwrap()["states"]["move"]["events"] = json!({"kind":"sources","sources":[{"leaf":"short","condition":null},{"leaf":"long","condition":{"parameter":"speed","op":"gt","value":0.5}}],"deduplicate_markers":true});
    let mut engine = controller::builder()?.build(scene.clone(), 23)?;
    let mut samples = Vec::new();
    for tick in 0..15 {
        engine.step(controller::input(&[(
            "speed",
            if tick < 8 { 1. } else { 0. },
        )]))?;
        samples.push(json!({"snapshot":engine.snapshot()?,"checkpoint":engine.checkpoint()?}));
    }
    let mut restored = controller::builder()?.restore_checkpoint(scene, engine.checkpoint()?)?;
    for _ in 0..16 {
        let i = controller::input(&[("speed", 1.)]);
        engine.step(i.clone())?;
        restored.step(i)?;
        if engine.checkpoint()? != restored.checkpoint()? {
            return Err("Event-stream restore mismatch".into());
        }
    }
    Ok(
        json!({"catalog":engine.catalog(),"modifiers":workloads,"events":{"samples":samples,"continuation":engine.snapshot()?,"checkpoint":engine.checkpoint()?}}),
    )
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_animation_expansion() -> String {
    match run() {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_animation_expansion());
}
