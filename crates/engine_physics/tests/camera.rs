use engine_core::{EngineBuilder, InputState, Transform};
use engine_features::{
    CAMERA_OBSTRUCTION_STATE, CameraObstruction, CameraObstructionState, FOLLOW_CAMERA,
    FeaturesPlugin, FollowCamera, follow_camera_view,
};
use engine_model::{EntityDef, Scene};
use engine_physics::{
    COLLIDER, Collider, PhysicsCameraPlugin, PhysicsPlugin, RIGID_BODY, RigidBody, sphere_cast,
};
use serde_json::json;
use std::collections::BTreeMap;
const PLAYER: &str = "82000000-0000-4000-8000-000000000001";
const WALL: &str = "82000000-0000-4000-8000-000000000002";
const SENSOR: &str = "82000000-0000-4000-8000-000000000003";
const CAMERA: &str = "82000000-0000-4000-8000-000000000004";
fn body(position: [f32; 3], scale: [f32; 3], sensor: bool) -> EntityDef {
    EntityDef {
        label: "Camera obstacle".into(),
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
                    kind: "fixed".into(),
                    ..Default::default()
                }),
            ),
            (
                COLLIDER.into(),
                json!(Collider {
                    shape: "box".into(),
                    sensor
                }),
            ),
        ]),
    }
}
fn fixture(bridge: bool) -> (EngineBuilder, Scene) {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(PhysicsPlugin).unwrap();
    builder.add_plugin(FeaturesPlugin).unwrap();
    if bridge {
        builder.add_plugin(PhysicsCameraPlugin).unwrap();
    }
    let camera = FollowCamera {
        target: PLAYER.into(),
        offset: [0.; 3],
        distance: 7.,
        yaw: 0.,
        pitch: 0.,
        obstruction: Some(CameraObstruction {
            radius: 0.2,
            margin: 0.03,
            min_distance: 0.05,
            exclude: vec![PLAYER.into()],
        }),
        ..Default::default()
    };
    let scene = Scene {
        schema_version: 1,
        id: "82000000-0000-4000-8000-000000000000".into(),
        label: "Sphere camera fixture".into(),
        entities: BTreeMap::from([
            (PLAYER.into(), body([0.; 3], [1.; 3], false)),
            (WALL.into(), body([0., 0., 3.], [8., 8., 1.], false)),
            (SENSOR.into(), body([0., 0., 1.], [8., 8., 0.1], true)),
            (
                CAMERA.into(),
                EntityDef {
                    label: "Camera".into(),
                    parent: None,
                    components: BTreeMap::from([(FOLLOW_CAMERA.into(), json!(camera))]),
                },
            ),
        ]),
    };
    (builder, scene)
}
#[test]
fn sphere_sweep_works_at_tick_zero_excludes_player_and_sensors_and_pulls_camera_in() {
    let (builder, scene) = fixture(true);
    let engine = builder.build(scene, 1).unwrap();
    let hit = sphere_cast(
        engine.world(),
        [0.; 3],
        [0., 0., 4.],
        7.,
        0.2,
        &[PLAYER.into()],
    )
    .unwrap()
    .unwrap();
    assert_eq!(hit.entity_id, WALL);
    assert!((hit.distance - 2.3).abs() < 0.00001, "{hit:?}");
    assert!((hit.point[2] - 2.5).abs() < 0.00001, "{hit:?}");
    assert!(hit.normal[2] < -0.9999, "{hit:?}");
    let state = engine
        .world()
        .get::<CameraObstructionState>(CAMERA)
        .unwrap();
    assert_eq!(state.hit.as_deref(), Some(WALL));
    assert!((state.distance - 2.27).abs() < 0.00001);
    assert!(!state.minimum_limited);
    assert_eq!(
        follow_camera_view(engine.world())
            .unwrap()
            .unwrap()
            .distance,
        state.distance
    );
    assert_eq!(
        sphere_cast(engine.world(), [0.; 3], [0., 0., 1.], 7., 0.2, &[])
            .unwrap()
            .unwrap()
            .entity_id,
        PLAYER
    );
}
#[test]
fn moving_obstacle_releases_camera_and_checkpoint_keeps_full_future_state() {
    let (mut builder, scene) = fixture(true);
    builder
        .register_action("move_wall", "Move obstacle", 0., 1.)
        .unwrap();
    builder
        .add_system(
            engine_core::SystemDescriptor::new("fixture.move_wall").before("physics.step"),
            |world, context| {
                if context.input.action("move_wall") > 0. {
                    world.get_mut::<Transform>(WALL).unwrap().translation[0] = 20.;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(scene, 17).unwrap();
    engine.step(InputState::default()).unwrap();
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&engine.checkpoint().unwrap()).unwrap())
            .unwrap();
    let input = InputState {
        actions: [("move_wall".into(), 1.)].into(),
        messages: Vec::new(),
    };
    engine.advance(20, input.clone()).unwrap();
    assert_eq!(
        follow_camera_view(engine.world())
            .unwrap()
            .unwrap()
            .distance,
        7.
    );
    let expected = engine.snapshot().unwrap();
    engine.restore(checkpoint).unwrap();
    engine.advance(20, input).unwrap();
    assert_eq!(engine.snapshot().unwrap(), expected);
}
#[test]
fn overlapping_target_reports_minimum_limit_and_missing_bridge_is_rejected() {
    let (builder, mut scene) = fixture(true);
    scene
        .entities
        .get_mut(WALL)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([0., 0., 0.]);
    let engine = builder.build(scene, 17).unwrap();
    let state = engine
        .world()
        .get::<CameraObstructionState>(CAMERA)
        .unwrap();
    assert!(state.minimum_limited);
    assert_eq!(state.distance, 0.05);
    let (builder, scene) = fixture(false);
    let error = builder.build(scene, 17).err().unwrap();
    assert!(error.contains("PhysicsCameraPlugin"), "{error}");
}
#[test]
fn invalid_query_and_forged_camera_resolution_fail_without_replacing_the_runtime() {
    let (builder, scene) = fixture(true);
    let mut engine = builder.build(scene, 17).unwrap();
    assert!(sphere_cast(engine.world(), [0.; 3], [0.; 3], 2., 0.2, &[]).is_err());
    assert!(sphere_cast(engine.world(), [0.; 3], [0., 0., 1.], 2., f32::NAN, &[]).is_err());
    assert!(sphere_cast(engine.world(), [0.; 3], [f32::MAX, 0., 0.], 2., 0.2, &[]).is_err());
    let before = engine.snapshot().unwrap();
    let mut checkpoint = engine.checkpoint().unwrap();
    checkpoint
        .scene
        .entities
        .get_mut(CAMERA)
        .unwrap()
        .components
        .get_mut(CAMERA_OBSTRUCTION_STATE)
        .unwrap()["distance"] = json!(6.);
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
    assert!(
        engine
            .restore(checkpoint)
            .unwrap_err()
            .contains("disagrees")
    );
    assert_eq!(engine.snapshot().unwrap(), before);
}

#[test]
fn authoring_preview_uses_authored_distance_without_starting_physics() {
    let (builder, scene) = fixture(true);
    let preview = builder.for_preview().build(scene, 17).unwrap();
    assert_eq!(
        follow_camera_view(preview.world())
            .unwrap()
            .unwrap()
            .distance,
        7.
    );
    assert!(
        preview
            .world()
            .get::<CameraObstructionState>(CAMERA)
            .is_none()
    );
}

#[test]
fn camera_spawned_after_bridge_has_a_checkpointable_pending_state() {
    let (mut builder, mut scene) = fixture(true);
    scene.entities.remove(CAMERA).unwrap();
    builder
        .add_system(
            engine_core::SystemDescriptor::new("fixture.spawn_camera")
                .after("physics.camera_obstruction"),
            |world, _| {
                if !world.contains(CAMERA) {
                    world.spawn(CAMERA, fixture(false).1.entities.remove(CAMERA).unwrap())?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(scene, 17).unwrap();
    engine.step(InputState::default()).unwrap();
    assert!(
        engine
            .world()
            .get::<CameraObstructionState>(CAMERA)
            .is_none()
    );
    assert_eq!(
        follow_camera_view(engine.world())
            .unwrap()
            .unwrap()
            .distance,
        7.
    );
    let checkpoint = engine.checkpoint().unwrap();
    engine.step(InputState::default()).unwrap();
    let expected = engine.snapshot().unwrap();
    assert!(
        engine
            .world()
            .get::<CameraObstructionState>(CAMERA)
            .is_some()
    );
    engine.restore(checkpoint).unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(engine.snapshot().unwrap(), expected);
}

#[test]
fn composition_samples_current_obstruction_in_either_plugin_order() {
    use engine_features::{
        CameraCompositionPlugin, CameraOverrideRequest, CameraSource, request_camera_override,
    };
    for composition_first in [false, true] {
        let (mut builder, scene) = fixture(false);
        if composition_first {
            builder.add_plugin(CameraCompositionPlugin).unwrap();
        }
        builder.add_plugin(PhysicsCameraPlugin).unwrap();
        if !composition_first {
            builder.add_plugin(CameraCompositionPlugin).unwrap();
        }
        builder
            .add_system(
                engine_core::SystemDescriptor::new("fixture.move_wall").before("physics.step"),
                |world, _| {
                    world.get_mut::<Transform>(WALL).unwrap().translation[0] = 20.;
                    Ok(())
                },
            )
            .unwrap();
        let mut engine = builder.build(scene, 1).unwrap();
        let owner = engine.world().entity_lifetime(PLAYER).unwrap();
        let provider = engine.world().entity_lifetime(CAMERA).unwrap();
        engine = engine
            .edited_candidate(|world| {
                request_camera_override(
                    world,
                    CameraOverrideRequest {
                        owner,
                        source: CameraSource::Follow { camera: provider },
                        priority: 1,
                        blend_ticks: 0,
                    },
                )?;
                Ok(())
            })
            .unwrap();
        engine.step(InputState::default()).unwrap();
        assert_eq!(
            follow_camera_view(engine.world())
                .unwrap()
                .unwrap()
                .distance,
            7.
        );
    }
}
