use engine_core::{Engine, EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics::{
    CHARACTER_CONTROLLER, CHARACTER_MOTOR, COLLIDER, CharacterController, CharacterMotor, Collider,
    PhysicsPlugin, RIGID_BODY, RigidBody, TRIMESH_COLLIDER, TriMeshCollider,
};
use serde_json::json;
use std::collections::BTreeMap;

const PLAYER: &str = "20000000-0000-4000-8000-000000000001";
const FLOOR: &str = "20000000-0000-4000-8000-000000000002";
const OBSTACLE: &str = "20000000-0000-4000-8000-000000000003";
const ANCHOR: &str = "20000000-0000-4000-8000-000000000004";

fn body(position: [f32; 3], scale: [f32; 3], kind: &str, shape: &str) -> EntityDef {
    EntityDef {
        label: "Physics fixture".into(),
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
fn scene() -> Scene {
    let mut player = body([-2., 1., 0.], [0.8, 1.8, 0.8], "kinematic", "capsule");
    player.components.insert(
        CHARACTER_CONTROLLER.into(),
        json!(CharacterController::default()),
    );
    player
        .components
        .insert(CHARACTER_MOTOR.into(), json!(CharacterMotor::default()));
    Scene {
        schema_version: 1,
        id: "20000000-0000-4000-8000-000000000000".into(),
        label: "Character tests".into(),
        entities: BTreeMap::from([
            (PLAYER.into(), player),
            (
                FLOOR.into(),
                body([0., -0.5, 0.], [50., 1., 50.], "fixed", "box"),
            ),
        ]),
    }
}
fn builder() -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    for action in ["test.x", "test.z", "test.jump"] {
        builder
            .register_action(action, "Character regression input", -1., 1.)
            .unwrap();
    }
    builder
        .add_system(
            SystemDescriptor::new("test.motor")
                .before("physics.step")
                .writes(CHARACTER_MOTOR),
            |world, context| {
                let mut motor = world.get::<CharacterMotor>(PLAYER).unwrap().clone();
                motor.desired_velocity = [
                    context.input.action("test.x") * 6.,
                    context.input.action("test.z") * 6.,
                ];
                motor.jump = context.input.action("test.jump") > 0.;
                world.insert(PLAYER, motor)
            },
        )
        .unwrap();
    builder
}
fn make(scene: Scene) -> Engine {
    builder().build(scene, 17).unwrap()
}
fn input(x: f32, z: f32, jump: bool) -> InputState {
    InputState {
        actions: BTreeMap::from([
            ("test.x".into(), x),
            ("test.z".into(), z),
            ("test.jump".into(), if jump { 1. } else { 0. }),
        ]),
        messages: Vec::new(),
    }
}
fn position(engine: &Engine) -> [f32; 3] {
    engine.world().world_transform(PLAYER).unwrap().translation
}
fn settle(engine: &mut Engine) {
    engine.advance(60, InputState::default()).unwrap();
}

#[test]
fn capsule_settles_moves_slides_and_sweeps_a_thin_wall() {
    let mut scene = scene();
    scene.entities.insert(
        OBSTACLE.into(),
        body([0., 2., 0.], [0.05, 4., 10.], "fixed", "box"),
    );
    let mut run = make(scene);
    settle(&mut run);
    assert!(run.world().get::<CharacterMotor>(PLAYER).unwrap().grounded);
    assert!(
        (position(&run)[1] - 0.92).abs() < 0.03,
        "{:?}",
        position(&run)
    );
    run.advance(40, input(1., 0.3, false)).unwrap();
    let p = position(&run);
    assert!(p[0] < -0.40 && p[0] > -0.6, "{p:?}");
    assert!(p[2] > 1.1, "Movement must slide along a wall: {p:?}");
    let motor = run.world().get::<CharacterMotor>(PLAYER).unwrap();
    assert!(motor.applied_velocity[0].abs() < 0.1);
    assert!(motor.applied_velocity[2] > 1.5);
}

#[test]
fn sensors_are_crossed_and_still_emit_enter_and_exit_events() {
    let mut scene = scene();
    let mut sensor = body([0., 1., 0.], [0.2, 2., 2.], "fixed", "box");
    sensor.components.get_mut(COLLIDER).unwrap()["sensor"] = json!(true);
    scene.entities.insert(OBSTACLE.into(), sensor);
    let mut run = make(scene);
    settle(&mut run);
    run.advance(50, input(1., 0., false)).unwrap();
    assert!(position(&run)[0] > 2.5);
    for expected in ["sensor.entered", "sensor.exited"] {
        assert!(
            run.world().events().iter().any(|e| e.kind == expected
                && (e.entity_id == PLAYER || e.other_id.as_deref() == Some(PLAYER))),
            "Missing {expected}"
        );
    }
}

#[test]
fn jump_is_consumed_air_jumps_are_rejected_and_ceiling_stops_ascent() {
    let mut scene = scene();
    scene.entities.insert(
        OBSTACLE.into(),
        body([-2., 2.4, 0.], [5., 0.4, 5.], "fixed", "box"),
    );
    let mut run = make(scene);
    settle(&mut run);
    run.step(input(0., 0., true)).unwrap();
    assert!(!run.world().get::<CharacterMotor>(PLAYER).unwrap().jump);
    assert!(
        run.world()
            .get::<CharacterMotor>(PLAYER)
            .unwrap()
            .vertical_velocity
            > 0.
    );
    let mut highest = position(&run)[1];
    for i in 0..90 {
        run.step(input(0., 0., i == 1)).unwrap();
        highest = highest.max(position(&run)[1]);
        if i == 5 {
            assert!(
                run.world()
                    .get::<CharacterMotor>(PLAYER)
                    .unwrap()
                    .vertical_velocity
                    <= 0.
            );
        }
    }
    assert!(
        highest > 1.05 && highest < 1.31,
        "Ceiling must stop the full capsule: {highest}"
    );
    assert!(run.world().get::<CharacterMotor>(PLAYER).unwrap().grounded);
    assert_eq!(
        run.world()
            .events()
            .iter()
            .filter(|e| e.kind == "character.jumped")
            .count(),
        1
    );
}

#[test]
fn configured_step_climbs_a_low_ledge_but_not_a_high_wall() {
    for (height, climbs) in [(0.2, true), (0.7, false)] {
        let mut scene = scene();
        scene.entities.insert(
            OBSTACLE.into(),
            body([1.5, height * 0.5, 0.], [3., height, 4.], "fixed", "box"),
        );
        let mut run = make(scene);
        settle(&mut run);
        run.advance(40, input(1., 0., false)).unwrap();
        let p = position(&run);
        if climbs {
            assert!(p[0] > 1.4 && p[1] > 1.06, "Low step must be climbed: {p:?}");
        } else {
            assert!(p[0] < -0.35 && p[1] < 1.05, "High step must block: {p:?}");
        }
    }
}

fn ramp(run: f32, rise: f32) -> EntityDef {
    let mut ramp = body([0.; 3], [1.; 3], "fixed", "trimesh");
    ramp.components.insert(
        TRIMESH_COLLIDER.into(),
        json!(TriMeshCollider {
            vertices: vec![
                [0., 0., -3.],
                [run, rise, -3.],
                [0., 0., 3.],
                [run, rise, 3.]
            ],
            triangles: vec![[0, 2, 1], [1, 2, 3]],
        }),
    );
    ramp
}
#[test]
fn triangle_mesh_slope_climbs_only_below_the_walkable_angle() {
    for (length, rise, walkable) in [(8., 4., true), (2., 6., false)] {
        let mut scene = scene();
        scene
            .entities
            .get_mut(PLAYER)
            .unwrap()
            .components
            .get_mut(CHARACTER_CONTROLLER)
            .unwrap()["step_height"] = json!(0.);
        scene.entities.insert(OBSTACLE.into(), ramp(length, rise));
        let mut run = make(scene);
        settle(&mut run);
        run.advance(70, input(0.5, 0., false)).unwrap();
        let p = position(&run);
        if walkable {
            assert!(p[0] > 1. && p[1] > 1.4, "Walkable ramp: {p:?}");
            let motor = run.world().get::<CharacterMotor>(PLAYER).unwrap();
            assert!(motor.grounded);
            assert!(
                motor.ground_normal[0] < -0.3 && motor.ground_normal[1] > 0.8,
                "{:?}",
                motor.ground_normal
            );
        } else {
            assert!(
                p[0] < 0.3 && p[1] < 1.6,
                "Steep ramp must block climbing: {p:?}"
            );
        }
    }
}

#[test]
fn parented_character_and_mesh_restore_mid_jump_exactly() {
    let mut scene = scene();
    scene.entities.insert(OBSTACLE.into(), ramp(8., 2.));
    scene.entities.insert(
        ANCHOR.into(),
        EntityDef {
            label: "Nonphysical prefab anchor".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: [0., 0., 2.],
                    rotation: glam::Quat::from_rotation_y(0.25).to_array(),
                    scale: [1.5; 3],
                }),
            )]),
        },
    );
    scene.entities.get_mut(PLAYER).unwrap().parent = Some(ANCHOR.into());
    scene.entities.get_mut(OBSTACLE).unwrap().parent = Some(ANCHOR.into());
    let mut run = make(scene.clone());
    settle(&mut run);
    run.step(input(0.5, 0., true)).unwrap();
    run.advance(8, input(0.5, 0., false)).unwrap();
    let checkpoint = run.checkpoint().unwrap();
    let mut restored = make(scene);
    restored
        .restore(serde_json::from_str(&serde_json::to_string(&checkpoint).unwrap()).unwrap())
        .unwrap();
    for _ in 0..100 {
        run.step(input(0.5, 0., false)).unwrap();
        restored.step(input(0.5, 0., false)).unwrap();
        assert_eq!(run.snapshot().unwrap(), restored.snapshot().unwrap());
    }
}

