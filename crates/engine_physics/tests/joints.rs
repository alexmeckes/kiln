//! Behavioral contracts for reusable joints. These tests observe body motion,
//! public joint state and complete checkpoint continuation, rather than asserting
//! which Rapier builder calls the adapter happens to use.
use engine_core::{Checkpoint, Engine, EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::{FeaturesTypesPlugin, PrefabInstance, PrefabTemplate, expand_prefab};
use engine_model::{EntityDef, Scene};
use engine_physics::{
    CHARACTER_CONTROLLER, CHARACTER_MOTOR, COLLIDER, CharacterController, CharacterMotor,
    JOINT_STATE, JointState, PHYSICS_JOINT, PhysicsJoint, PhysicsPlugin, RIGID_BODY, RigidBody,
};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const A: &str = "91000000-0000-4000-8000-000000000001";
const B: &str = "91000000-0000-4000-8000-000000000002";
const JOINT: &str = "91000000-0000-4000-8000-000000000003";
const ANCHOR: &str = "91000000-0000-4000-8000-000000000004";
const INSTANCE: &str = "92000000-0000-4000-8000-000000000001";

#[derive(Clone, Serialize, Deserialize)]
struct SpawnFixture {
    entities: BTreeMap<String, EntityDef>,
    missing: String,
}

fn body(kind: &str, position: [f32; 3], velocity: [f32; 3]) -> EntityDef {
    EntityDef {
        label: format!("{kind} endpoint"),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: position,
                    scale: [0.4; 3],
                    ..Default::default()
                }),
            ),
            (
                RIGID_BODY.into(),
                json!(RigidBody {
                    kind: kind.into(),
                    gravity_scale: 0.,
                    velocity,
                    ..Default::default()
                }),
            ),
            (COLLIDER.into(), json!({"shape":"sphere","sensor":false})),
        ]),
    }
}

fn fixture(kind: &str) -> Scene {
    Scene {
        schema_version: 1,
        id: "91000000-0000-4000-8000-000000000000".into(),
        label: "Joint contract fixture".into(),
        entities: BTreeMap::from([
            (A.into(), body("fixed", [0.; 3], [0.; 3])),
            (B.into(), body("dynamic", [0.; 3], [0.; 3])),
            (
                JOINT.into(),
                EntityDef {
                    label: "Mechanical connection".into(),
                    parent: None,
                    components: BTreeMap::from([(
                        PHYSICS_JOINT.into(),
                        json!({"kind":kind,"body_a":A,"body_b":B}),
                    )]),
                },
            ),
        ]),
    }
}

fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    builder
}

fn make(scene: Scene) -> Engine {
    builder().build(scene, 17).unwrap()
}

fn joint_config(scene: &mut Scene) -> &mut Value {
    scene
        .entities
        .get_mut(JOINT)
        .unwrap()
        .components
        .get_mut(PHYSICS_JOINT)
        .unwrap()
}

fn state(engine: &Engine) -> &JointState {
    engine.world().get::<JointState>(JOINT).unwrap()
}

fn pose(engine: &Engine, id: &str) -> Transform {
    engine.world().world_transform(id).unwrap()
}

fn advance(engine: &mut Engine, ticks: u32) {
    engine.advance(ticks, InputState::default()).unwrap();
}

fn anchor(engine: &Engine, id: &str, local: [f32; 3]) -> Vec3 {
    let transform = pose(engine, id);
    // Joint translations are metres in the body frame, independent of visual
    // and collider dimensions. Deliberately do not use world_matrix here.
    Vec3::from_array(transform.translation)
        + Quat::from_array(transform.rotation) * Vec3::from_array(local)
}

fn motor(position: f32, velocity: f32, stiffness: f32) -> Value {
    json!({
        "target_position": position,
        "target_velocity": velocity,
        "stiffness": stiffness,
        "damping": 12.,
        "max_force": 100.
    })
}

