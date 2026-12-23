//! Engine-only traversal/avoidance fixture, independent of game policy.
#![allow(dead_code)]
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
                        enabled: true,
                        carve: false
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

/// One wide floor must remain routable around a moving carving box. Pending
/// live edits do not replace the last sampled obstacle geometry during restore.
pub fn run_carving() -> Result<Value, String> {
    let mut source = scene(false);
    source.entities.remove(RIGHT);
    source.entities.get_mut(LEFT).unwrap().components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [0., -0.5, 0.],
            scale: [12., 1., 8.],
            ..Default::default()
        }),
    );
    source.entities.get_mut(MESH).unwrap().components.insert(
        NAVIGATION_MESH.into(),
        json!(NavigationMesh {
            regions: BTreeMap::from([(LEFT.into(), region(-5., 5., 0.))]),
            portals: Default::default(),
            links: Default::default()
        }),
    );
    source
        .entities
        .get_mut(ACTOR)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([-4., 0.95, 0.]);
    source
        .entities
        .get_mut(ACTOR)
        .unwrap()
        .components
        .get_mut(NAV_AGENT)
        .unwrap()["destination"] = json!([4., 0., 0.]);
    let mut obstacle = body([0., 1., 0.], [1., 2., 1.], "fixed", "box");
    obstacle.components.insert(
        NAVIGATION_OBSTACLE.into(),
        json!(NavigationObstacle {
            mesh: MESH.into(),
            half_extents: [0.5; 3],
            enabled: true,
            carve: true
        }),
    );
    source.entities.insert(OBSTACLE.into(), obstacle);
    let create = || {
        let mut b = builder()?;
        b.add_system(
            engine_core::SystemDescriptor::new("fixture.carve_edit").after("navigation.complete"),
            |world, context| {
                if context.tick == 30 {
                    world
                        .get_mut::<NavigationObstacle>(OBSTACLE)
                        .unwrap()
                        .enabled = false;
                }
                Ok(())
            },
        )?;
        b.add_system(
            engine_core::SystemDescriptor::new("fixture.move_carve_body")
                .before("navigation.follow"),
            |world, context| {
                if context.tick == 31 {
                    world.get_mut::<Transform>(OBSTACLE).unwrap().translation[2] = 10.;
                }
                Ok(())
            },
        )?;
        Ok::<_, String>(b)
    };
    let mut live = create()?.build(source.clone(), 19)?;
    let mut resumed = create()?.build(source, 23)?;
    live.advance(30, InputState::default())?;
    let state = live.world().get::<NavigationAgentState>(ACTOR).unwrap();
    if state.status != NavigationStatus::Following
        || state.route.as_ref().unwrap().waypoints.len() < 4
    {
        return Err("Carving did not retain a route around the obstacle".into());
    }
    let mut frames = vec![live.snapshot()?];
    resumed.restore(live.checkpoint()?)?;
    for tick in 0..240 {
        live.step(InputState::default())?;
        resumed.step(InputState::default())?;
        if live.checkpoint()? != resumed.checkpoint()? {
            return Err("Carving save continuation diverged".into());
        }
        if [0, 80, 239].contains(&tick) {
            frames.push(live.snapshot()?);
        }
    }
    if live
        .world()
        .get::<NavigationAgentState>(ACTOR)
        .unwrap()
        .status
        != NavigationStatus::Arrived
    {
        return Err("Carving follower did not arrive".into());
    }
    Ok(json!({"frames":frames,"checkpoint":live.checkpoint()?}))
}

