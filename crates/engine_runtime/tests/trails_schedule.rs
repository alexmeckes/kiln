//! Trails observe the completed physical and solved animation frames in every
//! plugin order; rendering never fills in a newer, unsampled head.
#[allow(dead_code)]
#[path = "../../engine_features/examples/support/ik_demo.rs"]
mod ik;

use engine_core::{Engine, EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::{FeaturesPlugin, TRAIL_EMITTER, TrailState};
use engine_model::{EntityDef, Scene};
use engine_physics::{COLLIDER, Collider, PhysicsPlugin, RIGID_BODY, RigidBody};
use engine_physics2d::{
    BodyKind2d, COLLIDER2D, Collider2d, ColliderShape2d, Physics2dPlugin, RIGID_BODY2D, RigidBody2d,
};
use glam::Vec3;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const BODY3D: &str = "a8300000-0000-4000-8000-000000000001";
const BODY2D: &str = "a8300000-0000-4000-8000-000000000002";
const TARGET_TRAIL: &str = "a8300000-0000-4000-8000-000000000003";
const RIG_TRAIL: &str = "a8300000-0000-4000-8000-000000000004";
const OFFSET: [f32; 3] = [0.2, 0.3, 0.1];
const ORDERS: [[u8; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [2, 0, 1],
    [1, 2, 0],
    [2, 1, 0],
];

fn entity(label: &str, components: Value) -> EntityDef {
    EntityDef {
        label: label.into(),
        parent: None,
        components: serde_json::from_value(components).unwrap(),
    }
}

fn trail(target: Option<&str>) -> Value {
    json!({
        "autoplay":true, "space":"world", "sample_target":target,
        "sample_offset":OFFSET, "min_distance":0, "lifetime_ticks":40
    })
}

fn body3d() -> EntityDef {
    entity(
        "Moving physical ancestor",
        json!({
            "engine.transform3d@1":Transform::default(),
            RIGID_BODY:RigidBody{kind:"dynamic".into(),velocity:[0.75,0.25,0.],gravity_scale:0.,..Default::default()},
            COLLIDER:Collider{shape:"sphere".into(),sensor:true}
        }),
    )
}

fn builder(order: [u8; 3]) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    for plugin in order {
        match plugin {
            0 => builder.add_plugin(FeaturesPlugin).unwrap(),
            1 => builder.add_plugin(PhysicsPlugin).unwrap(),
            2 => builder.add_plugin(Physics2dPlugin).unwrap(),
            _ => unreachable!(),
        };
    }
    builder
        .add_system(
            SystemDescriptor::new("trail_fixture.ik_target")
                .before("features.rig")
                .before("features.animation_blend"),
            |world, _| {
                if let Some(target) = world.get_mut::<Transform>(ik::TARGET) {
                    target.translation[0] += 0.01;
                    target.translation[2] += 0.002;
                }
                Ok(())
            },
        )
        .unwrap();
    builder
}

fn assert_sample(engine: &Engine, emitter: &str, target: &str) {
    let state = engine.world().get::<TrailState>(emitter).unwrap();
    let point = state
        .points
        .last()
        .expect("Moving target must record a sample");
    let expected = engine
        .world()
        .world_matrix(target)
        .unwrap()
        .transform_point3(Vec3::from_array(OFFSET))
        .to_array();
    assert_eq!(
        point.position, expected,
        "Sample must use the solved target frame"
    );
    assert_eq!(point.born_tick, engine.tick() - 1);
    assert_eq!(point.born_elapsed_tick, state.elapsed_ticks);
}

fn assert_schedule(engine: &mut Engine) {
    let (result, trace) = engine.step_traced(InputState::default());
    result.unwrap();
    let position = |name| trace.iter().position(|entry| entry.system == name).unwrap();
    for producer in [
        "physics.step",
        "physics2d.step",
        "features.rig",
        "features.animation_blend",
        "features.sequence",
        "features.behavior",
    ] {
        assert!(
            position(producer) < position("features.trails"),
            "{producer} must precede trail sampling"
        );
    }
}

#[test]
fn moving_owners_and_external_targets_sample_completed_physics_in_every_install_order() {
    let mut owner = body3d();
    owner.components.insert(TRAIL_EMITTER.into(), trail(None));
    let source = Scene {
        schema_version: 1,
        id: "a8300000-0000-4000-8000-000000000000".into(),
        label: "Trail physics scheduling".into(),
        entities: BTreeMap::from([
            (BODY3D.into(), owner),
            (
                BODY2D.into(),
                entity(
                    "Moving XY target",
                    json!({
                        "engine.transform3d@1":Transform{translation:[-3.,4.,7.],..Default::default()},
                        RIGID_BODY2D:RigidBody2d{kind:BodyKind2d::Kinematic,velocity:[-0.5,1.],lock_rotation:true,gravity_scale:0.,..Default::default()},
                        COLLIDER2D:Collider2d{shape:ColliderShape2d::Circle,sensor:true,..Default::default()}
                    }),
                ),
            ),
            (
                TARGET_TRAIL.into(),
                entity(
                    "Remote emitter",
                    json!({
                        "engine.transform3d@1":Transform{translation:[9.,2.,0.],..Default::default()},
                        TRAIL_EMITTER:trail(Some(BODY2D))
                    }),
                ),
            ),
        ]),
    };
    for order in ORDERS {
        let mut engine = builder(order).build(source.clone(), 17).unwrap();
        assert!(
            engine
                .world()
                .get::<TrailState>(BODY3D)
                .unwrap()
                .points
                .is_empty()
        );
        assert_schedule(&mut engine);
        assert_sample(&engine, BODY3D, BODY3D);
        assert_sample(&engine, TARGET_TRAIL, BODY2D);
        assert_ne!(
            engine.world().get::<Transform>(BODY3D).unwrap().translation,
            [0.; 3]
        );
        let checkpoint = engine.checkpoint().unwrap();
        let mut restored = builder(order)
            .restore_checkpoint(source.clone(), checkpoint)
            .unwrap();
        for _ in 0..6 {
            engine.step(InputState::default()).unwrap();
            restored.step(InputState::default()).unwrap();
            assert_sample(&engine, BODY3D, BODY3D);
            assert_sample(&engine, TARGET_TRAIL, BODY2D);
            assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
        }
    }
}

#[test]
fn joint_target_observes_solved_ik_and_completed_physical_ancestor() {
    for graph in [false, true] {
        let mut source = ik::scene(graph);
        source.entities.insert(BODY3D.into(), body3d());
        source.entities.get_mut(ik::RIG_ID).unwrap().parent = Some(BODY3D.into());
        source.entities.insert(
            RIG_TRAIL.into(),
            entity(
                "Solved joint trail",
                json!({
                    "engine.transform3d@1":Transform::default(),TRAIL_EMITTER:trail(Some(ik::TIP))
                }),
            ),
        );
        for order in [[0, 1, 2], [2, 1, 0]] {
            let mut engine = builder(order).build(source.clone(), 23).unwrap();
            assert_schedule(&mut engine);
            assert_sample(&engine, RIG_TRAIL, ik::TIP);
            assert_ne!(
                engine
                    .world()
                    .get::<Transform>(ik::MIDDLE)
                    .unwrap()
                    .rotation,
                [0., 0., 0., 1.]
            );
            let checkpoint = engine.checkpoint().unwrap();
            let mut restored = builder(order)
                .restore_checkpoint(source.clone(), checkpoint)
                .unwrap();
            for _ in 0..6 {
                engine.step(InputState::default()).unwrap();
                restored.step(InputState::default()).unwrap();
                assert_sample(&engine, RIG_TRAIL, ik::TIP);
                assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
            }
        }
    }
}