#[test]
fn fixed_constraint_retains_offset_and_orientation_under_gravity_and_impulse() {
    let mut scene = fixture("fixed");
    scene
        .entities
        .get_mut(B)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([0., -2., 0.]);
    let body = scene
        .entities
        .get_mut(B)
        .unwrap()
        .components
        .get_mut(RIGID_BODY)
        .unwrap();
    body["gravity_scale"] = json!(1.);
    body["velocity"] = json!([3., 0., 2.]);
    joint_config(&mut scene)["local_frame_a"] =
        json!({"translation":[0.,-1.,0.],"rotation":[0.,0.,0.,1.]});
    joint_config(&mut scene)["local_frame_b"] =
        json!({"translation":[0.,1.,0.],"rotation":[0.,0.,0.,1.]});
    let mut engine = make(scene);
    advance(&mut engine, 180);
    let actual = pose(&engine, B);
    assert!(Vec3::from_array(actual.translation).distance(Vec3::new(0., -2., 0.)) < 0.03);
    assert!(Quat::from_array(actual.rotation).dot(Quat::IDENTITY).abs() > 0.999);
    assert!(state(&engine).anchor_error < 0.03);
    assert_eq!(state(&engine).position, None);
    assert_eq!(state(&engine).velocity, None);
}

#[test]
fn spherical_and_revolute_pendulums_move_while_their_anchors_stay_connected() {
    for kind in ["spherical", "revolute"] {
        let mut scene = fixture(kind);
        scene
            .entities
            .get_mut(B)
            .unwrap()
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([0., -2., 0.]);
        let body = scene
            .entities
            .get_mut(B)
            .unwrap()
            .components
            .get_mut(RIGID_BODY)
            .unwrap();
        body["gravity_scale"] = json!(1.);
        body["velocity"] = json!([0., 0., 3.]);
        joint_config(&mut scene)["local_frame_a"] =
            json!({"translation":[0.,-1.,0.],"rotation":[0.,0.,0.,1.]});
        joint_config(&mut scene)["local_frame_b"] =
            json!({"translation":[0.,1.,0.],"rotation":[0.,0.,0.,1.]});
        let mut engine = make(scene);
        let mut excursion = 0_f32;
        for _ in 0..120 {
            advance(&mut engine, 1);
            excursion = excursion.max(pose(&engine, B).translation[2].abs());
            let error =
                anchor(&engine, A, [0., -1., 0.]).distance(anchor(&engine, B, [0., 1., 0.]));
            assert!(error < 0.04, "{kind} detached by {error}m");
        }
        assert!(excursion > 0.2, "{kind} unexpectedly locks angular motion");
        let orientation = Quat::from_array(pose(&engine, B).rotation);
        assert!(orientation.dot(Quat::IDENTITY).abs() < 0.9999);
        if kind == "revolute" {
            assert!((orientation * Vec3::X).distance(Vec3::X) < 0.02);
            assert!(state(&engine).position.is_some());
            assert!(state(&engine).velocity.is_some());
        } else {
            assert_eq!(state(&engine).position, None);
            assert_eq!(state(&engine).velocity, None);
        }
    }
}

#[test]
fn slider_allows_only_its_authored_axis_and_limits_resist_outward_velocity() {
    let mut scene = fixture("prismatic");
    scene
        .entities
        .get_mut(B)
        .unwrap()
        .components
        .get_mut(RIGID_BODY)
        .unwrap()["velocity"] = json!([3., 2., 1.]);
    let mut free = make(scene.clone());
    advance(&mut free, 60);
    let p = pose(&free, B);
    assert!(
        p.translation[0] > 2.,
        "Slider failed to permit travel: {p:?}"
    );
    assert!(p.translation[1].abs() < 0.03 && p.translation[2].abs() < 0.03);
    assert!(Quat::from_array(p.rotation).dot(Quat::IDENTITY).abs() > 0.999);
    joint_config(&mut scene)["limits"] = json!([-0.3, 0.8]);
    let mut limited = make(scene);
    advance(&mut limited, 180);
    let x = state(&limited).position.unwrap();
    assert!(
        (0.70..=0.83).contains(&x),
        "Slider did not stop at its upper bound: {x}"
    );
    assert!((pose(&limited, B).translation[0] - x).abs() < 0.01);
}