#[test]
fn mesh_bounds_indices_degeneracy_and_character_authority_are_rejected() {
    let mut invalids = Vec::new();
    let mut invalid = scene();
    invalid
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut(RIGID_BODY)
        .unwrap()["kind"] = json!("dynamic");
    invalids.push(invalid);
    let mut invalid = scene();
    invalid
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["rotation"] = json!(glam::Quat::from_rotation_x(0.1).to_array());
    invalids.push(invalid);
    let mut invalid = scene();
    invalid
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["scale"] = json!([0.8, 1.8, 0.9]);
    invalids.push(invalid);
    for mutation in [0, 1, 2, 3] {
        let mut invalid = scene();
        let mut mesh = ramp(3., 1.);
        match mutation {
            0 => {
                mesh.components.get_mut(TRIMESH_COLLIDER).unwrap()["triangles"] =
                    json!([[0, 1, 5000]])
            }
            1 => {
                mesh.components.get_mut(TRIMESH_COLLIDER).unwrap()["triangles"] = json!([[0, 0, 1]])
            }
            2 => {
                mesh.components.get_mut(TRIMESH_COLLIDER).unwrap()["vertices"] =
                    json!(vec![[0., 0., 0.]; 4097])
            }
            _ => mesh.components.get_mut(RIGID_BODY).unwrap()["kind"] = json!("dynamic"),
        }
        invalid.entities.insert(OBSTACLE.into(), mesh);
        invalids.push(invalid);
    }
    for invalid in invalids {
        let builder = builder();
        assert!(
            !invalid
                .validate_with_registry(builder.model_registry())
                .is_empty()
        );
        assert!(builder.build(invalid, 17).is_err());
    }
}

