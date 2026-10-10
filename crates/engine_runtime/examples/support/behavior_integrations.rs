//! Engine-only proof of the default runtime's authored behavior integrations.
//! No gameplay plugin, generated art, renderer or browser device is required.
#[allow(dead_code)]
#[path = "../../../engine_features/examples/support/behavior_animation.rs"]
mod animation;
#[allow(dead_code)]
#[path = "../../../engine_physics2d/examples/support/behavior_interaction.rs"]
mod interactions2d;
#[allow(dead_code)]
#[path = "../../../engine_physics/examples/support/behavior_interaction.rs"]
mod interactions3d;
#[allow(dead_code)]
#[path = "../../../engine_physics/examples/support/navigation_demo.rs"]
mod navigation;

use engine_core::{Engine, InputState};
use engine_features::{BEHAVIOR, BehaviorState};
use engine_physics::{NAV_AGENT, inspect_navigation_request, move_navigation_to};
use engine_runtime::Simulation;
use serde_json::{Value, json};

fn move_command(destination: [f32; 3]) -> Value {
    let arguments = ["x", "y", "z"]
        .into_iter()
        .zip(destination)
        .map(|(name, value)| {
            (
                name.to_owned(),
                json!({"kind":"literal","value":{"type":"number","value":value}}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    json!({"capability":"navigation.move_to","arguments":arguments})
}
fn movement_scene(
    parented: bool,
    blocked: bool,
    destination: [f32; 3],
    cancel: bool,
) -> engine_model::Scene {
    let mut scene = navigation::scene(parented, blocked, destination);
    let mut transitions = vec![
        json!({"to":"arrived","trigger":{"kind":"always"},"conditions":[{"capability":"navigation.arrived"}]}),
        json!({"to":"blocked","trigger":{"kind":"always"},"conditions":[{"capability":"navigation.blocked"}]}),
        json!({"to":"failed","trigger":{"kind":"always"},"conditions":[{"capability":"navigation.failed"}]}),
    ];
    if cancel {
        transitions.insert(0, json!({"to":"cancelling","priority":10,"trigger":{"kind":"after","ticks":{"kind":"literal","value":{"type":"integer","value":20}}}}));
    }
    let actor = scene.entities.get_mut(navigation::ACTOR).unwrap();
    actor.components.get_mut(NAV_AGENT).unwrap()["destination"] = Value::Null;
    actor.components.insert(
        BEHAVIOR.into(),
        json!({"initial":"moving","states":[
            {"name":"moving","enter":[move_command(destination)],"transitions":transitions},
            {"name":"cancelling","enter":[{"capability":"navigation.cancel"}],"transitions":[
                {"to":"cancelled","trigger":{"kind":"always"},"conditions":[{"capability":"navigation.cancelled"}]}
            ]},
            {"name":"arrived"},{"name":"blocked"},{"name":"failed"},{"name":"cancelled"}
        ]}),
    );
    scene
}

/// Compare complete restored frames and physics checkpoints, retaining them for
/// the external native/Wasm comparison instead of substituting selected fields.
pub fn continuation(engine: &mut Engine, ticks: u32) -> Result<Value, String> {
    let saved = engine.checkpoint()?;
    let mut frames = Vec::new();
    for _ in 0..ticks {
        engine.step(InputState::default())?;
        frames.push(json!({"snapshot":engine.snapshot()?,"checkpoint":engine.checkpoint()?}));
    }
    let encoded = serde_json::to_string(&saved).map_err(|error| error.to_string())?;
    engine.restore(serde_json::from_str(&encoded).map_err(|error| error.to_string())?)?;
    for expected in &frames {
        engine.step(InputState::default())?;
        let actual = json!({"snapshot":engine.snapshot()?,"checkpoint":engine.checkpoint()?});
        if actual != *expected {
            return Err("Behavior integration checkpoint continuation differs".into());
        }
    }
    Ok(json!({"saved":saved,"frames":frames}))
}

fn movement_case(
    parented: bool,
    blocked: bool,
    unreachable: bool,
    cancel: bool,
) -> Result<Value, String> {
    let destination = if unreachable {
        navigation::ISLAND
    } else {
        navigation::GOAL
    };
    let mut simulation =
        Simulation::new(movement_scene(parented, blocked, destination, cancel), 53)?;
    let engine = simulation.engine_mut();
    let initial = engine.snapshot()?;
    engine.step(InputState::default())?;
    let admitted = inspect_navigation_request(engine.world(), navigation::ACTOR)?;
    if admitted.revision != 1 || admitted.sampled_revision != 1 || admitted.pending {
        return Err(
            "Default runtime did not sample the authored navigation command in its first tick"
                .into(),
        );
    }
    engine.advance(17, InputState::default())?;
    let restored = continuation(engine, 12)?;
    engine.advance(320, InputState::default())?;
    let expected = if cancel {
        "cancelled"
    } else if unreachable {
        "failed"
    } else if blocked {
        "blocked"
    } else {
        "arrived"
    };
    if engine
        .world()
        .get::<BehaviorState>(navigation::ACTOR)
        .ok_or("Missing behavior state")?
        .state
        != expected
    {
        return Err(format!("Expected navigation behavior outcome {expected}"));
    }
    let outcome = inspect_navigation_request(engine.world(), navigation::ACTOR)?;
    let mut pending = engine.edited_candidate(|world| {
        move_navigation_to(world, navigation::ACTOR, destination).map(|_| ())
    })?;
    if !inspect_navigation_request(pending.world(), navigation::ACTOR)?.pending {
        return Err("New movement request exposed stale completion".into());
    }
    let pending_restore = continuation(&mut pending, 4)?;
    Ok(json!({
        "initial":initial,
        "first_request":admitted,
        "restored":restored,
        "outcome":outcome,
        "final":engine.snapshot()?,
        "checkpoint":engine.checkpoint()?,
        "pending_restore":pending_restore
    }))
}

pub fn run() -> Result<Value, String> {
    Ok(json!({
        "catalog":engine_runtime::application_catalog()?,
        "animation":animation::report()?,
        "interaction3d":interactions3d::run()?,
        "interaction2d":interactions2d::run()?,
        "movement":{
            "arrival":movement_case(false,false,false,false)?,
            "parented":movement_case(true,false,false,false)?,
            "blocked":movement_case(false,true,false,false)?,
            "unreachable":movement_case(false,false,true,false)?,
            "cancelled":movement_case(false,false,false,true)?
        }
    }))
}
