//! Controller transitions share the existing capsule bridge without new movement authority.
use super::fixture;

use engine_core::{Engine, InputState, SystemDescriptor, Transform};
use engine_features::{
    ANIMATION_BLEND_GRAPH, ANIMATION_CONTROLLER, AnimationControllerState, RootMotionState,
    pause_animation_controller, resume_animation_controller,
};
use engine_physics::{CharacterMotion, CharacterRootMotionState};
use serde_json::{Value, json};

fn engine() -> Result<Engine, String> {
    let mut scene = fixture::scene();
    let components = &mut scene
        .entities
        .get_mut(fixture::RIG_OWNER)
        .unwrap()
        .components;
    let graph = components.remove(ANIMATION_BLEND_GRAPH).unwrap();
    components.insert(ANIMATION_CONTROLLER.into(), json!({
        "initial":"hold", "graphs":{
            "travel":graph,
            "hold":{"root":"idle","nodes":{"idle":{"kind":"clip","clip":"idle"}}}
        },
        "states":{
            "travel":{"graph":"travel","sync_groups":[{"leader":"turn_left","followers":["forward"]}],"events":{"kind":"none"}},
            "hold":{"graph":"hold","events":{"kind":"none"}}
        },
        "transitions":[
            {"from":"*","to":"travel","priority":1,"conditions":[{"parameter":"forward","op":"gt","value":0.1}],"blend_ticks":8,"interruptible":true,"sync":{"kind":"restart"}},
            {"from":"*","to":"hold","priority":0,"conditions":[],"blend_ticks":8,"interruptible":true,"sync":{"kind":"restart"}}
        ]
    }));
    let mut builder = fixture::builder()?;
    for action in ["controller.pause", "controller.resume"] {
        builder.register_action(action, "Controller/capsule fixture playback", 0., 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("controller.fixture.controls")
            .after("fixture.controls")
            .before("features.animation_blend"),
        |world, context| {
            if context.input.action("controller.pause") > 0. {
                pause_animation_controller(world, fixture::RIG_OWNER)?;
            }
            if context.input.action("controller.resume") > 0. {
                resume_animation_controller(world, fixture::RIG_OWNER)?;
            }
            Ok(())
        },
    )?;
    builder.build(scene, 29)
}

fn observe(engine: &Engine) -> Result<(), String> {
    let world = engine.world();
    let source = world.get::<RootMotionState>(fixture::RIG_OWNER).unwrap();
    let sample = world
        .get::<CharacterRootMotionState>(fixture::BODY)
        .unwrap()
        .sample
        .as_ref()
        .unwrap();
    let receipt = world
        .get::<CharacterMotion>(fixture::BODY)
        .unwrap()
        .receipt
        .as_ref()
        .unwrap();
    if source.delta != sample.local_delta
        || source.delta_yaw != sample.delta_yaw
        || sample.requested_displacement != receipt.requested_displacement
        || receipt.tick + 1 != world.tick()
        || world.get::<Transform>(fixture::RIG_OWNER) != Some(&fixture::rig_transform())
    {
        return Err("Controller, root extraction and sole physical consumer disagree".into());
    }
    Ok(())
}

pub fn exercise() -> Result<Value, String> {
    let mut run = engine()?;
    let mut frames = vec![run.snapshot()?];
    run.advance(60, InputState::default())?;
    run.advance(120, fixture::input(0., 1., 0.))?;
    observe(&run)?;
    if !run
        .world()
        .get::<CharacterMotion>(fixture::BODY)
        .unwrap()
        .receipt
        .as_ref()
        .unwrap()
        .blocked
    {
        return Err("Synchronized controller stride did not reach the wall".into());
    }
    frames.push(run.snapshot()?);
    run.step(InputState::default())?;
    let state = run
        .world()
        .get::<AnimationControllerState>(fixture::RIG_OWNER)
        .unwrap();
    if state.state != "hold"
        || state.fade.is_none()
        || run
            .world()
            .get::<RootMotionState>(fixture::RIG_OWNER)
            .unwrap()
            .delta
            != [0.; 3]
    {
        return Err("Frozen visual fade must not invent travel from the outgoing graph".into());
    }
    frames.push(run.snapshot()?);
    run.step(fixture::input(0., 1., 0.5))?;
    let state = run
        .world()
        .get::<AnimationControllerState>(fixture::RIG_OWNER)
        .unwrap();
    if state.state != "travel" || state.fade.is_none() || !state.decision.taken {
        return Err("Expected an interrupted controller transition through the bridge".into());
    }
    observe(&run)?;
    frames.push(run.snapshot()?);
    let checkpoint = serde_json::from_str(
        &serde_json::to_string(&run.checkpoint()?).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut restored = run.restored_candidate(checkpoint)?;
    let mut continuation = Vec::new();
    for tick in 0..40 {
        let mut input = fixture::input(0.4, 0.8, 0.5);
        if tick == 2 {
            input.actions.insert("fixture.jump".into(), 1.);
        }
        run.step(input.clone())?;
        restored.step(input)?;
        if run.snapshot()? != restored.snapshot()? || run.checkpoint()? != restored.checkpoint()? {
            return Err("Controller/capsule mid-transition restore diverged".into());
        }
        observe(&run)?;
        continuation.push(run.snapshot()?);
    }
    let mut paused = fixture::input(1., 1., 1.);
    paused.actions.insert("controller.pause".into(), 1.);
    run.step(paused)?;
    observe(&run)?;
    let receipt = run
        .world()
        .get::<CharacterMotion>(fixture::BODY)
        .unwrap()
        .receipt
        .as_ref()
        .unwrap();
    if receipt.requested_displacement != [0.; 3] || receipt.delta_yaw != 0. {
        return Err("Paused controller supplied stale physical intent".into());
    }
    frames.push(run.snapshot()?);
    let mut resumed = fixture::input(0., 1., 0.);
    resumed.actions.insert("controller.resume".into(), 1.);
    run.step(resumed)?;
    run.advance(7, fixture::input(0., 1., 0.))?;
    observe(&run)?;
    frames.push(run.snapshot()?);
    Ok(
        json!({"frames":frames,"continuation":continuation,"final_checkpoint":run.checkpoint()?,
        "checks":["controller_graph_authority_admitted","synchronized_stride_stops_at_wall",
            "visual_fade_does_not_manufacture_motion","interrupted_transition_continues_exactly",
            "one_physics_consumer","paused_controller_has_zero_intent"]}),
    )
}