#[test]
fn position_and_velocity_motors_drive_both_scalar_joint_types() {
    for kind in ["revolute", "prismatic"] {
        let target = if kind == "revolute" { 0.65 } else { 1.25 };
        let mut scene = fixture(kind);
        joint_config(&mut scene)["motor"] = motor(target, 0., 60.);
        let mut positioned = make(scene);
        advance(&mut positioned, 180);
        let actual = state(&positioned).position.unwrap();
        assert!(
            (actual - target).abs() < 0.06,
            "{kind} position target {target}, actual {actual}"
        );
        assert!(state(&positioned).velocity.unwrap().abs() < 0.05);

        let mut scene = fixture(kind);
        joint_config(&mut scene)["motor"] = motor(0., 1., 0.);
        let mut moving = make(scene);
        advance(&mut moving, 60);
        assert!(
            state(&moving).position.unwrap() > 0.5,
            "{kind} motor did not advance"
        );
        assert!((state(&moving).velocity.unwrap() - 1.).abs() < 0.2);

        let mut scene = fixture(kind);
        joint_config(&mut scene)["limits"] = json!([-0.25, 0.6]);
        joint_config(&mut scene)["motor"] = motor(0., 2., 0.);
        let mut stopped = make(scene);
        advance(&mut stopped, 180);
        let actual = state(&stopped).position.unwrap();
        assert!(
            (0.5..=0.63).contains(&actual),
            "{kind} motor crossed joint limit: {actual}"
        );
    }
}

#[test]
fn complete_json_checkpoint_continuation_matches_for_every_joint_kind() {
    for kind in ["fixed", "spherical", "revolute", "prismatic"] {
        let mut scene = fixture(kind);
        if matches!(kind, "revolute" | "prismatic") {
            joint_config(&mut scene)["motor"] = motor(0.4, 0.1, 20.);
            joint_config(&mut scene)["limits"] = json!([-0.6, 0.8]);
        } else {
            scene
                .entities
                .get_mut(B)
                .unwrap()
                .components
                .get_mut(RIGID_BODY)
                .unwrap()["velocity"] = json!([1., 2., 3.]);
        }
        let mut uninterrupted = make(scene.clone());
        advance(&mut uninterrupted, 37);
        let checkpoint: Checkpoint = serde_json::from_value(
            serde_json::from_str::<Value>(
                &serde_json::to_string(&uninterrupted.checkpoint().unwrap()).unwrap(),
            )
            .unwrap(),
        )
        .unwrap();
        let mut restored = make(scene);
        restored.restore(checkpoint).unwrap();
        assert_eq!(
            uninterrupted.snapshot().unwrap(),
            restored.snapshot().unwrap()
        );
        advance(&mut uninterrupted, 131);
        advance(&mut restored, 131);
        assert_eq!(
            uninterrupted.snapshot().unwrap(),
            restored.snapshot().unwrap(),
            "{kind}"
        );
        assert_eq!(
            uninterrupted.checkpoint().unwrap(),
            restored.checkpoint().unwrap(),
            "{kind}"
        );
    }
}

