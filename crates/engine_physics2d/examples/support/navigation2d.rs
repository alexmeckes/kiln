//! Engine-only navigation scenarios, shared unchanged by native and Wasm.
#![allow(dead_code)]
use engine_core::{Engine, EngineBuilder, InputState, Transform};
use engine_features::{
    BEHAVIOR, BehaviorRegistry, FeaturesPlugin, GRID_MAP, GridMap, NAVIGATION_GRID2D,
    NavigationGrid2d,
};
use engine_model::{EntityDef, Scene};
use engine_physics2d::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const ACTOR: &str = "d2d20000-0000-4000-8000-000000000001";
pub const GRID: &str = "d2d20000-0000-4000-8000-000000000002";
pub const WALL: &str = "d2d20000-0000-4000-8000-000000000003";
pub fn body(position: [f32; 3], scale: [f32; 3], circle: bool) -> EntityDef {
    EntityDef {
        label: "Navigation2D fixture body".into(),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: position,
                    scale,
                    ..Default::default()
                }),
            ),
            (
                RIGID_BODY2D.into(),
                json!(RigidBody2d {
                    kind: if circle {
                        BodyKind2d::Kinematic
                    } else {
                        BodyKind2d::Fixed
                    },
                    lock_rotation: true,
                    ..Default::default()
                }),
            ),
            (
                COLLIDER2D.into(),
                json!(Collider2d {
                    shape: if circle {
                        ColliderShape2d::Circle
                    } else {
                        ColliderShape2d::Box
                    },
                    ..Default::default()
                }),
            ),
        ]),
    }
}
pub fn scene(destination: [f32; 2]) -> Scene {
    let mut actor = body([1.5, 1.5, 2.], [0.4; 3], true);
    actor.components.insert(
        TOP_DOWN_CONTROLLER2D.into(),
        json!(TopDownController2d::default()),
    );
    actor
        .components
        .insert(TOP_DOWN_MOTOR2D.into(), json!(TopDownMotor2d::default()));
    actor.components.insert(
        NAVIGATION_AGENT2D.into(),
        json!(NavigationAgent2d {
            grid: GRID.into(),
            destination: Some(destination),
            speed: 4.,
            blocked_timeout_ticks: 12,
            replan_interval_ticks: 60,
            ..Default::default()
        }),
    );
    let mut costs = vec![1; 48];
    for row in 0..4 {
        costs[row * 8 + 3] = 0;
    }
    Scene {
        schema_version: 1,
        id: "d2d20000-0000-4000-8000-000000000000".into(),
        label: "Navigation2D engine proof".into(),
        entities: BTreeMap::from([
            (ACTOR.into(), actor),
            (
                GRID.into(),
                EntityDef {
                    label: "Explicit minimum-XY grid".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            GRID_MAP.into(),
                            json!(GridMap {
                                width: 8,
                                height: 6,
                                costs
                            }),
                        ),
                        (
                            NAVIGATION_GRID2D.into(),
                            json!(NavigationGrid2d {
                                origin: [0.; 2],
                                cell_size: [1.; 2]
                            }),
                        ),
                    ]),
                },
            ),
            (WALL.into(), body([3.5, 2., 0.], [1., 4., 1.], false)),
        ]),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    let mut registry = BehaviorRegistry::builtin();
    register_navigation2d_behaviors(&mut registry)?;
    registry.install(&mut builder)?;
    builder.add_plugin(Physics2dPlugin)?;
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_plugin(PhysicsNavigation2dPlugin)?;
    builder.register_action("navigation2d.cancel", "Cancel fixture navigation", 0., 1.)?;
    Ok(builder)
}
pub fn behavior(goal: [f32; 2]) -> Value {
    json!({"initial":"moving","states":[
        {"name":"moving","enter":[{"capability":"navigation2d.move_to","arguments":{
            "x":{"kind":"literal","value":{"type":"number","value":goal[0]}},
            "y":{"kind":"literal","value":{"type":"number","value":goal[1]}}
        }}],"transitions":[
            {"to":"cancelling","priority":10,"trigger":{"kind":"input","action":"navigation2d.cancel"}},
            {"to":"arrived","trigger":{"kind":"always"},"conditions":[{"capability":"navigation2d.arrived"}]},
            {"to":"blocked","trigger":{"kind":"always"},"conditions":[{"capability":"navigation2d.blocked"}]},
            {"to":"failed","trigger":{"kind":"always"},"conditions":[{"capability":"navigation2d.failed"}]}
        ]},
        {"name":"cancelling","enter":[{"capability":"navigation2d.cancel"}],"transitions":[
            {"to":"cancelled","trigger":{"kind":"always"},"conditions":[{"capability":"navigation2d.cancelled"}]}
        ]},
        {"name":"arrived"},{"name":"blocked"},{"name":"failed"},{"name":"cancelled"}
    ]})
}
pub fn state(run: &Engine) -> &NavigationAgentState2d {
    run.world().get::<NavigationAgentState2d>(ACTOR).unwrap()
}
fn roundtrip(run: &mut Engine, source: Scene, ticks: u32) -> Result<Value, String> {
    let saved = run.checkpoint()?;
    let parsed = serde_json::from_str(&serde_json::to_string(&saved).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let mut restored = builder()?.restore_checkpoint(source, parsed)?;
    for _ in 0..ticks {
        run.step(InputState::default())?;
        restored.step(InputState::default())?;
        if run.snapshot()? != restored.snapshot()? || run.checkpoint()? != restored.checkpoint()? {
            return Err("Navigation2D exact restored continuation mismatch".into());
        }
    }
    Ok(
        json!({"checkpoint":saved,"restored_ticks":ticks,"final_snapshot":run.snapshot()?,"final_checkpoint":run.checkpoint()?}),
    )
}
pub fn run_conformance() -> Result<Value, String> {
    let mut trials = Vec::new();
    for kind in ["arrival", "blocked", "unreachable", "cancel", "same_cell"] {
        let goal = if kind == "same_cell" {
            [1.7, 1.5]
        } else {
            [6.5, 4.5]
        };
        let mut source = scene(goal);
        source
            .entities
            .get_mut(ACTOR)
            .unwrap()
            .components
            .insert(BEHAVIOR.into(), behavior(goal));
        source
            .entities
            .get_mut(ACTOR)
            .unwrap()
            .components
            .get_mut(NAVIGATION_AGENT2D)
            .unwrap()["destination"] = Value::Null;
        if kind == "blocked" {
            source
                .entities
                .insert(WALL.into(), body([2.5, 3., 0.], [0.2, 6., 1.], false));
        }
        if kind == "unreachable" {
            source
                .entities
                .get_mut(GRID)
                .unwrap()
                .components
                .get_mut(GRID_MAP)
                .unwrap()["costs"][4 * 8 + 6] = json!(0);
        }
        let mut run = builder()?.build(source.clone(), 19)?;
        run.advance(
            if kind == "same_cell" { 1 } else { 10 },
            InputState::default(),
        )?;
        if kind == "cancel" {
            run = run.edited_candidate(|world| cancel_navigation2d(world, ACTOR).map(|_| ()))?;
            if !inspect_navigation2d_request(run.world(), ACTOR)?.pending {
                return Err("Navigation2D cancellation lost pending identity".into());
            }
        }
        let trial = roundtrip(&mut run, source, 160)?;
        let expected = match kind {
            "arrival" | "same_cell" => NavigationStatus2d::Arrived,
            "blocked" => NavigationStatus2d::Blocked,
            "unreachable" => NavigationStatus2d::Unreachable,
            "cancel" => NavigationStatus2d::Idle,
            _ => unreachable!(),
        };
        if state(&run).status != expected {
            return Err(format!(
                "Navigation2D {kind} expected {expected:?}, got {:?}",
                state(&run)
            ));
        }
        if run
            .world()
            .get::<TopDownMotor2d>(ACTOR)
            .unwrap()
            .desired_velocity
            != [0.; 2]
        {
            return Err("Navigation2D left held velocity behind".into());
        }
        trials.push(json!({"kind":kind,"trial":trial,"observation":inspect_navigation2d_request(run.world(),ACTOR)?}));
    }
    Ok(
        json!({"assertions":["actual_circle_clearance","behavior_start","arrival_receipt","physical_blockage","unreachable_goal","pending_cancel_restore","same_cell_receipt","consumed_intent","exact_continuation"],"trials":trials}),
    )
}
