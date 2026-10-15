#[allow(dead_code)]
#[path = "character_environment.rs"]
mod environment;
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics::*;
use glam::{Quat, Vec3};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const PLAYER: &str = "b9300000-0000-4000-8000-000000000001";
pub const FLOOR: &str = "b9300000-0000-4000-8000-000000000002";
pub const BOX: &str = "b9300000-0000-4000-8000-000000000003";
fn body(position: [f32; 3], scale: [f32; 3], kind: &str, shape: &str) -> EntityDef {
    EntityDef {
        label: kind.into(),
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
                    friction: 0.,
                    restitution: 0.,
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
pub fn scene(frame: Option<Quat>, push_mass: Option<f32>) -> Scene {
    let mut player = body([-1., 0.91, 0.], [0.8, 1.8, 0.8], "kinematic", "capsule");
    player.components.insert(
        CHARACTER_CONTROLLER.into(),
        json!(CharacterController {
            step_height: 0.,
            ..Default::default()
        }),
    );
    player
        .components
        .insert(CHARACTER_MOTOR.into(), json!(CharacterMotor::default()));
    if let Some(frame) = frame {
        player.components.insert(
            CHARACTER_FRAME.into(),
            json!(CharacterFrame {
                rotation: frame.to_array()
            }),
        );
    }
    let mut scene = Scene {
        schema_version: 1,
        id: "b9300000-0000-4000-8000-000000000000".into(),
        label: "Capsule frame and mass push fixture".into(),
        entities: BTreeMap::from([
            (PLAYER.into(), player),
            (
                FLOOR.into(),
                body([0., -0.5, 0.], [50., 1., 50.], "fixed", "box"),
            ),
        ]),
    };
    if let Some(mass) = push_mass {
        scene.entities.get_mut(PLAYER).unwrap().components.insert(
            CHARACTER_PUSH.into(),
            json!(CharacterPush {
                mass: 10.,
                max_force: 600.
            }),
        );
        let mut obstacle = body([0., 0.5, 0.], [0.8, 1., 0.8], "dynamic", "box");
        obstacle.components.get_mut(RIGID_BODY).unwrap()["mass"] = json!(mass);
        scene.entities.insert(BOX.into(), obstacle);
    }
    if let Some(frame) = frame {
        for entity in scene.entities.values_mut() {
            let t: Transform =
                serde_json::from_value(entity.components["engine.transform3d@1"].clone()).unwrap();
            entity.components.insert(
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: (frame * Vec3::from_array(t.translation)).to_array(),
                    rotation: (frame * Quat::from_array(t.rotation)).to_array(),
                    scale: t.scale
                }),
            );
        }
    }
    scene
}
pub fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    b.register_action("walk", "Frame X movement", -1., 1.)
        .unwrap();
    b.register_action("jump", "Jump edge", 0., 1.).unwrap();
    b.add_system(
        SystemDescriptor::new("fixture.motor").before("physics.step"),
        |world, ctx| {
            let motor = world.get_mut::<CharacterMotor>(PLAYER).unwrap();
            motor.desired_velocity = [ctx.input.action("walk") * 6., 0.];
            motor.jump = ctx.input.action("jump") > 0.;
            Ok(())
        },
    )
    .unwrap();
    b
}
fn input(walk: f32, jump: bool) -> InputState {
    InputState {
        actions: BTreeMap::from([
            ("walk".into(), walk),
            ("jump".into(), if jump { 1. } else { 0. }),
        ]),
        ..Default::default()
    }
}
pub fn run() -> Result<Value, String> {
    let rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
    let source = scene(Some(rotation), None);
    let mut engine = builder().build(source.clone(), 8)?;
    for _ in 0..30 {
        engine.step(input(1., false))?;
    }
    let normal = engine
        .world()
        .get::<CharacterMotor>(PLAYER)
        .unwrap()
        .ground_normal;
    assert!(normal[0] < -0.99);
    assert!(engine.world().get::<Transform>(PLAYER).unwrap().translation[1] > 1.);
    let before = engine.world().get::<Transform>(PLAYER).unwrap().translation;
    engine.step(input(0., true))?;
    assert!(engine.world().get::<Transform>(PLAYER).unwrap().translation[0] < before[0]);
    let save = engine.checkpoint()?;
    let mut restored = builder().restore_checkpoint(source, save.clone())?;
    for _ in 0..90 {
        engine.step(input(0., false))?;
        restored.step(input(0., false))?;
        assert_eq!(engine.snapshot()?, restored.snapshot()?);
    }
    assert!(
        engine
            .world()
            .get::<CharacterMotor>(PLAYER)
            .unwrap()
            .grounded
    );
    let gravity = engine.snapshot()?;
    let mut probe_source = environment::scene(false, false, false, false);
    probe_source
        .entities
        .get_mut(environment::BODY)
        .unwrap()
        .components
        .remove(CHARACTER_MOTION);
    probe_source
        .entities
        .get_mut(environment::BODY)
        .unwrap()
        .components
        .insert(
            CHARACTER_FRAME.into(),
            json!(CharacterFrame {
                rotation: rotation.to_array()
            }),
        );
    for entity in probe_source
        .entities
        .values_mut()
        .filter(|e| e.parent.is_none())
    {
        if let Some(value) = entity.components.get_mut("engine.transform3d@1") {
            let mut pose: Transform = serde_json::from_value(value.clone()).unwrap();
            pose.translation = (rotation * Vec3::from_array(pose.translation)).to_array();
            pose.rotation = (rotation * Quat::from_array(pose.rotation)).to_array();
            *value = json!(pose);
        }
    }
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin)?;
    b.add_plugin(engine_features::FeaturesPlugin)?;
    b.add_plugin(PhysicsCharacterEnvironmentPlugin)?;
    let mut probe = b.clone().build(probe_source.clone(), 7)?;
    for _ in 0..20 {
        probe.step(InputState::default())?;
    }
    let sample = probe
        .world()
        .get::<GroundProbeState>(environment::rig::IK)
        .unwrap();
    assert!(sample.contact.is_some());
    assert!(sample.normal[0] < -0.99);
    let checkpoint = probe.checkpoint()?;
    let mut continued = b.restore_checkpoint(probe_source, checkpoint)?;
    for _ in 0..10 {
        probe.step(InputState::default())?;
        continued.step(InputState::default())?;
        assert_eq!(probe.snapshot()?, continued.snapshot()?);
    }
    let probe = probe.snapshot()?;

    let mut pushes = Vec::new();
    for mass in [1., 100.] {
        let source = scene(None, Some(mass));
        let mut engine = builder().build(source.clone(), 3)?;
        let mut observed = Vec::new();
        for _ in 0..20 {
            engine.step(input(1., false))?;
            let s = engine.world().get::<CharacterPushState>(PLAYER).unwrap();
            if s.sample
                .as_ref()
                .is_some_and(|s| s.hits.iter().any(|h| h.impulse[0] > 0.))
            {
                observed.push(s.clone());
            }
        }
        assert!(!observed.is_empty(), "No dynamic push");
        let save = engine.checkpoint()?;
        let mut restored = builder().restore_checkpoint(source, save.clone())?;
        for _ in 0..10 {
            engine.step(input(1., false))?;
            restored.step(input(1., false))?;
            assert_eq!(engine.snapshot()?, restored.snapshot()?);
        }
        pushes.push(json!({"mass":mass,"samples":observed,"position":engine.world().get::<Transform>(BOX).unwrap().translation,"snapshot":engine.snapshot()?,"checkpoint":save}));
    }
    assert!(
        pushes[0]["position"][0].as_f64().unwrap() > pushes[1]["position"][0].as_f64().unwrap()
    );
    Ok(json!({"gravity":gravity,"rotated_probe":probe,"gravity_checkpoint":save,"pushes":pushes}))
}