#[test]
fn bad_references_authority_frames_limits_and_motors_fail_before_startup() {
    for invalid in [
        "missing_body",
        "same_body",
        "no_dynamic",
        "character",
        "bad_quaternion",
        "large_frame",
        "reversed_limits",
        "hinge_angle",
        "fixed_limits",
        "spherical_motor",
        "negative_stiffness",
        "negative_force",
    ] {
        let mut scene = fixture("revolute");
        match invalid {
            "missing_body" => joint_config(&mut scene)["body_b"] = json!(ANCHOR),
            "same_body" => joint_config(&mut scene)["body_b"] = json!(A),
            "no_dynamic" => {
                scene
                    .entities
                    .get_mut(B)
                    .unwrap()
                    .components
                    .get_mut(RIGID_BODY)
                    .unwrap()["kind"] = json!("fixed")
            }
            "character" => {
                let entity = scene.entities.get_mut(B).unwrap();
                entity.components.get_mut(RIGID_BODY).unwrap()["kind"] = json!("kinematic");
                entity.components.get_mut(COLLIDER).unwrap()["shape"] = json!("capsule");
                entity.components.insert(
                    CHARACTER_CONTROLLER.into(),
                    json!(CharacterController::default()),
                );
                entity
                    .components
                    .insert(CHARACTER_MOTOR.into(), json!(CharacterMotor::default()));
                scene
                    .entities
                    .get_mut(A)
                    .unwrap()
                    .components
                    .get_mut(RIGID_BODY)
                    .unwrap()["kind"] = json!("dynamic");
            }
            "bad_quaternion" => {
                joint_config(&mut scene)["local_frame_a"] =
                    json!({"translation":[0.,0.,0.],"rotation":[0.,0.,0.,0.]})
            }
            "large_frame" => {
                joint_config(&mut scene)["local_frame_b"] =
                    json!({"translation":[1e30,0.,0.],"rotation":[0.,0.,0.,1.]})
            }
            "reversed_limits" => joint_config(&mut scene)["limits"] = json!([1., -1.]),
            "hinge_angle" => joint_config(&mut scene)["limits"] = json!([-4., 4.]),
            "fixed_limits" => {
                joint_config(&mut scene)["kind"] = json!("fixed");
                joint_config(&mut scene)["limits"] = json!([0., 1.]);
            }
            "spherical_motor" => {
                joint_config(&mut scene)["kind"] = json!("spherical");
                joint_config(&mut scene)["motor"] = motor(0., 1., 0.);
            }
            "negative_stiffness" => joint_config(&mut scene)["motor"] = motor(0., 1., -1.),
            "negative_force" => {
                joint_config(&mut scene)["motor"] = motor(0., 1., 0.);
                joint_config(&mut scene)["motor"]["max_force"] = json!(-1.);
            }
            _ => unreachable!(),
        }
        let builder = builder();
        let diagnostics = scene.validate_with_registry(builder.model_registry());
        assert!(
            !diagnostics.is_empty(),
            "{invalid} admitted without authoring diagnostics"
        );
        assert!(
            builder.build(scene, 17).is_err(),
            "{invalid} admitted to runtime"
        );
    }
}