pub fn run_carrier(blocked: bool) -> Result<Value, String> {
    run_carrier_case(blocked, false)
}
pub fn run_carrier_case(blocked: bool, horizontal: bool) -> Result<Value, String> {
    run_carrier_options(blocked, horizontal, false)
}
pub fn run_carrier_yaw() -> Result<Value, String> {
    run_carrier_options(false, false, true)
}
fn run_carrier_options(blocked: bool, horizontal: bool, rotating: bool) -> Result<Value, String> {
    let mut source = scene(false);
    source.entities.get_mut(LEFT).unwrap().components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [-3., -0.2, 0.],
            scale: [4., 0.4, 4.],
            ..Default::default()
        }),
    );
    source.entities.get_mut(RIGHT).unwrap().components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [3., 2.8, 0.],
            scale: [4., 0.4, 4.],
            ..Default::default()
        }),
    );
    source.entities.insert(
        OBSTACLE.into(),
        body([0., -0.2, 0.], [2., 0.4, 3.], "kinematic", "box"),
    );
    for id in [LEFT, RIGHT, OBSTACLE] {
        source
            .entities
            .get_mut(id)
            .unwrap()
            .components
            .insert(CHARACTER_PLATFORM.into(), json!({}));
    }
    if rotating {
        source
            .entities
            .get_mut(OBSTACLE)
            .unwrap()
            .components
            .insert(
                CHARACTER_PLATFORM.into(),
                json!({"rotating":true,"yaw_speed":0.}),
            );
    }
    let mesh = NavigationMesh {
        regions: BTreeMap::from([
            (LEFT.into(), region(-4.5, -1.55, 0.)),
            (RIGHT.into(), region(1.55, 4.5, 3.)),
        ]),
        portals: Default::default(),
        links: BTreeMap::from([(
            LINK.into(),
            NavigationLink {
                from: LEFT.into(),
                to: RIGHT.into(),
                entry: [-1.55, 0., 0.],
                exit: [1.55, 3., 0.],
                kind: NavigationLinkKind::Ride,
                clearance: NavigationClearance {
                    radius: 0.5,
                    height: 2.,
                },
                enabled: true,
                extra_cost: 0.,
            },
        )]),
    };
    source
        .entities
        .get_mut(MESH)
        .unwrap()
        .components
        .insert(NAVIGATION_MESH.into(), json!(mesh));
    source.entities.get_mut(MESH).unwrap().components.insert(
        NAVIGATION_CARRIERS.into(),
        json!(NavigationCarriers {
            entities: vec![OBSTACLE.into(), LEFT.into(), RIGHT.into()],
            links: BTreeMap::from([(
                LINK.into(),
                NavigationCarrierBinding {
                    carrier: 0,
                    entry_support: 1,
                    exit_support: 2
                }
            )])
        }),
    );
    source
        .entities
        .get_mut(ACTOR)
        .unwrap()
        .components
        .get_mut(NAV_AGENT)
        .unwrap()["destination"] = json!([3., 3., 0.]);
    if horizontal {
        source
            .entities
            .get_mut(RIGHT)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([7., -0.2, 0.]);
        let mesh = source
            .entities
            .get_mut(MESH)
            .unwrap()
            .components
            .get_mut(NAVIGATION_MESH)
            .unwrap();
        mesh["regions"][RIGHT] = json!(region(5.55, 8.5, 0.));
        mesh["links"][LINK]["exit"] = json!([5.55, 0., 0.]);
        source
            .entities
            .get_mut(ACTOR)
            .unwrap()
            .components
            .get_mut(NAV_AGENT)
            .unwrap()["destination"] = json!([7., 0., 0.]);
    }
    if blocked {
        source.entities.insert(
            "e7200000-0000-4000-8000-000000000099".into(),
            body([0., 2.3, 0.], [1., 0.3, 3.], "fixed", "box"),
        );
    }
    if rotating {
        // Ride docking assumes level supports, so a tilting carrier never loads.
        let mut tilting = source.clone();
        tilting
            .entities
            .get_mut(OBSTACLE)
            .unwrap()
            .components
            .insert(
                CHARACTER_PLATFORM.into(),
                json!({"rotating":true,"tilting":true}),
            );
        match builder()?.build(tilting, 1) {
            Err(e) if e.contains("upright character platforms") => {}
            Err(e) => return Err(format!("Unexpected tilting carrier error: {e}")),
            Ok(_) => return Err("Ride navigation admitted a tilting carrier".into()),
        }
    }
    let create = || {
        let mut b = builder()?;
        b.add_system(
            engine_core::SystemDescriptor::new("fixture.lift").before("navigation.follow"),
            |world, context| {
                let horizontal = world.get::<Transform>(RIGHT).unwrap().translation[1] < 0.;
                world.get_mut::<RigidBody>(OBSTACLE).unwrap().velocity =
                    if horizontal && (120..360).contains(&context.tick) {
                        [1., 0., 0.]
                    } else if !horizontal && (120..300).contains(&context.tick) {
                        [0., 1., 0.]
                    } else {
                        [0.; 3]
                    };
                let policy = world.get_mut::<CharacterPlatform>(OBSTACLE).unwrap();
                if policy.rotating {
                    policy.yaw_speed = if (140..200).contains(&context.tick) {
                        0.4
                    } else if (200..260).contains(&context.tick) {
                        -0.4
                    } else {
                        0.
                    };
                }
                Ok(())
            },
        )?;
        Ok::<_, String>(b)
    };
    let mut live = create()?.build(source.clone(), 7)?;
    let mut resumed = create()?.build(source, 3)?;
    let mut saved = false;
    let mut phases = Vec::new();
    let mut frames = Vec::new();
    for tick in 0..600 {
        live.step(InputState::default())?;
        if saved {
            resumed.step(InputState::default())?;
            if resumed.checkpoint()? != live.checkpoint()? {
                return Err("Carrier exact continuation diverged".into());
            }
        }
        let state = live.world().get::<NavigationAgentState>(ACTOR).unwrap();
        if rotating && state.status == NavigationStatus::Blocked {
            return Err(format!(
                "Yaw blocked at{tick}, motor{:?}, platform{:?}, sample{:?}",
                live.world().get::<CharacterMotor>(ACTOR),
                live.world().get::<Transform>(OBSTACLE),
                state.sample
            ));
        }

        if let Some(phase) = state.traversal.as_ref().and_then(|t| t.carrier_phase) {
            if phases.last() != Some(&phase) {
                phases.push(phase);
            }
            if !saved
                && phase == NavigationCarrierPhase::Riding
                && tick > if rotating { 165 } else { 125 }
            {
                let original = live.checkpoint()?;
                let mut invalid = original.clone();
                invalid
                    .scene
                    .entities
                    .get_mut(ACTOR)
                    .unwrap()
                    .components
                    .get_mut(NAVIGATION_AGENT_STATE)
                    .unwrap()["sample"]["carrier"]["decision"]["target"] = json!([99., 0., 0.]);
                invalid.checksum = engine_core::canonical_hash(&(
                    &invalid.format,
                    &invalid.engine,
                    &invalid.catalog_hash,
                    &invalid.scene_revision,
                    invalid.tick,
                    invalid.seed,
                    &invalid.scene,
                    &invalid.resources,
                    &invalid.events,
                ))?;
                if live.restore(invalid).is_ok() || live.checkpoint()? != original {
                    return Err(
                        "Corrupt carrier decision was accepted or mutated live state".into(),
                    );
                }
                resumed.restore(original)?;
                saved = true;
                frames.push(live.snapshot()?);
            }
        }
        if [0, 80, 180, 320, 449].contains(&tick) {
            frames.push(live.snapshot()?);
        }
    }
    let state = live.world().get::<NavigationAgentState>(ACTOR).unwrap();
    let expected = if blocked {
        NavigationStatus::Blocked
    } else {
        NavigationStatus::Arrived
    };
    if !saved || state.status != expected {
        return Err(format!(
            "Carrier failed: expected{expected:?},saved{saved},phases{phases:?},state{state:?}"
        ));
    }
    Ok(json!({"blocked":blocked,"phases":phases,"frames":frames,"checkpoint":live.checkpoint()?}))
}

