//! Engine-only traversal/avoidance fixture, independent of game policy.
use engine_core::{EngineBuilder, InputState, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use engine_physics::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const ACTOR: &str = "e7200000-0000-4000-8000-000000000001";
pub const MESH: &str = "e7200000-0000-4000-8000-000000000002";
pub const LEFT: &str = "e7200000-0000-4000-8000-000000000010";
pub const RIGHT: &str = "e7200000-0000-4000-8000-000000000011";
pub const LINK: &str = "e7200000-0000-4000-8000-000000000020";
pub const OBSTACLE: &str = "e7200000-0000-4000-8000-000000000030";
fn region(min: f32, max: f32, y: f32) -> NavigationRegion {
    NavigationRegion {
        vertices: vec![[min, y, -2.5], [min, y, 2.5], [max, y, 2.5], [max, y, -2.5]],
        clearance: NavigationClearance {
            radius: 0.5,
            height: 2.,
        },
    }
}
fn body(position: [f32; 3], scale: [f32; 3], kind: &str, shape: &str) -> EntityDef {
    EntityDef {
        label: "Engine navigation fixture".into(),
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
                RIGID_BODY.into(),
                json!(RigidBody {
                    kind: kind.into(),
                    ..Default::default()
                }),
            ),
            (
                COLLIDER.into(),
                json!(Collider {
                    shape: shape.into(),
                    sensor: false
                }),
            ),
        ]),
    }
}
pub fn scene(drop: bool) -> Scene {
    let (right_min, right_y, exit) = if drop {
        (0., -2., [0.45, -2., 0.])
    } else {
        (1., 0., [1.45, 0., 0.])
    };
    let mesh = NavigationMesh {
        regions: BTreeMap::from([
            (LEFT.into(), region(-3.5, -0.45, 0.)),
            (
                RIGHT.into(),
                region(right_min + 0.45, right_min + 3.5, right_y),
            ),
        ]),
        portals: BTreeMap::new(),
        links: BTreeMap::from([(
            LINK.into(),
            NavigationLink {
                from: LEFT.into(),
                to: RIGHT.into(),
                entry: [-0.45, 0., 0.],
                exit,
                kind: if drop {
                    NavigationLinkKind::Drop
                } else {
                    NavigationLinkKind::Jump
                },
                clearance: NavigationClearance {
                    radius: 0.5,
                    height: 2.,
                },
                enabled: true,
                extra_cost: 0.,
            },
        )]),
    };
    let mut actor = body([-2., 0.95, 0.], [0.8, 1.8, 0.8], "kinematic", "capsule");
    actor.components.insert(
        CHARACTER_CONTROLLER.into(),
        json!(CharacterController::default()),
    );
    actor
        .components
        .insert(CHARACTER_MOTOR.into(), json!(CharacterMotor::default()));
    actor.components.insert(CHARACTER_MOTION.into(), json!({}));
    actor.components.insert(
        NAV_AGENT.into(),
        json!(NavigationAgent {
            mesh: MESH.into(),
            destination: Some([right_min + 2., right_y, 0.]),
            speed: 3.,
            traversal: true,
            ..Default::default()
        }),
    );
    Scene {
        schema_version: 1,
        id: "e7200000-0000-4000-8000-000000000000".into(),
        label: "Navigation engine contract".into(),
        entities: BTreeMap::from([
            (ACTOR.into(), actor),
            (
                MESH.into(),
                EntityDef {
                    label: "Mesh".into(),
                    parent: None,
                    components: BTreeMap::from([(NAVIGATION_MESH.into(), json!(mesh))]),
                },
            ),
            (
                LEFT.into(),
                body([-2., -0.5, 0.], [4., 1., 6.], "fixed", "box"),
            ),
            (
                RIGHT.into(),
                body(
                    [right_min + 2., right_y - 0.5, 0.],
                    [4., 1., 6.],
                    "fixed",
                    "box",
                ),
            ),
        ]),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin)?;
    b.add_plugin(PhysicsPlugin)?;
    b.add_plugin(PhysicsNavigationPlugin)?;
    Ok(b)
}
pub fn run(drop: bool) -> Result<Value, String> {
    let source = scene(drop);
    let mut engine = builder()?.build(source.clone(), 19)?;
    let mut restored = builder()?.build(source, 23)?;
    let mut frames = Vec::new();
    let mut checkpointed = false;
    let mut airborne = false;
    for tick in 0..240 {
        engine.step(InputState::default())?;
        if checkpointed {
            restored.step(InputState::default())?;
            if engine.checkpoint()? != restored.checkpoint()? {
                return Err(format!("Traversal restored state diverged at{tick}"));
            }
        }
        let state = engine.world().get::<NavigationAgentState>(ACTOR).unwrap();
        airborne |= state.traversal.as_ref().is_some_and(|p| p.airborne);
        if !checkpointed && state.traversal.as_ref().is_some_and(|p| p.airborne) {
            let checkpoint = engine.checkpoint()?;
            restored.restore(
                serde_json::from_str(
                    &serde_json::to_string(&checkpoint).map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string())?,
            )?;
            checkpointed = true;
        }
        if [0, 40, 70, 120, 239].contains(&tick) {
            frames.push(engine.snapshot()?);
        }
    }
    let state = engine.world().get::<NavigationAgentState>(ACTOR).unwrap();
    if state.status != NavigationStatus::Arrived || !airborne || !checkpointed {
        return Err(format!("Traversal did not arrive: {state:?}"));
    }
    Ok(
        json!({"drop":drop,"frames":frames,"checkpoint":engine.checkpoint()?,"midair_checkpoint":checkpointed}),
    )
}