#[test]
fn rebuild_retarget_disable_and_remove_preserve_only_the_live_constraint() {
    let mut builder = builder();
    builder
        .add_system(
            SystemDescriptor::new("test.joint_lifecycle").before("physics.step"),
            |world, context| {
                match context.tick {
                    20 => {
                        // Force a backend body handle replacement.
                        world.get_mut::<RigidBody>(B).unwrap().mass = 2.;
                        world.get_mut::<RigidBody>(B).unwrap().velocity = [5., 0., 0.];
                        world.get_mut::<Transform>(B).unwrap().scale = [0.7; 3];
                    }
                    50 => {
                        world
                            .get_mut::<PhysicsJoint>(JOINT)
                            .unwrap()
                            .local_frame_a
                            .translation = [1., 0., 0.]
                    }
                    90 => {
                        world.get_mut::<PhysicsJoint>(JOINT).unwrap().enabled = false;
                        world.get_mut::<RigidBody>(B).unwrap().velocity = [2., 0., 0.];
                    }
                    120 => {
                        world.despawn(JOINT)?;
                    }
                    _ => {}
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(fixture("fixed"), 17).unwrap();
    advance(&mut engine, 45);
    assert!(
        Vec3::from_array(pose(&engine, B).translation).length() < 0.04,
        "Body rebuild detached joint"
    );
    advance(&mut engine, 40);
    assert!(
        (pose(&engine, B).translation[0] - 1.).abs() < 0.04,
        "Updated frame not applied"
    );
    advance(&mut engine, 30);
    assert!(!state(&engine).enabled);
    assert!(
        pose(&engine, B).translation[0] > 1.6,
        "Disabled joint still constrains motion"
    );
    let before_removal = pose(&engine, B).translation[0];
    advance(&mut engine, 40);
    assert!(!engine.world().contains(JOINT));
    assert!(pose(&engine, B).translation[0] > before_removal + 0.9);
    let checkpoint = engine.checkpoint().unwrap();
    engine.restore(checkpoint).unwrap();
}

#[test]
fn frame_offsets_are_body_local_metres_under_rotated_scaled_nonphysical_parents() {
    let mut scene = fixture("fixed");
    scene.entities.insert(
        ANCHOR.into(),
        EntityDef {
            label: "Scaled prefab anchor".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: [5., 4., 0.],
                    rotation: Quat::from_rotation_z(std::f32::consts::FRAC_PI_2).to_array(),
                    scale: [3.; 3],
                }),
            )]),
        },
    );
    for id in [A, B] {
        scene.entities.get_mut(id).unwrap().parent = Some(ANCHOR.into());
    }
    scene
        .entities
        .get_mut(B)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([2. / 3., 0., 0.]);
    scene
        .entities
        .get_mut(B)
        .unwrap()
        .components
        .get_mut(RIGID_BODY)
        .unwrap()["velocity"] = json!([2., 1., 0.]);
    joint_config(&mut scene)["local_frame_a"] =
        json!({"translation":[1.,0.,0.],"rotation":[0.,0.,0.,1.]});
    joint_config(&mut scene)["local_frame_b"] =
        json!({"translation":[-1.,0.,0.],"rotation":[0.,0.,0.,1.]});
    let mut engine = make(scene);
    advance(&mut engine, 120);
    let actual = Vec3::from_array(pose(&engine, B).translation);
    assert!(
        actual.distance(Vec3::new(5., 6., 0.)) < 0.03,
        "Offsets were improperly scaled: {actual:?}"
    );
    assert!(anchor(&engine, A, [1., 0., 0.]).distance(anchor(&engine, B, [-1., 0., 0.])) < 0.03);
    assert!((engine.world().get::<Transform>(B).unwrap().translation[0] - 2. / 3.).abs() < 0.02);
    let checkpoint = engine.checkpoint().unwrap();
    engine.restore(checkpoint).unwrap();
}