#[test]
fn teleport_rechecks_grounding_and_new_obstacles_are_swept_in_the_same_tick() {
    let mut builder = builder();
    builder
        .add_system(
            SystemDescriptor::new("test.teleport_and_spawn")
                .before("physics.step")
                .writes("engine.transform3d@1")
                .writes(RIGID_BODY)
                .writes(COLLIDER),
            |world, context| {
                if context.tick == 60 {
                    let mut transform = world.get::<Transform>(PLAYER).unwrap().clone();
                    transform.translation = [-0.5, 4., 0.];
                    world.insert(PLAYER, transform)?;
                    world.spawn(OBSTACLE, body([0., 4., 0.], [0.05, 5., 5.], "fixed", "box"))?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut run = builder.build(scene(), 17).unwrap();
    settle(&mut run);
    run.step(input(1., 0., true)).unwrap();
    let motor = run.world().get::<CharacterMotor>(PLAYER).unwrap();
    assert!(!motor.grounded, "Teleporting away invalidates old support");
    assert!(
        motor.vertical_velocity < 0.,
        "A stale grounded flag cannot grant an air jump"
    );
    let p = position(&run);
    assert!(
        p[0] < -0.4 && p[1] > 3.9,
        "New wall must block immediately: {p:?}"
    );
}

#[test]
fn duplicate_mesh_vertices_are_welded_without_losing_checkpoint_geometry() {
    let mut scene = scene();
    let mut mesh = ramp(8., 2.);
    let geometry = mesh.components.get_mut(TRIMESH_COLLIDER).unwrap();
    geometry["vertices"] = json!([
        [0., 0., -3.],
        [8., 2., -3.],
        [0., 0., 3.],
        [8., 2., -3.],
        [0., 0., 3.],
        [8., 2., 3.],
    ]);
    geometry["triangles"] = json!([[0, 2, 1], [3, 4, 5]]);
    scene.entities.insert(OBSTACLE.into(), mesh);
    let mut run = make(scene.clone());
    run.advance(60, input(0.5, 0., false)).unwrap();
    let checkpoint = run.checkpoint().unwrap();
    let mut restored = make(scene);
    restored.restore(checkpoint).unwrap();
    run.advance(50, input(0.5, 0., false)).unwrap();
    restored.advance(50, input(0.5, 0., false)).unwrap();
    assert_eq!(run.snapshot().unwrap(), restored.snapshot().unwrap());
}

#[test]
fn restore_rejects_resigned_mesh_and_capsule_dimension_drift_without_mutation() {
    let mut scene = scene();
    scene.entities.insert(OBSTACLE.into(), ramp(8., 2.));
    let mut run = make(scene);
    settle(&mut run);
    let before = run.snapshot().unwrap();
    for mesh in [true, false] {
        let mut checkpoint = run.checkpoint().unwrap();
        if mesh {
            checkpoint
                .scene
                .entities
                .get_mut(OBSTACLE)
                .unwrap()
                .components
                .get_mut(TRIMESH_COLLIDER)
                .unwrap()["vertices"][1][1] = json!(3.);
        } else {
            checkpoint
                .scene
                .entities
                .get_mut(PLAYER)
                .unwrap()
                .components
                .get_mut("engine.transform3d@1")
                .unwrap()["scale"] = json!([1., 2., 1.]);
        }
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
        assert!(run.restore(checkpoint).unwrap_err().contains("disagree"));
        assert_eq!(before, run.snapshot().unwrap());
    }
}

#[test]
fn simultaneous_characters_do_not_cross_each_other_between_ticks() {
    let mut scene = scene();
    let mut second = scene.entities[PLAYER].clone();
    second.components.get_mut("engine.transform3d@1").unwrap()["translation"] = json!([2., 1., 0.]);
    second.components.get_mut(CHARACTER_CONTROLLER).unwrap()["max_speed"] = json!(100.);
    second.components.get_mut(CHARACTER_CONTROLLER).unwrap()["step_height"] = json!(0.);
    scene.entities.insert(OBSTACLE.into(), second);
    scene
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut(CHARACTER_CONTROLLER)
        .unwrap()["max_speed"] = json!(100.);
    scene
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut(CHARACTER_CONTROLLER)
        .unwrap()["step_height"] = json!(0.);
    let mut builder = builder();
    builder
        .add_system(
            SystemDescriptor::new("test.opposing_characters")
                .after("test.motor")
                .before("physics.step")
                .writes(CHARACTER_MOTOR),
            |world, context| {
                for (id, velocity) in [(PLAYER, 100.), (OBSTACLE, -100.)] {
                    let mut motor = world.get::<CharacterMotor>(id).unwrap().clone();
                    motor.desired_velocity = [if context.tick >= 60 { velocity } else { 0. }, 0.];
                    world.insert(id, motor)?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut run = builder.build(scene, 17).unwrap();
    settle(&mut run);
    let checkpoint = run.checkpoint().unwrap();
    let planar = |p: [f32; 3]| glam::Vec2::new(p[0], p[2]);
    let sweep_distance = |start: glam::Vec2, end: glam::Vec2, obstacle: glam::Vec2| {
        let motion = end - start;
        let fraction = if motion.length_squared() == 0. {
            0.
        } else {
            ((obstacle - start).dot(motion) / motion.length_squared()).clamp(0., 1.)
        };
        (start + motion * fraction).distance(obstacle)
    };
    let mut expected = Vec::new();
    for _ in 0..8 {
        let previous_first = planar(position(&run));
        let previous_second = planar(run.world().get::<Transform>(OBSTACLE).unwrap().translation);
        run.step(InputState::default()).unwrap();
        let first = planar(position(&run));
        let second = planar(run.world().get::<Transform>(OBSTACLE).unwrap().translation);
        // The controller resolves stable entity IDs in order. Check each swept
        // segment against the other capsule at its position during that sweep,
        // as well as final separation. Sliding around a capsule is legitimate;
        // an X-only gap cannot distinguish that motion from penetration.
        assert!(
            first.distance(second) >= 0.79,
            "Capsules overlap: {first:?}, {second:?}"
        );
        assert!(
            sweep_distance(previous_first, first, previous_second) >= 0.79,
            "First capsule swept through second"
        );
        assert!(
            sweep_distance(previous_second, second, first) >= 0.79,
            "Second capsule swept through first"
        );
        expected.push(run.snapshot().unwrap());
    }
    assert!(
        position(&run)[0] > -1.,
        "First character must approach the other"
    );
    assert!(
        run.world().get::<Transform>(OBSTACLE).unwrap().translation[0] < 1.,
        "Second character must approach the other"
    );
    // Scratch-body classification must not leak into checkpointed backend type,
    // velocities or solver state; restore reproduces every complete frame.
    run.restore(checkpoint).unwrap();
    for snapshot in expected {
        run.step(InputState::default()).unwrap();
        assert_eq!(run.snapshot().unwrap(), snapshot);
    }
}

#[test]
fn long_cardinal_walk_never_stalls_on_an_unobstructed_flat_floor() {
    let mut scene = scene();
    scene.entities.insert(
        FLOOR.into(),
        body([0., -0.5, 5.], [22., 1., 18.], "fixed", "box"),
    );
    let player = scene.entities.get_mut(PLAYER).unwrap();
    player.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        json!([0., 0.95, 12.]);
    player.components.insert(
        CHARACTER_CONTROLLER.into(),
        json!(CharacterController {
            max_speed: 12.,
            jump_speed: 8.,
            gravity: 20.,
            step_height: 0.32,
            skin_width: 0.02,
            ground_snap: 0.15,
            ..Default::default()
        }),
    );
    let mut run = make(scene);
    run.advance(5, InputState::default()).unwrap();
    let route = [
        ([-5. / 6., 0.], 60),
        ([0., -5. / 6.], 120),
        ([5. / 6., 0.], 120),
        ([0., 5. / 6.], 120),
        ([-5. / 6., 0.], 60),
    ];
    for _ in 0..3 {
        for (direction, ticks) in route {
            for _ in 0..ticks {
                let before = position(&run);
                run.step(input(direction[0], direction[1], false)).unwrap();
                let after = position(&run);
                let (axis, sign) = if direction[0] != 0. {
                    (0, direction[0].signum())
                } else {
                    (2, direction[1].signum())
                };
                assert!(
                    (after[axis] - before[axis]) * sign > 0.08,
                    "Flat-floor movement stalled at tick{}: {before:?} -> {after:?}; {:?}",
                    run.tick(),
                    run.world().get::<CharacterMotor>(PLAYER).unwrap()
                );
            }
        }
    }
    let p = position(&run);
    assert!(p[0].abs() < 0.02 && (p[2] - 12.).abs() < 0.02, "{p:?}");
}

#[test]
fn leaving_walkable_support_resumes_gravity_and_replays_mid_fall() {
    let mut scene = scene();
    scene.entities.insert(
        FLOOR.into(),
        body([0., -0.5, 0.], [2., 1., 4.], "fixed", "box"),
    );
    scene
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([0., 0.95, 0.]);
    let mut run = make(scene);
    run.advance(5, InputState::default()).unwrap();
    run.advance(25, input(1., 0., false)).unwrap();
    let motor = run.world().get::<CharacterMotor>(PLAYER).unwrap();
    assert!(!motor.grounded && motor.vertical_velocity < 0.);
    assert!(position(&run)[0] > 2. && position(&run)[1] < 0.8);
    let checkpoint = run.checkpoint().unwrap();
    run.advance(20, input(1., 0., false)).unwrap();
    let expected = run.snapshot().unwrap();
    assert!(position(&run)[1] < -1.);
    run.restore(checkpoint).unwrap();
    run.advance(20, input(1., 0., false)).unwrap();
    assert_eq!(run.snapshot().unwrap(), expected);
}

#[test]
fn capsule_steps_onto_a_narrow_walkable_ledge() {
    let mut scene = scene();
    scene.entities.insert(
        FLOOR.into(),
        body([0., -0.5, 5.], [22., 1., 18.], "fixed", "box"),
    );
    scene.entities.insert(
        OBSTACLE.into(),
        body([0., 0.125, -1.5], [0.5, 0.25, 2.], "fixed", "box"),
    );
    let player = scene.entities.get_mut(PLAYER).unwrap();
    player.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        json!([0., 0.95, 12.]);
    player.components.insert(
        CHARACTER_CONTROLLER.into(),
        json!(CharacterController {
            step_height: 0.32,
            jump_speed: 8.,
            ..Default::default()
        }),
    );
    let mut run = make(scene);
    run.advance(5, InputState::default()).unwrap();
    run.advance(166, input(0., -5. / 6., false)).unwrap();
    let p = position(&run);
    assert!(
        p[2] < -1. && p[1] > 1.14,
        "Narrow valid stair must be climbed: {p:?}"
    );
}

#[test]
fn capsule_climbs_adjacent_stair_row_in_its_ascent_direction() {
    let mut scene = scene();
    for step in 0..8 {
        let id = format!("21000000-0000-4000-8000-{step:012}");
        let height = (step + 1) as f32 * 0.25;
        scene.entities.insert(
            id,
            body(
                [step as f32 * 0.5, height * 0.5, -1.5],
                [0.5, height, 2.],
                "fixed",
                "box",
            ),
        );
    }
    let player = scene.entities.get_mut(PLAYER).unwrap();
    player.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        json!([-1.5, 0.95, -1.5]);
    player.components.insert(
        CHARACTER_CONTROLLER.into(),
        json!(CharacterController {
            step_height: 0.32,
            jump_speed: 8.,
            ..Default::default()
        }),
    );
    let mut run = make(scene);
    run.advance(5, InputState::default()).unwrap();
    for _ in 0..160 {
        run.step(input(5. / 6., 0., false)).unwrap();
        if position(&run)[0] >= 3.4 {
            break;
        }
    }
    let p = position(&run);
    assert!(
        p[0] >= 3.4 && p[1] > 2.8,
        "Valid adjacent stair row must be climbed from its low end: {p:?}"
    );
}

#[test]
fn inactive_capsule_keeps_pose_and_restores_before_resuming() {
    let mut app = builder();
    app.add_plugin(engine_core::activation::ActivationPlugin)
        .unwrap();
    let mut run = app.build(scene(), 17).unwrap();
    run.step(input(0.5, 0., false)).unwrap();
    run = run
        .edited_candidate(|w| w.set_entity_active(PLAYER, false))
        .unwrap();
    let pose = position(&run);
    let saved = run.checkpoint().unwrap();
    run.advance(4, input(0.5, 0., false)).unwrap();
    assert_eq!(pose, position(&run));
    let expected = run.checkpoint().unwrap();
    run.restore(saved).unwrap();
    run.advance(4, input(0.5, 0., false)).unwrap();
    assert_eq!(expected, run.checkpoint().unwrap());
    run = run
        .edited_candidate(|w| w.set_entity_active(PLAYER, true))
        .unwrap();
    run.step(input(0.5, 0., false)).unwrap();
    assert_ne!(pose, position(&run));
}