pub fn run_crowd() -> Result<Value, String> {
    let mut source = scene(false);
    let mesh = NavigationMesh {
        regions: BTreeMap::from([(LEFT.into(), region(-4., 4., 0.))]),
        portals: BTreeMap::new(),
        links: BTreeMap::new(),
    };
    source
        .entities
        .get_mut(MESH)
        .unwrap()
        .components
        .insert(NAVIGATION_MESH.into(), json!(mesh));
    source.entities.remove(RIGHT);
    source.entities.insert(
        LEFT.into(),
        body([0., -0.5, 0.], [10., 1., 10.], "fixed", "box"),
    );
    let mut other = source.entities[ACTOR].clone();
    other.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        json!([2., 0.95, 0.]);
    other.components.insert(
        NAV_AGENT.into(),
        json!(NavigationAgent {
            mesh: MESH.into(),
            destination: Some([-2., 0., 0.]),
            speed: 2.,
            avoidance: Some(NavigationAvoidance {
                neighbor_distance: 6.,
                horizon_seconds: 1.5,
                margin: 0.1
            }),
            ..Default::default()
        }),
    );
    source.entities.get_mut(ACTOR).unwrap().components.insert(
        NAV_AGENT.into(),
        json!(NavigationAgent {
            mesh: MESH.into(),
            destination: Some([2., 0., 0.]),
            speed: 2.,
            avoidance: Some(NavigationAvoidance {
                neighbor_distance: 6.,
                horizon_seconds: 1.5,
                margin: 0.1
            }),
            ..Default::default()
        }),
    );
    source.entities.insert(OBSTACLE.into(), other);
    let mut engine = builder()?.build(source.clone(), 1)?;
    let mut restored = builder()?.build(source, 2)?;
    let mut frames = Vec::new();
    let mut minimum = 100f32;
    for tick in 0..300 {
        engine.step(InputState::default())?;
        let a = engine.world().get::<Transform>(ACTOR).unwrap();
        let b = engine.world().get::<Transform>(OBSTACLE).unwrap();
        minimum = minimum.min(
            glam::Vec2::new(
                a.translation[0] - b.translation[0],
                a.translation[2] - b.translation[2],
            )
            .length(),
        );
        if tick == 60 {
            restored.restore(engine.checkpoint()?)?;
        }
        if tick > 60 {
            restored.step(InputState::default())?;
            if engine.checkpoint()? != restored.checkpoint()? {
                return Err("Crowd save continuation diverged".into());
            }
        }
        if [0, 30, 60, 120, 299].contains(&tick) {
            frames.push(engine.snapshot()?);
        }
    }
    for id in [ACTOR, OBSTACLE] {
        if engine
            .world()
            .get::<NavigationAgentState>(id)
            .unwrap()
            .status
            != NavigationStatus::Arrived
        {
            return Err(format!(
                "Crowd agent did not arrive: {:?}",
                engine.world().get::<NavigationAgentState>(id)
            ));
        }
    }
    if minimum < 0.79 {
        return Err(format!("Crowd capsules overlapped: {minimum}"));
    }
    Ok(json!({"frames":frames,"minimum_separation":minimum,"checkpoint":engine.checkpoint()?}))
}