#[test]
fn prefab_declared_endpoint_references_remap_and_joint_group_spawns_atomically() {
    let mut builder = builder();
    builder.add_plugin(FeaturesTypesPlugin).unwrap();
    let source = fixture("fixed");
    let template = PrefabTemplate {
        schema_version: source.schema_version,
        id: source.id,
        label: source.label,
        entities: source.entities,
    };
    let instance = PrefabInstance {
        id: INSTANCE.into(),
        template_id: template.id.clone(),
        parent: None,
        transform: Transform {
            translation: [4., 2., 0.],
            ..Default::default()
        },
        source: None,
        overrides: vec![],
    };
    let expansion = expand_prefab(&template, &instance, builder.model_registry()).unwrap();
    let mapped_joint = &expansion.entity_map[JOINT];
    let config = &expansion.entities[mapped_joint].components[PHYSICS_JOINT];
    assert_eq!(config["body_a"], expansion.entity_map[A]);
    assert_eq!(config["body_b"], expansion.entity_map[B]);
    let mut empty = fixture("fixed");
    empty.entities.clear();
    builder
        .register_resource(
            "test.spawn_fixture@1",
            SpawnFixture {
                entities: expansion.entities.clone(),
                missing: expansion.entity_map[A].clone(),
            },
            |_| Ok(()),
        )
        .unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.spawn_prefab").before("physics.step"),
            |world, context| {
                if context.tick == 1 {
                    let before = world.scene()?;
                    let fixture = world.resource::<SpawnFixture>().unwrap().clone();
                    let mut invalid = fixture.entities.clone();
                    invalid.remove(&fixture.missing);
                    assert!(world.spawn_batch(invalid).is_err());
                    assert_eq!(world.scene()?, before);
                    world.spawn_batch(fixture.entities)?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(empty, 17).unwrap();
    advance(&mut engine, 60);
    assert!(
        engine
            .world()
            .get::<JointState>(mapped_joint)
            .unwrap()
            .enabled
    );
    let actual = Vec3::from_array(pose(&engine, &expansion.entity_map[B]).translation);
    assert!(actual.distance(Vec3::new(4., 2., 0.)) < 0.02);
    let checkpoint = engine.checkpoint().unwrap();
    engine.restore(checkpoint).unwrap();
}

fn resign(checkpoint: &mut Checkpoint) {
    checkpoint.checksum = engine_core::canonical_hash(&(
        checkpoint.format,
        &checkpoint.engine,
        &checkpoint.catalog_hash,
        &checkpoint.scene_revision,
        checkpoint.tick,
        checkpoint.seed,
        &checkpoint.scene,
        &checkpoint.resources,
        &checkpoint.events,
    ))
    .unwrap();
}

#[test]
fn resigned_checkpoint_cannot_change_joint_configuration_or_observation_only() {
    let mut scene = fixture("prismatic");
    joint_config(&mut scene)["motor"] = motor(0.7, 0., 40.);
    let mut engine = make(scene);
    advance(&mut engine, 25);
    let valid = engine.checkpoint().unwrap();
    let before = engine.snapshot().unwrap();
    for change in [
        "frame",
        "body",
        "position",
        "velocity",
        "anchor_error",
        "enabled",
    ] {
        let mut checkpoint = valid.clone();
        let components = &mut checkpoint.scene.entities.get_mut(JOINT).unwrap().components;
        match change {
            "frame" => {
                components.get_mut(PHYSICS_JOINT).unwrap()["local_frame_a"]["translation"] =
                    json!([0.2, 0., 0.])
            }
            "body" => components.get_mut(PHYSICS_JOINT).unwrap()["body_a"] = json!(B),
            "position" => components.get_mut(JOINT_STATE).unwrap()["position"] = json!(50.),
            "velocity" => components.get_mut(JOINT_STATE).unwrap()["velocity"] = json!(-30.),
            "anchor_error" => components.get_mut(JOINT_STATE).unwrap()["anchor_error"] = json!(5.),
            "enabled" => components.get_mut(JOINT_STATE).unwrap()["enabled"] = json!(false),
            _ => unreachable!(),
        }
        resign(&mut checkpoint);
        assert!(
            engine.restore(checkpoint).is_err(),
            "Accepted inconsistent {change}"
        );
        assert_eq!(
            engine.snapshot().unwrap(),
            before,
            "Failed restore mutated {change}"
        );
    }
}

#[test]
fn a_late_joint_is_checkpointable_pending_then_binds_on_the_next_physics_step() {
    fn pending_engine() -> Engine {
        let mut scene = fixture("fixed");
        scene.entities.remove(JOINT);
        scene
            .entities
            .get_mut(B)
            .unwrap()
            .components
            .get_mut(RIGID_BODY)
            .unwrap()["velocity"] = json!([0.4, 0., 0.]);
        let mut builder = builder();
        builder
            .add_system(
                SystemDescriptor::new("test.late_joint").after("physics.step"),
                |world, context| {
                    // TickContext is the zero-based tick at step entry: tick0
                    // executes during the first advance, whose result is tick1.
                    if context.tick == 0 {
                        world.spawn(JOINT, fixture("fixed").entities.remove(JOINT).unwrap())?;
                    }
                    Ok(())
                },
            )
            .unwrap();
        builder.build(scene, 17).unwrap()
    }

    let mut original = pending_engine();
    advance(&mut original, 1);
    assert!(original.world().get::<PhysicsJoint>(JOINT).is_some());
    assert!(original.world().get::<JointState>(JOINT).is_none());
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&original.checkpoint().unwrap()).unwrap())
            .unwrap();
    let mut restored = pending_engine();
    restored.restore(checkpoint).unwrap();
    assert_eq!(original.snapshot().unwrap(), restored.snapshot().unwrap());
    assert!(restored.world().get::<JointState>(JOINT).is_none());
    advance(&mut original, 60);
    advance(&mut restored, 60);
    assert!(state(&original).enabled);
    assert!(Vec3::from_array(pose(&original, B).translation).length() < 0.02);
    assert_eq!(
        original.checkpoint().unwrap(),
        restored.checkpoint().unwrap()
    );
}

