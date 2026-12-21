//! Independent navigation/physics fixture; no example-game rules or assets.
#![allow(dead_code)]
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::{
    FeaturesPlugin, NAVIGATION_MESH, NavigationClearance, NavigationMesh, NavigationPortal,
    NavigationRegion,
};
use engine_model::{EntityDef, Scene};
use engine_physics::*;
use glam::{Quat, Vec3};
use serde_json::json;
use std::collections::BTreeMap;

pub const ACTOR: &str = "94000000-0000-4000-8000-000000000001";
pub const MESH: &str = "94000000-0000-4000-8000-000000000002";
pub const FLOOR: &str = "94000000-0000-4000-8000-000000000003";
pub const WALL: &str = "94000000-0000-4000-8000-000000000004";
pub const BARRIER: &str = "94000000-0000-4000-8000-000000000005";
pub const ANCHOR: &str = "94000000-0000-4000-8000-000000000006";
pub const GOAL: [f32; 3] = [3., 0., 0.];
pub const ISLAND: [f32; 3] = [10., 0., 0.];

fn region(x0: f32, x1: f32, z0: f32, z1: f32) -> NavigationRegion {
    NavigationRegion {
        vertices: vec![[x0, 0., z0], [x0, 0., z1], [x1, 0., z1], [x1, 0., z0]],
        clearance: NavigationClearance {
            radius: 0.5,
            height: 2.,
        },
    }
}
fn region_id(n: u32) -> String {
    format!("94000000-0000-4000-8000-000000000{n:03}")
}
pub fn mesh() -> NavigationMesh {
    NavigationMesh {
        links: Default::default(),
        regions: BTreeMap::from([
            (region_id(100), region(-5., -1., -4., 4.)),
            (region_id(101), region(-1., 1., -4., -3.)),
            (region_id(102), region(1., 5., -4., 4.)),
            (region_id(103), region(8., 12., -2., 2.)),
        ]),
        portals: [-1., 1.]
            .into_iter()
            .enumerate()
            .map(|(i, x)| {
                (
                    region_id(200 + i as u32),
                    NavigationPortal {
                        from: region_id(100 + i as u32),
                        to: region_id(101 + i as u32),
                        endpoints: [[x, 0., -4.], [x, 0., -3.]],
                        bidirectional: true,
                    },
                )
            })
            .collect(),
    }
}
fn body(position: [f32; 3], scale: [f32; 3], kind: &str, shape: &str) -> EntityDef {
    EntityDef {
        label: "Independent navigation fixture body".into(),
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
                    gravity_scale: 0.,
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
pub fn scene(parented: bool, blocked: bool, destination: [f32; 3]) -> Scene {
    let mut actor = body([-3., 1., 0.], [0.8, 1.8, 0.8], "kinematic", "capsule");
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
            destination: Some(destination),
            speed: 3.,
            arrival_radius: 0.1,
            blocked_ticks: 8,
            replan_interval: 8,
            max_replans: 2,
            ..Default::default()
        }),
    );
    let mut entities = BTreeMap::from([
        (ACTOR.into(), actor),
        (
            MESH.into(),
            EntityDef {
                label: "Explicit center-safe navigation".into(),
                parent: None,
                components: BTreeMap::from([(NAVIGATION_MESH.into(), json!(mesh()))]),
            },
        ),
        (
            FLOOR.into(),
            body([3., -0.5, 0.], [24., 1., 16.], "fixed", "box"),
        ),
        (
            WALL.into(),
            body([0., 1., 0.], [1., 2., 4.], "fixed", "box"),
        ),
        (
            BARRIER.into(),
            body(
                [-3., if blocked { 1. } else { 12. }, -2.5],
                [6., 2., 0.2],
                "fixed",
                "box",
            ),
        ),
    ]);
    if parented {
        let parent = Transform {
            translation: [2., 0., 1.],
            rotation: Quat::from_rotation_y(0.6).to_array(),
            scale: [2.; 3],
        };
        let local = Quat::from_array(parent.rotation).inverse()
            * (Vec3::new(-3., 1., 0.) - Vec3::from_array(parent.translation))
            / 2.;
        let actor = entities.get_mut(ACTOR).unwrap();
        actor.parent = Some(ANCHOR.into());
        actor.components.insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: local.to_array(),
                rotation: Quat::from_array(parent.rotation).inverse().to_array(),
                scale: [0.4, 0.9, 0.4]
            }),
        );
        entities.insert(
            ANCHOR.into(),
            EntityDef {
                label: "Rotated scaled nonphysical anchor".into(),
                parent: None,
                components: BTreeMap::from([("engine.transform3d@1".into(), json!(parent))]),
            },
        );
    }
    Scene {
        schema_version: 1,
        id: "94000000-0000-4000-8000-000000000000".into(),
        label: "Independent static navigation follower".into(),
        entities,
    }
}
pub fn input(goal: f32, late_goal: f32) -> InputState {
    InputState {
        actions: BTreeMap::from([
            ("nav.goal".into(), goal),
            ("nav.late_goal".into(), late_goal),
        ]),
        messages: Vec::new(),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin)?;
    b.add_plugin(PhysicsPlugin)?;
    b.add_plugin(PhysicsNavigationPlugin)?;
    b.register_action(
        "nav.goal",
        "Independent fixture destination change",
        -1.,
        1.,
    )?;
    b.register_action(
        "nav.late_goal",
        "Pending post-follow destination for checkpoint",
        -1.,
        1.,
    )?;
    b.add_system(
        SystemDescriptor::new("fixture.navigation_policy").before("navigation.follow"),
        |w, c| {
            let value = c.input.action("nav.goal");
            if value != 0. {
                w.get_mut::<NavigationAgent>(ACTOR).unwrap().destination =
                    Some(if value > 0. { ISLAND } else { GOAL });
            }
            Ok(())
        },
    )?;
    b.add_system(
        SystemDescriptor::new("fixture.pending_goal").after("navigation.complete"),
        |w, c| {
            if c.input.action("nav.late_goal") > 0. {
                w.get_mut::<NavigationAgent>(ACTOR).unwrap().destination = Some(ISLAND);
            }
            Ok(())
        },
    )?;
    Ok(b)
}
