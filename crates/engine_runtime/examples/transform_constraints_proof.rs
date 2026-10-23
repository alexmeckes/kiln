//! Complete stock-runtime checkpoints for ordinary transform browser acceptance.
use engine_core::{EntityBatch, InputState, Transform};
use engine_features::reset_transform_constraint;
use engine_model::{EntityDef, Scene};
use engine_runtime::Simulation;
use glam::{Quat, Vec3};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const TARGET: &str = "94000000-0000-4000-8000-000000000001";
const TURRET: &str = "94000000-0000-4000-8000-000000000002";
const BARREL: &str = "94000000-0000-4000-8000-000000000003";
const FOLLOW: &str = "94000000-0000-4000-8000-000000000004";
const DAMPED: &str = "94000000-0000-4000-8000-000000000006";
const CAMERA: &str = "94000000-0000-4000-8000-000000000005";
const STATE: &str = "engine.transform_constraint_state@1";

fn entity(label: &str, translation: [f32; 3], scale: [f32; 3], color: [f32; 3]) -> EntityDef {
    EntityDef {
        label: label.into(),
        parent: None,
        components: [
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation,
                    scale,
                    ..Default::default()
                }),
            ),
            ("engine.shape@1".into(), json!({"kind":"box","color":color})),
        ]
        .into(),
    }
}

fn scene() -> Result<Scene, String> {
    let mut target = entity("Animated target", [4., 0., -3.], [0.6; 3], [0.1, 0.7, 0.95]);
    target.components.insert("engine.animation@1".into(), json!({
        "duration_ticks":80,"looped":true,"tracks":[
            {"property":"translation","keys":[{"tick":0,"value":[4.,0.,-3.]},{"tick":40,"value":[-4.,0.,-3.]},{"tick":80,"value":[4.,0.,-3.]}]},
            {"property":"rotation","keys":[{"tick":0,"value":[0.,0.,0.,1.]},{"tick":40,"value":[0.,1.,0.,0.]},{"tick":80,"value":[0.,0.,0.,1.]}]}
        ]
    }));
    let mut turret = entity("Aim turret", [0., 0., 0.], [1.; 3], [0.95, 0.6, 0.1]);
    turret.components.insert("engine.transform_constraint@1".into(), json!({
        "target":TARGET,"enabled":true,"weight":1.,
        "rotation":{"kind":"aim","local_forward":[0.,0.,-1.],"local_up":[0.,1.,0.],"world_up":[0.,1.,0.],"damping":{"response_seconds":0.25,"max_angular_speed":4.}}
    }));
    let mut barrel = entity(
        "Visible aim barrel",
        [0., 0., -1.2],
        [0.3, 0.3, 2.4],
        [1., 0.35, 0.05],
    );
    barrel.parent = Some(TURRET.into());
    let mut follow = entity(
        "Position and rotation follower",
        [0., 1., 2.],
        [0.45, 0.45, 1.2],
        [0.25, 0.95, 0.35],
    );
    follow.components.insert(
        "engine.transform_constraint@1".into(),
        json!({
            "target":TARGET,"enabled":true,"weight":1.,
            "position":{"offset":[0.,1.2,2.]},"rotation":{"kind":"copy","offset":[0.,0.,0.,1.]}
        }),
    );
    let mut damped = entity(
        "Damped position and rotation follower",
        [0., 2.4, 2.],
        [0.3, 0.5, 1.1],
        [0.9, 0.2, 0.9],
    );
    damped.components.insert("engine.transform_constraint@1".into(), json!({
        "target":TARGET,"position":{"offset":[0.,2.4,2.],"damping":{"response_seconds":0.5,"max_speed":20.}},
        "rotation":{"kind":"copy","damping":{"response_seconds":0.35,"max_angular_speed":4.}}
    }));
    serde_json::from_value(json!({
        "schema_version":1,"id":"94000000-0000-4000-8000-000000000000","label":"Ordinary transform constraints",
        "entities":{
            TARGET:target,TURRET:turret,BARREL:barrel,FOLLOW:follow,DAMPED:damped,
            CAMERA:{"label":"Fixed proof camera","parent":null,"components":{
                "engine.follow_camera@1":{"target":TURRET,"offset":[0.,0.,-1.],"projection":"orthographic","ortho_height":12.,"distance":18.,"yaw":0.,"pitch":1.2}
            }}
        }
    })).map_err(|error| error.to_string())
}

fn observation(simulation: &Simulation) -> Result<Value, String> {
    let checkpoint = simulation.try_checkpoint()?;
    let transforms = [TARGET, TURRET, BARREL, FOLLOW, DAMPED]
        .into_iter()
        .filter(|id| simulation.engine().world().contains(id))
        .map(|id| Ok((id, simulation.engine().world().world_transform(id)?)))
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    let barrel = simulation.engine().world().world_transform(BARREL)?;
    let barrel_probe = Vec3::from_array(barrel.translation)
        + Quat::from_array(barrel.rotation) * Vec3::new(0., 0., -0.35 * barrel.scale[2]);
    Ok(
        json!({"transforms":transforms,"barrel_probe":barrel_probe.to_array(),"states":{
            TURRET:checkpoint.scene.entities[TURRET].components[STATE],
            FOLLOW:checkpoint.scene.entities[FOLLOW].components[STATE],
            DAMPED:checkpoint.scene.entities[DAMPED].components[STATE]
        }}),
    )
}

