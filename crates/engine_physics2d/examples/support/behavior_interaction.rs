#![allow(dead_code)]
use engine_core::{Engine, EngineBuilder, InputState, Transform};
use engine_features::{
    FeaturesPlugin,
    behavior::{BEHAVIOR, BehaviorRegistry, BehaviorState},
};
use engine_model::{EntityDef, Scene};
use engine_physics2d::*;
use serde_json::json;
use std::collections::BTreeMap;

pub const OBSERVER: &str = "ab000000-0000-4000-8000-000000000001";
pub const OTHER: &str = "ab000000-0000-4000-8000-000000000002";

pub fn entity(sensor: bool, fixed: bool, position: [f32; 3]) -> EntityDef {
    EntityDef {
        label: "interaction body".into(),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: position,
                    ..Default::default()
                }),
            ),
            (
                RIGID_BODY2D.into(),
                json!(RigidBody2d {
                    kind: if fixed {
                        BodyKind2d::Fixed
                    } else {
                        BodyKind2d::Dynamic
                    },
                    gravity_scale: 0.,
                    ..Default::default()
                }),
            ),
            (
                COLLIDER2D.into(),
                json!(Collider2d {
                    sensor,
                    ..Default::default()
                }),
            ),
        ]),
    }
}

pub fn scene(sensor: bool) -> Scene {
    let kind = if sensor { "sensor" } else { "contact" };
    let condition = |phase| json!({"capability": format!("physics2d.{kind}_{phase}"), "arguments": {"other": {"kind":"binding", "name":"other"}}});
    let mut observer = entity(sensor, true, [0.; 3]);
    observer.components.insert(BEHAVIOR.into(), json!({
        "initial":"waiting", "bindings":[{"name":"other","entity_id":OTHER}],
        "states":[
            {"name":"waiting","transitions":[{"to":"entered","trigger":{"kind":"always"},"conditions":[condition("entered")]}]},
            {"name":"entered","transitions":[{"to":"held","trigger":{"kind":"always"},"conditions":[condition("touching")]}]},
            {"name":"held","transitions":[{"to":"done","trigger":{"kind":"always"},"conditions":[condition("exited")]}]},
            {"name":"done"}
        ]
    }));
    Scene {
        schema_version: 1,
        id: "ab000000-0000-4000-8000-000000000000".into(),
        label: "Behavior interactions".into(),
        entities: BTreeMap::from([
            (OBSERVER.into(), observer),
            (OTHER.into(), entity(false, false, [0.8, 0., 0.])),
        ]),
    }
}

pub fn builder(observations: bool) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    let mut registry = BehaviorRegistry::builtin();
    register_physics2d_behaviors(&mut registry).unwrap();
    registry.install(&mut builder).unwrap();
    builder.add_plugin(Physics2dPlugin).unwrap();
    builder.add_plugin(FeaturesPlugin).unwrap();
    if observations {
        builder.add_plugin(Physics2dBehaviorPlugin).unwrap();
    }
    builder
}

pub fn active(engine: &Engine) -> &str {
    &engine.world().get::<BehaviorState>(OBSERVER).unwrap().state
}

/// Full authoritative continuation, including a second behavior observing the
/// same pair. Both receive the pending enter edge independently.
pub fn run() -> Result<serde_json::Value, String> {
    let second_owner = "ab000000-0000-4000-8000-000000000003";
    let mut reports = Vec::new();
    for sensor in [true, false] {
        let mut source = scene(sensor);
        let mut duplicate = source.entities[OBSERVER].components[BEHAVIOR].clone();
        duplicate["bindings"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"observed", "entity_id":OBSERVER}));
        for state in duplicate["states"].as_array_mut().unwrap() {
            if let Some(transitions) = state.get_mut("transitions") {
                for transition in transitions.as_array_mut().unwrap() {
                    for condition in transition["conditions"].as_array_mut().unwrap() {
                        condition["target"] = json!("observed");
                    }
                }
            }
        }
        source.entities.insert(
            second_owner.into(),
            EntityDef {
                label: "Independent observer".into(),
                parent: None,
                components: BTreeMap::from([(BEHAVIOR.into(), duplicate)]),
            },
        );
        let mut engine = builder(true).build(source.clone(), 9)?;
        engine.step(InputState::default())?;
        let pending = engine.checkpoint()?;
        let mut restored = builder(true).restore_checkpoint(source, pending.clone())?;
        let mut continuation = Vec::new();
        for _ in 0..4 {
            engine.step(InputState::default())?;
            restored.step(InputState::default())?;
            if engine.checkpoint()? != restored.checkpoint()? {
                return Err("Interaction saved continuation diverged".into());
            }
            continuation.push(engine.snapshot()?);
        }
        if active(&engine) != "held"
            || engine
                .world()
                .get::<BehaviorState>(second_owner)
                .unwrap()
                .state
                != "held"
            || inspect_physics2d_interactions(engine.world())?
                .observations
                .len()
                != 1
        {
            return Err("Independent behavior subscribers missed the shared pair edge".into());
        }
        engine = engine.edited_candidate(|world| {
            let mut transform = world.get::<Transform>(OTHER).unwrap().clone();
            transform.translation[0] = 20.;
            world.insert(OTHER, transform)
        })?;
        engine.advance(2, InputState::default())?;
        if active(&engine) != "done"
            || engine
                .world()
                .get::<BehaviorState>(second_owner)
                .unwrap()
                .state
                != "done"
        {
            return Err("Independent behavior subscribers missed the exit edge".into());
        }
        reports.push(json!({"sensor":sensor, "pending_checkpoint":pending, "continuation":continuation, "exited":engine.snapshot()?, "final_checkpoint":engine.checkpoint()?}));
    }
    Ok(json!({"cases":reports}))
}