pub fn run_carrier_velocity_edit() -> Result<Value, String> {
    let mut source = scene(false);
    source.entities.clear();
    let mut platform = body([0., 0., 0.], [2., 0.4, 2.], "kinematic", "box");
    platform
        .components
        .insert(CHARACTER_PLATFORM.into(), json!({}));
    source.entities.insert(OBSTACLE.into(), platform);
    let original = builder()?.build(source.clone(), 19)?;
    let mut edited = original.edited_candidate(|world| {
        world.get_mut::<RigidBody>(OBSTACLE).unwrap().velocity = [1., 0., 0.];
        Ok(())
    })?;
    if edited.world().tick() != original.world().tick()
        || edited.world().get::<Transform>(OBSTACLE) != original.world().get::<Transform>(OBSTACLE)
    {
        return Err("Zero-delta carrier edit advanced movement".into());
    }
    let checkpoint = edited.checkpoint()?;
    let mut resumed = builder()?.restore_checkpoint(source, checkpoint)?;
    for _ in 0..20 {
        edited.step(InputState::default())?;
        resumed.step(InputState::default())?;
        if edited.checkpoint()? != resumed.checkpoint()? {
            return Err("Edited carrier continuation diverged".into());
        }
    }
    if edited
        .world()
        .get::<Transform>(OBSTACLE)
        .unwrap()
        .translation[0]
        < 0.3
    {
        return Err("Velocity-edited carrier did not move".into());
    }
    Ok(json!({"checkpoint":edited.checkpoint()?}))
}