fn check_geometry(simulation: &Simulation) -> Result<(), String> {
    let world = simulation.engine().world();
    let target = world.world_transform(TARGET)?;
    let turret = world.world_transform(TURRET)?;
    let follow = world.world_transform(FOLLOW)?;
    let direction =
        (Vec3::from_array(target.translation) - Vec3::from_array(turret.translation)).normalize();
    let forward = Quat::from_array(turret.rotation) * Vec3::NEG_Z;
    if forward.dot(direction) > 0.99999 {
        return Err("Damped aim unexpectedly snapped to the moving target".into());
    }
    let state = world
        .get::<engine_features::TransformConstraintState>(TURRET)
        .unwrap();
    if state.angular_damping.as_ref().unwrap().output_velocity == [0.; 3] {
        return Err("Damped aim did not retain angular momentum".into());
    }
    if Quat::from_array(follow.rotation)
        .dot(Quat::from_array(target.rotation))
        .abs()
        < 0.99999
    {
        return Err("Native copy output does not match the target rotation".into());
    }
    let expected = Vec3::from_array(target.translation) + Vec3::new(0., 1.2, 2.);
    if Vec3::from_array(follow.translation).distance(expected) > 0.00001 {
        return Err("Native follow output does not match the world-space offset".into());
    }
    Ok(())
}

fn phase(simulation: &Simulation, source: &Scene) -> Result<Value, String> {
    let checkpoint = simulation.try_checkpoint()?;
    let observed = observation(simulation)?;
    let mut future = Simulation::from_checkpoint(source.clone(), checkpoint.clone())?;
    future.engine_mut().step(InputState::default())?;
    let next = future.try_checkpoint()?;
    let next_observation = observation(&future)?;
    future.engine_mut().advance(3, InputState::default())?;
    let continuation = future.try_checkpoint()?;
    let mut saved =
        simulation.saved_candidate(simulation.save_game("Transform constraint proof")?)?;
    saved.engine_mut().advance(4, InputState::default())?;
    if saved.try_checkpoint()? != continuation {
        return Err("Native transform save continuation differs".into());
    }
    Ok(
        json!({"checkpoint":checkpoint,"observation":observed,"next":next,"next_observation":next_observation,
        "continuation":continuation,"continuation_ticks":3}),
    )
}

fn execute() -> Result<Value, String> {
    let source = scene()?;
    let mut simulation = Simulation::new(source.clone(), 53)?;
    let mut phases = BTreeMap::new();
    simulation.engine_mut().step(InputState::default())?;
    check_geometry(&simulation)?;
    phases.insert("initial", phase(&simulation, &source)?);
    simulation.engine_mut().advance(30, InputState::default())?;
    check_geometry(&simulation)?;
    phases.insert("moving", phase(&simulation, &source)?);
    phases.insert("paused", phase(&simulation, &source)?);
    let mut reversed = Simulation::from_checkpoint(source.clone(), simulation.try_checkpoint()?)?;
    reversed.engine_mut().advance(40, InputState::default())?;
    phases.insert("reversed", phase(&reversed, &source)?);
    let held =
        simulation.try_checkpoint()?.scene.entities[TURRET].components["engine.transform3d@1"]
            .clone();
    *simulation.engine_mut() = simulation.engine().edited_candidate(|world| {
        world.apply_entity_batch(EntityBatch {
            despawn: [TARGET.into()].into(),
            ..Default::default()
        })?;
        Ok(())
    })?;
    simulation.engine_mut().step(InputState::default())?;
    phases.insert("expired", phase(&simulation, &source)?);
    let mut replacement = source.entities[TARGET].clone();
    replacement.components.remove("engine.animation@1");
    replacement.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [4., 0., 2.],
            scale: [0.6; 3],
            ..Default::default()
        }),
    );
    *simulation.engine_mut() = simulation.engine().edited_candidate(|world| {
        world.apply_entity_batch(EntityBatch {
            spawn: [(TARGET.into(), replacement)].into(),
            ..Default::default()
        })?;
        Ok(())
    })?;
    simulation.engine_mut().step(InputState::default())?;
    let recreated = simulation.try_checkpoint()?;
    if recreated.scene.entities[TURRET].components["engine.transform3d@1"] != held {
        return Err("Recreated target silently rebound the held turret".into());
    }
    phases.insert("recreated", phase(&simulation, &source)?);
    *simulation.engine_mut() = simulation.engine().edited_candidate(|world| {
        reset_transform_constraint(world, TURRET)?;
        reset_transform_constraint(world, FOLLOW)?;
        reset_transform_constraint(world, DAMPED)
    })?;
    let reset_state = simulation.try_checkpoint()?;
    if reset_state.scene.entities[DAMPED].components[STATE]["damping"]["output_velocity"]
        != json!([0., 0., 0.])
    {
        return Err("Damped rebind retained velocity".into());
    }
    for id in [TURRET, DAMPED] {
        if reset_state.scene.entities[id].components[STATE]["angular_damping"]["output_velocity"]
            != json!([0., 0., 0.])
        {
            return Err("Angular rebind retained momentum".into());
        }
    }
    simulation.engine_mut().step(InputState::default())?;
    check_geometry(&simulation)?;
    phases.insert("reset", phase(&simulation, &source)?);
    Ok(
        json!({"scene":source,"ids":{"target":TARGET,"turret":TURRET,"barrel":BARREL,"follow":FOLLOW,"damped":DAMPED},"phases":phases}),
    )
}

fn main() {
    match execute() {
        Ok(proof) => println!("{proof}"),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