/// Explicit moving obstacle closure and a restored continuation through reopening.
pub fn run_obstacles() -> Result<Value, String> {
    let mut source = scene(false);
    source.entities.insert(
        OBSTACLE.into(),
        EntityDef {
            label: "Explicit blocker".into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [3., 1., 0.],
                        ..Default::default()
                    }),
                ),
                (
                    NAVIGATION_OBSTACLE.into(),
                    json!(NavigationObstacle {
                        mesh: MESH.into(),
                        half_extents: [0.5; 3],
                        enabled: true
                    }),
                ),
            ]),
        },
    );
    let create = || {
        let mut builder = builder()?;
        builder.add_system(
            engine_core::SystemDescriptor::new("fixture.move_obstacle").before("navigation.follow"),
            |world, context| {
                if context.tick == 20 {
                    world.get_mut::<Transform>(OBSTACLE).unwrap().translation[0] = 20.;
                }
                Ok(())
            },
        )?;
        Ok::<_, String>(builder)
    };
    let mut engine = create()?.build(source.clone(), 3)?;
    let mut restored = create()?.build(source, 4)?;
    engine.advance(10, InputState::default())?;
    if engine
        .world()
        .get::<NavigationAgentState>(ACTOR)
        .unwrap()
        .status
        != NavigationStatus::Unreachable
    {
        return Err("Explicit obstacle failed to close its region".into());
    }
    let mut frames = vec![engine.snapshot()?];
    restored.restore(engine.checkpoint()?)?;
    for tick in 0..240 {
        engine.step(InputState::default())?;
        restored.step(InputState::default())?;
        if engine.checkpoint()? != restored.checkpoint()? {
            return Err("Obstacle save continuation diverged".into());
        }
        if [15, 60, 239].contains(&tick) {
            frames.push(engine.snapshot()?);
        }
    }
    if engine
        .world()
        .get::<NavigationAgentState>(ACTOR)
        .unwrap()
        .status
        != NavigationStatus::Arrived
    {
        return Err("Follower failed to replan after obstacle moved".into());
    }
    Ok(json!({"frames":frames,"checkpoint":engine.checkpoint()?}))
}

pub fn triangle_preparation() -> Result<Value, String> {
    let prepared = prepare_triangle_navigation(&NavigationTriangleRecipe {
        vertices: vec![[0., 0., 0.], [0., 0., 4.], [4., 0., 4.], [4., 0., 0.]],
        triangles: vec![[0, 1, 2], [0, 2, 3]],
        profile: NavigationQueryProfile {
            radius: 0.4,
            height: 1.8,
            max_slope_degrees: 45.,
        },
        blockers: vec![],
    })
    .map_err(|e| e.to_string())?;
    serde_json::to_value(prepared).map_err(|e| e.to_string())
}