#[test]
fn dynamic_mass_rebuild_preserves_spin_after_motor_has_been_removed() {
    let mut scene = fixture("revolute");
    joint_config(&mut scene)["motor"] = motor(0., 1.5, 0.);
    let mut builder = builder();
    builder
        .add_system(
            SystemDescriptor::new("test.free_spin_rebuild").before("physics.step"),
            |world, context| {
                // The 30th completed step starts at context.tick29. Remove the
                // motor before observing that boundary, then rebuild next step.
                match context.tick {
                    29 => world.get_mut::<PhysicsJoint>(JOINT).unwrap().motor = None,
                    30 => world.get_mut::<RigidBody>(B).unwrap().mass = 2.,
                    _ => {}
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(scene, 17).unwrap();
    advance(&mut engine, 30);
    assert!(
        engine
            .world()
            .get::<PhysicsJoint>(JOINT)
            .unwrap()
            .motor
            .is_none()
    );
    let speed_before = state(&engine).velocity.unwrap();
    let angle_before = state(&engine).position.unwrap();
    assert!(
        speed_before > 1.,
        "The regression needs a genuinely spinning body"
    );
    advance(&mut engine, 1);
    let speed_after = state(&engine).velocity.unwrap();
    assert!(
        (speed_after - speed_before).abs() < 0.01,
        "Rebuilt body lost angular velocity: {speed_before} -> {speed_after}"
    );
    advance(&mut engine, 30);
    assert!(state(&engine).position.unwrap() > angle_before + 0.5);
    let checkpoint = engine.checkpoint().unwrap();
    let before = engine.snapshot().unwrap();
    engine.restore(checkpoint).unwrap();
    assert_eq!(engine.snapshot().unwrap(), before);
}

#[test]
fn rotated_joint_frames_rotate_the_slider_axis_independently_of_body_scale() {
    let mut scene = fixture("prismatic");
    let frame = json!({
        "translation": [0., 0., 0.],
        "rotation": Quat::from_rotation_z(std::f32::consts::FRAC_PI_2).to_array()
    });
    joint_config(&mut scene)["local_frame_a"] = frame.clone();
    joint_config(&mut scene)["local_frame_b"] = frame;
    joint_config(&mut scene)["motor"] = motor(0., 1., 0.);
    let mut engine = make(scene);
    advance(&mut engine, 90);
    let p = pose(&engine, B).translation;
    assert!(
        p[1] > 1.,
        "Motor failed to move along rotated +X frame: {p:?}"
    );
    assert!(
        p[0].abs() < 0.03 && p[2].abs() < 0.03,
        "Slider escaped its rotated axis: {p:?}"
    );
    assert!((state(&engine).position.unwrap() - p[1]).abs() < 0.02);
    assert!((state(&engine).velocity.unwrap() - 1.).abs() < 0.2);
}

#[test]
fn sleeping_position_motor_retargets_and_reenabled_joint_resumes_with_exact_continuation() {
    fn controlled_engine() -> Engine {
        let mut scene = fixture("prismatic");
        joint_config(&mut scene)["motor"] = motor(0.5, 0., 60.);
        let mut builder = builder();
        builder
            .add_system(
                SystemDescriptor::new("test.live_motor_control").before("physics.step"),
                |world, context| {
                    // TickContext names the boundary before this step. Observe
                    // tick360 at rest, then the next step retargets the motor.
                    match context.tick {
                        360 => {
                            world
                                .get_mut::<PhysicsJoint>(JOINT)
                                .unwrap()
                                .motor
                                .as_mut()
                                .unwrap()
                                .target_position = -0.75;
                        }
                        540 => {
                            world.get_mut::<PhysicsJoint>(JOINT).unwrap().enabled = false;
                            world.get_mut::<RigidBody>(B).unwrap().velocity = [2., 0., 0.];
                        }
                        570 => {
                            let joint = world.get_mut::<PhysicsJoint>(JOINT).unwrap();
                            joint.enabled = true;
                            joint.motor.as_mut().unwrap().target_position = 1.25;
                        }
                        _ => {}
                    }
                    Ok(())
                },
            )
            .unwrap();
        builder.build(scene, 17).unwrap()
    }

    fn backend_joint_handle(engine: &Engine) -> Value {
        engine
            .world()
            .resource_json(engine_physics::PHYSICS_STATE)
            .unwrap()["joints"][JOINT]["handle"]
            .clone()
    }

    fn body_is_sleeping(engine: &Engine) -> bool {
        use base64::Engine as _;
        use rapier3d::prelude::{PhysicsWorld, RigidBodyHandle};
        let value = engine
            .world()
            .resource_json(engine_physics::PHYSICS_STATE)
            .unwrap();
        let body: RigidBodyHandle =
            serde_json::from_value(value["links"][B]["body"].clone()).unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(value["world"].as_str().unwrap())
            .unwrap();
        let physics: PhysicsWorld = postcard::from_bytes(&bytes).unwrap();
        physics.bodies[body].is_sleeping()
    }

    let mut original = controlled_engine();
    advance(&mut original, 360);
    assert!((state(&original).position.unwrap() - 0.5).abs() < 0.03);
    assert!(state(&original).velocity.unwrap().abs() < 0.01);
    assert!(
        body_is_sleeping(&original),
        "The initial motor must actually reach sleep"
    );
    let handle = backend_joint_handle(&original);
    assert!(!handle.is_null());
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&original.checkpoint().unwrap()).unwrap())
            .unwrap();
    let mut restored = controlled_engine();
    restored.restore(checkpoint).unwrap();

    // Compare full backend/checkpoint state at each control boundary, including
    // the first step out of sleep, rather than only comparing final positions.
    for ticks in [1, 179, 30, 180] {
        advance(&mut original, ticks);
        advance(&mut restored, ticks);
        assert_eq!(
            original.checkpoint().unwrap(),
            restored.checkpoint().unwrap()
        );
        assert_eq!(
            backend_joint_handle(&original),
            handle,
            "Live control rebuilt the joint"
        );
        match original.tick() {
            361 => {
                assert!(
                    !body_is_sleeping(&original),
                    "Retarget failed to wake its body"
                );
                assert!(state(&original).velocity.unwrap() < -0.01);
            }
            540 => assert!((state(&original).position.unwrap() + 0.75).abs() < 0.03),
            570 => {
                assert!(!state(&original).enabled);
                assert!(
                    state(&original).position.unwrap() > 0.15,
                    "Disabled motor still constrained travel"
                );
            }
            750 => {
                assert!(state(&original).enabled);
                assert!((state(&original).position.unwrap() - 1.25).abs() < 0.03);
                assert!(state(&original).velocity.unwrap().abs() < 0.02);
            }
            tick => panic!("Unexpected observation boundary {tick}"),
        }
    }
}

#[test]
fn same_uuid_joint_recreation_allocates_a_fresh_constraint() {
    let mut b = builder();
    b.register_action("recycle_joint", "Recycle joint", 0., 1.)
        .unwrap();
    b.add_system(
        SystemDescriptor::new("test.recycle_joint").before("physics.step"),
        |w, c| {
            if c.input.action("recycle_joint") > 0. {
                let mut old = w.scene()?.entities[JOINT].clone();
                old.components.remove(JOINT_STATE);
                w.despawn(JOINT)?;
                w.spawn(JOINT, old)?;
            }
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(fixture("fixed"), 17).unwrap();
    e.step(InputState::default()).unwrap();
    let before = e
        .world()
        .resource_json(engine_physics::PHYSICS_STATE)
        .unwrap()["joints"][JOINT]["handle"]
        .clone();
    e.step(InputState {
        actions: BTreeMap::from([("recycle_joint".into(), 1.)]),
        ..Default::default()
    })
    .unwrap();
    let after = e
        .world()
        .resource_json(engine_physics::PHYSICS_STATE)
        .unwrap()["joints"][JOINT]["handle"]
        .clone();
    assert_ne!(before, after);
    let cp = e.checkpoint().unwrap();
    e.restore(cp.clone()).unwrap();
    assert_eq!(e.checkpoint().unwrap(), cp);
}
