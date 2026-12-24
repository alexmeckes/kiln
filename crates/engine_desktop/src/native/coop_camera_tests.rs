use super::*;
use crate::native::coop::{CoopJoinConfig, NativeCoopSession};
use engine_core::{EngineBuilder, SystemDescriptor, Transform};
use engine_features::{FeaturesPlugin, follow_camera_view};
use engine_runtime::{
    Simulation,
    network::{
        NETWORK_INPUTS, NETWORK_OWNER, NetworkPlugin, NetworkServer, owned_action,
        transport::{NativeNetworkHost, NativeTransportConfig},
    },
};
use serde_json::json;
use std::collections::BTreeMap;
use std::f32::consts::FRAC_PI_2;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::Duration;

const PLATFORM_ID: &str = "c00c0000-0000-4000-8000-000000000001";
const ALICE_ID: &str = "c00c0000-0000-4000-8000-000000000011";
const SAM_ID: &str = "c00c0000-0000-4000-8000-000000000012";
const CAM_ID: &str = "c00c0000-0000-4000-8000-000000000020";
const CAM_TARGET_ID: &str = "c00c0000-0000-4000-8000-000000000021";

fn quat_from_yaw(yaw: f32) -> [f32; 4] {
    let half = yaw * 0.5;
    [0.0, half.sin(), 0.0, half.cos()]
}

fn approx_eq(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

fn vec3_approx_eq(a: [f32; 3], b: [f32; 3], eps: f32) -> bool {
    approx_eq(a[0], b[0], eps) && approx_eq(a[1], b[1], eps) && approx_eq(a[2], b[2], eps)
}

#[test]
fn coop_camera_config_validation_enforces_all_bounds_and_finiteness() {
    let default = CoopCameraConfig::default();
    assert_eq!(default.mode, CoopCameraMode::Auto);
    assert_eq!(default.third_person_distance, 6.0);
    assert_eq!(default.third_person_height, 2.4);
    assert_eq!(default.first_person_eye_height, 1.6);
    assert!(!default.follow_platform_yaw);
    default.validate().unwrap();

    // Exact boundaries accepted
    CoopCameraConfig {
        mode: CoopCameraMode::ThirdPerson,
        third_person_distance: MIN_THIRD_PERSON_DISTANCE,
        third_person_height: MIN_THIRD_PERSON_HEIGHT,
        first_person_eye_height: MIN_FIRST_PERSON_EYE_HEIGHT,
        follow_platform_yaw: true,
    }
    .validate()
    .unwrap();
    CoopCameraConfig {
        mode: CoopCameraMode::FirstPerson,
        third_person_distance: MAX_THIRD_PERSON_DISTANCE,
        third_person_height: MAX_THIRD_PERSON_HEIGHT,
        first_person_eye_height: MAX_FIRST_PERSON_EYE_HEIGHT,
        follow_platform_yaw: false,
    }
    .validate()
    .unwrap();

    // Out-of-range and non-finite rejected
    for bad_dist in [0.49, 64.01, -1.0, f32::NAN, f32::INFINITY] {
        assert!(
            CoopCameraConfig {
                third_person_distance: bad_dist,
                ..default
            }
            .validate()
            .is_err()
        );
    }
    for bad_height in [-16.01, 32.01, f32::NAN, f32::NEG_INFINITY] {
        assert!(
            CoopCameraConfig {
                third_person_height: bad_height,
                ..default
            }
            .validate()
            .is_err()
        );
    }
    for bad_eye in [-4.01, 8.01, f32::NAN, f32::INFINITY] {
        assert!(
            CoopCameraConfig {
                first_person_eye_height: bad_eye,
                ..default
            }
            .validate()
            .is_err()
        );
    }

    // Mode parsing & cycling
    assert_eq!(CoopCameraMode::parse("auto").unwrap(), CoopCameraMode::Auto);
    assert_eq!(
        CoopCameraMode::parse("third-person").unwrap(),
        CoopCameraMode::ThirdPerson
    );
    assert_eq!(
        CoopCameraMode::parse("first-person").unwrap(),
        CoopCameraMode::FirstPerson
    );
    assert_eq!(
        CoopCameraMode::parse("scene").unwrap(),
        CoopCameraMode::Scene
    );
    assert!(CoopCameraMode::parse("orbit").is_err());

    assert_eq!(CoopCameraMode::Auto.cycle(), CoopCameraMode::FirstPerson);
    assert_eq!(
        CoopCameraMode::ThirdPerson.cycle(),
        CoopCameraMode::FirstPerson
    );
    assert_eq!(CoopCameraMode::FirstPerson.cycle(), CoopCameraMode::Scene);
    assert_eq!(CoopCameraMode::Scene.cycle(), CoopCameraMode::ThirdPerson);
}

#[test]
fn coop_camera_first_person_third_person_and_scene_fallback_math() {
    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "c00c0000-0000-4000-8000-000000000009",
        "label": "Coop Camera Math",
        "entities": {
            ALICE_ID: {
                "label": "Alice",
                "components": {
                    "engine.transform3d@1": {
                        "translation": [4.0, 1.0, -3.0],
                        "rotation": quat_from_yaw(FRAC_PI_2),
                        "scale": [1.0, 1.0, 1.0]
                    },
                    NETWORK_OWNER: { "peer": "alice" }
                }
            },
            CAM_TARGET_ID: {
                "label": "Center",
                "components": {
                    "engine.transform3d@1": Transform::default()
                }
            },
            CAM_ID: {
                "label": "SceneCamera",
                "components": {
                    "engine.follow_camera@1": {
                        "target": CAM_TARGET_ID,
                        "offset": [0.0, 2.0, 0.0],
                        "distance": 18.0,
                        "yaw": 0.25,
                        "pitch": 0.5
                    }
                }
            }
        }
    }))
    .unwrap();

    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder.add_plugin(NetworkPlugin).unwrap();
    let sim = Simulation::from_builder(builder, scene, 1).unwrap();
    let fallback = follow_camera_view(sim.engine().world()).unwrap().unwrap();
    let hash_before = sim.engine().state_hash().unwrap();

    // 1) Auto mode for owned peer ("alice") -> third-person behind Alice (yaw = +PI/2, so behind is +X, forward is -X)
    let mut state = CoopCameraState::default();
    let cfg = CoopCameraConfig::default();
    let tp_view = resolve_coop_camera(&sim, "alice", &cfg, &mut state, Some(&fallback))
        .unwrap()
        .expect("third-person camera resolved");
    let tp_eye = coop_camera_eye(&tp_view);
    assert!(
        vec3_approx_eq(tp_view.target, [4.0, 1.0 + 1.6 * 0.85, -3.0], 1e-4),
        "unexpected 3P target: {:?}",
        tp_view.target
    );
    assert!(
        vec3_approx_eq(tp_eye, [4.0 + 6.0, 1.0 + 2.4, -3.0], 1e-4),
        "unexpected 3P eye: {:?}",
        tp_eye
    );
    assert!(approx_eq(tp_view.yaw, FRAC_PI_2, 1e-4));

    // 2) First-person mode -> eye at entity_pos + up * first_person_eye_height looking forward (-X for yaw +PI/2)
    let fp_cfg = CoopCameraConfig {
        mode: CoopCameraMode::FirstPerson,
        ..cfg
    };
    let fp_view = resolve_coop_camera(&sim, "alice", &fp_cfg, &mut state, Some(&fallback))
        .unwrap()
        .expect("first-person camera resolved");
    let fp_eye = coop_camera_eye(&fp_view);
    let fp_fwd = coop_camera_forward(&fp_view);
    assert!(
        vec3_approx_eq(fp_eye, [4.0, 1.0 + 1.6, -3.0], 1e-4),
        "unexpected 1P eye: {:?}",
        fp_eye
    );
    assert!(
        vec3_approx_eq(fp_fwd, [-1.0, 0.0, 0.0], 1e-4),
        "unexpected 1P forward: {:?}",
        fp_fwd
    );

    // 2b) Optional pitch in first-person tilts look direction upward without moving eye
    state.apply_look_delta(0.0, 0.3).unwrap();
    let fp_pitched = resolve_coop_camera(&sim, "alice", &fp_cfg, &mut state, Some(&fallback))
        .unwrap()
        .unwrap();
    assert!(vec3_approx_eq(
        coop_camera_eye(&fp_pitched),
        [4.0, 2.6, -3.0],
        1e-4
    ));
    assert!(approx_eq(
        coop_camera_forward(&fp_pitched)[1],
        0.3_f32.sin(),
        1e-4
    ));

    // 3) Scene mode -> returns exact authored scene fallback
    let scene_cfg = CoopCameraConfig {
        mode: CoopCameraMode::Scene,
        ..cfg
    };
    let scene_view = resolve_coop_camera(&sim, "alice", &scene_cfg, &mut state, Some(&fallback))
        .unwrap()
        .unwrap();
    assert_eq!(scene_view, fallback);

    // 4) Unowned peer in Auto mode -> falls back cleanly to authored scene camera
    let mut spectator_state = CoopCameraState::default();
    let spectator_view = resolve_coop_camera(
        &sim,
        "spectator",
        &cfg,
        &mut spectator_state,
        Some(&fallback),
    )
    .unwrap()
    .unwrap();
    assert_eq!(spectator_view, fallback);
    assert!(!spectator_state.has_owned_target());
    assert_eq!(
        cfg.mode.hud_tag(spectator_state.has_owned_target()),
        "SCENE"
    );

    // Zero mutation of deterministic simulation state
    assert_eq!(sim.engine().state_hash().unwrap(), hash_before);
}

#[test]
fn coop_camera_follow_platform_yaw_tracks_rotating_parent_and_holds_world_yaw_when_disabled() {
    let make_sim = || {
        let scene: engine_model::Scene = serde_json::from_value(json!({
            "schema_version": 1,
            "id": "c00c0000-0000-4000-8000-00000000000a",
            "label": "Rotating Deck Test",
            "entities": {
                PLATFORM_ID: {
                    "label": "RotatingDeck",
                    "components": {
                        "engine.transform3d@1": Transform::default()
                    }
                },
                ALICE_ID: {
                    "label": "AliceOnDeck",
                    "parent": PLATFORM_ID,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [2.0, 0.5, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        NETWORK_OWNER: { "peer": "alice" }
                    }
                }
            }
        }))
        .unwrap();

        let mut builder = EngineBuilder::new();
        builder.add_plugin(NetworkPlugin).unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.spin_deck").writes("engine.transform3d@1"),
                |world, ctx| {
                    let yaw = (world.tick() as f32 + 1.0) * ctx.dt * 1.2;
                    world
                        .get_mut::<Transform>(PLATFORM_ID)
                        .ok_or("Missing platform")?
                        .rotation = quat_from_yaw(yaw);
                    Ok(())
                },
            )
            .unwrap();
        Simulation::from_builder(builder, scene, 1).unwrap()
    };

    let mut sim = make_sim();
    let mut follow_ctrl = CoopCameraController::new(CoopCameraConfig {
        mode: CoopCameraMode::ThirdPerson,
        follow_platform_yaw: true,
        ..Default::default()
    })
    .unwrap();
    let mut world_hold_ctrl = CoopCameraController::new(CoopCameraConfig {
        mode: CoopCameraMode::ThirdPerson,
        follow_platform_yaw: false,
        ..Default::default()
    })
    .unwrap();

    // Initial tick (platform yaw = 0)
    let initial_follow = follow_ctrl.resolve(&sim, "alice", None).unwrap().unwrap();
    let initial_hold = world_hold_ctrl
        .resolve(&sim, "alice", None)
        .unwrap()
        .unwrap();
    assert!(approx_eq(initial_follow.yaw, 0.0, 1e-4));
    assert!(approx_eq(initial_hold.yaw, 0.0, 1e-4));

    // Spin platform across 30 ticks (~0.6 rad total)
    for _ in 0..30 {
        sim.step(Default::default()).unwrap();
        let follow_view = follow_ctrl.resolve(&sim, "alice", None).unwrap().unwrap();
        let hold_view = world_hold_ctrl
            .resolve(&sim, "alice", None)
            .unwrap()
            .unwrap();
        let expected_platform_yaw = quat_yaw(
            sim.engine()
                .world()
                .world_transform(PLATFORM_ID)
                .unwrap()
                .rotation,
        );
        assert!(
            approx_eq(follow_view.yaw, expected_platform_yaw, 1e-3),
            "expected follow_platform_yaw=true to match deck yaw {expected_platform_yaw}, got {}",
            follow_view.yaw
        );
        assert!(
            approx_eq(hold_view.yaw, 0.0, 1e-4),
            "expected follow_platform_yaw=false to hold world yaw 0.0, got {}",
            hold_view.yaw
        );
    }

    // Calling resolve multiple times on the same tick must not double-count yaw delta
    let before_repeat = follow_ctrl.resolve(&sim, "alice", None).unwrap().unwrap();
    let after_repeat = follow_ctrl.resolve(&sim, "alice", None).unwrap().unwrap();
    assert!(approx_eq(before_repeat.yaw, after_repeat.yaw, 1e-6));
}

#[test]
fn coop_camera_follow_platform_yaw_supports_character_ride_attachment() {
    let kinematic_body = engine_physics::RigidBody {
        kind: "kinematic".into(),
        ..Default::default()
    };
    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "c00c0000-0000-4000-8000-00000000000b",
        "label": "CharacterRide Deck Test",
        "entities": {
            PLATFORM_ID: {
                "label": "MovingDeck",
                "components": {
                    "engine.transform3d@1": {
                        "translation": [0.0, -0.2, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [16.0, 0.4, 16.0]
                    },
                    "engine.rigid_body@1": kinematic_body,
                    "engine.collider@1": { "shape": "box", "sensor": false },
                    "engine.character_platform@1": { "rotating": true }
                }
            },
            ALICE_ID: {
                "label": "AliceRider",
                "components": {
                    "engine.transform3d@1": {
                        "translation": [1.0, 0.92, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [0.8, 1.8, 0.8]
                    },
                    "engine.rigid_body@1": kinematic_body,
                    "engine.collider@1": { "shape": "capsule", "sensor": false },
                    "engine.character_controller@1": {},
                    "engine.character_motor@1": {},
                    "engine.character_ride@1": {
                        "turn": true,
                        "inherit_velocity": true
                    },
                    NETWORK_OWNER: { "peer": "alice" }
                }
            }
        }
    }))
    .unwrap();

    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_physics::PhysicsPlugin).unwrap();
    builder.add_plugin(NetworkPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.rotate_ride_deck").before("physics.step"),
            |world, _ctx| {
                use engine_core::kinematic_commands::*;
                let done: Vec<_> = world
                    .resource::<KinematicCommands<3>>()
                    .unwrap()
                    .records
                    .iter()
                    .filter(|record| record.outcome.is_some())
                    .map(|record| record.id)
                    .collect();
                for id in done {
                    acknowledge_kinematic_command::<3>(world, id)?;
                }
                let deck = world.entity_lifetime(PLATFORM_ID).unwrap();
                engine_physics::queue_platform_move(
                    world,
                    &deck,
                    engine_core::rotation_move::RotationMove {
                        displacement: [0.0, 0.0, 0.0],
                        pivot: [0.0, 0.0, 0.0],
                        axis: [0.0, 1.0, 0.0],
                        angle: 0.04,
                        max_pair_tests: 256,
                        max_samples: 256,
                    },
                )
                .map(|_| ())
            },
        )
        .unwrap();
    let mut sim = Simulation::from_builder(builder, scene, 1).unwrap();

    // Settle the rider onto the deck so physics populates `engine.character_ride@1.attachment`.
    for _ in 0..4 {
        sim.step(Default::default()).unwrap();
    }
    let ride_json = sim
        .engine()
        .world()
        .component_json(ALICE_ID, CHARACTER_RIDE_COMPONENT)
        .unwrap()
        .expect("character_ride component present");
    assert_eq!(
        ride_json["attachment"]["platform"]["entity_id"].as_str(),
        Some(PLATFORM_ID),
        "expected physics to attach Alice to MovingDeck"
    );

    let mut follow_ctrl = CoopCameraController::new(CoopCameraConfig {
        mode: CoopCameraMode::ThirdPerson,
        follow_platform_yaw: true,
        ..Default::default()
    })
    .unwrap();
    let mut hold_ctrl = CoopCameraController::new(CoopCameraConfig {
        mode: CoopCameraMode::ThirdPerson,
        follow_platform_yaw: false,
        ..Default::default()
    })
    .unwrap();

    let initial_follow = follow_ctrl.resolve(&sim, "alice", None).unwrap().unwrap();
    let initial_hold = hold_ctrl.resolve(&sim, "alice", None).unwrap().unwrap();
    let start_platform_yaw = quat_yaw(
        sim.engine()
            .world()
            .world_transform(PLATFORM_ID)
            .unwrap()
            .rotation,
    );

    for _ in 0..12 {
        sim.step(Default::default()).unwrap();
        let follow_view = follow_ctrl.resolve(&sim, "alice", None).unwrap().unwrap();
        let hold_view = hold_ctrl.resolve(&sim, "alice", None).unwrap().unwrap();
        let platform_yaw = quat_yaw(
            sim.engine()
                .world()
                .world_transform(PLATFORM_ID)
                .unwrap()
                .rotation,
        );
        let expected_follow =
            wrap_angle(initial_follow.yaw + wrap_angle(platform_yaw - start_platform_yaw));
        assert!(
            approx_eq(wrap_angle(follow_view.yaw - expected_follow), 0.0, 1e-2),
            "expected follow_platform_yaw=true to track deck yaw {expected_follow}, got {}",
            follow_view.yaw
        );
        assert!(
            approx_eq(wrap_angle(hold_view.yaw - initial_hold.yaw), 0.0, 1e-2),
            "expected follow_platform_yaw=false to hold world yaw {}, got {}",
            initial_hold.yaw,
            hold_view.yaw
        );
    }
}

#[test]
fn coop_two_live_clients_resolve_independent_cameras_with_identical_checkpoints() {
    let scene: engine_model::Scene = serde_json::from_value(json!({
        "schema_version": 1,
        "id": "c00c0000-0000-4000-8000-00000000000c",
        "label": "Two-Client Coop Camera Integration",
        "entities": {
            ALICE_ID: {
                "label": "AliceCharacter",
                "components": {
                    "engine.transform3d@1": {
                        "translation": [-8.0, 0.0, 0.0],
                        "rotation": quat_from_yaw(0.0),
                        "scale": [1.0, 1.0, 1.0]
                    },
                    NETWORK_OWNER: { "peer": "alice" }
                }
            },
            SAM_ID: {
                "label": "SamCharacter",
                "components": {
                    "engine.transform3d@1": {
                        "translation": [8.0, 0.0, 0.0],
                        "rotation": quat_from_yaw(FRAC_PI_2),
                        "scale": [1.0, 1.0, 1.0]
                    },
                    NETWORK_OWNER: { "peer": "sam" }
                }
            },
            CAM_TARGET_ID: {
                "label": "ArenaCenter",
                "components": {
                    "engine.transform3d@1": Transform::default()
                }
            },
            CAM_ID: {
                "label": "SharedSceneCamera",
                "components": {
                    "engine.follow_camera@1": {
                        "target": CAM_TARGET_ID,
                        "offset": [0.0, 4.0, 0.0],
                        "distance": 24.0,
                        "yaw": 0.0,
                        "pitch": 0.55
                    }
                }
            }
        }
    }))
    .unwrap();

    let make_sim = || {
        let mut builder = EngineBuilder::new();
        builder
            .set_application_identity(
                &engine_core::canonical_hash(&"desktop-coop-camera-it-v1").unwrap(),
            )
            .unwrap();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder.add_plugin(NetworkPlugin).unwrap();
        builder
            .register_action("move_x", "Horizontal motion", -1.0, 1.0)
            .unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.coop_camera_motion")
                    .reads(NETWORK_INPUTS)
                    .reads(NETWORK_OWNER)
                    .writes("engine.transform3d@1"),
                |world, ctx| {
                    for id in world.query::<NetworkOwner>() {
                        let dx = owned_action(world, &id, "move_x");
                        world
                            .get_mut::<Transform>(&id)
                            .ok_or("Missing entity transform")?
                            .translation[0] += dx * ctx.dt * 6.0;
                    }
                    Ok(())
                },
            )
            .unwrap();
        Simulation::from_builder(builder, scene.clone(), 42).unwrap()
    };

    let alice_secret = "coop-camera-secret-alice-0000000000000000";
    let sam_secret = "coop-camera-secret-sam-000000000000000000";
    let tickets = BTreeMap::from([
        ("alice".into(), alice_secret.to_owned()),
        ("sam".into(), sam_secret.to_owned()),
    ]);
    let network = NetworkServer::new(make_sim(), "coop-cam-session".into(), tickets).unwrap();
    let host = NativeNetworkHost::bind(
        network,
        scene.clone(),
        42,
        NativeTransportConfig::new("127.0.0.1:0".parse().unwrap()),
    )
    .unwrap();
    let addr = host.local_addr();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let server_thread = thread::spawn(move || host.serve_until(stop_thread));

    let alice_cfg = CoopJoinConfig::new(addr, "alice".into(), alice_secret.to_owned(), 2).unwrap();
    let sam_cfg = CoopJoinConfig::new(addr, "sam".into(), sam_secret.to_owned(), 2).unwrap();

    let mut alice = NativeCoopSession::connect_tcp(alice_cfg, make_sim()).unwrap();
    let mut sam = NativeCoopSession::connect_tcp(sam_cfg, make_sim()).unwrap();

    // Drive distinct inputs so Alice moves further left and Sam moves further right.
    for _ in 0..10 {
        alice
            .step_actions(BTreeMap::from([("move_x".into(), -1.0)]))
            .unwrap();
        sam.step_actions(BTreeMap::from([("move_x".into(), 1.0)]))
            .unwrap();
        thread::sleep(Duration::from_millis(5));
    }

    // Wait briefly for both clients to converge onto the same authoritative tick.
    for _ in 0..40 {
        alice.poll_authoritative().unwrap();
        sam.poll_authoritative().unwrap();
        if alice.stats().server_tick > 0
            && alice.simulation().engine().tick() == sam.simulation().engine().tick()
            && alice.simulation().engine().state_hash().unwrap()
                == sam.simulation().engine().state_hash().unwrap()
        {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    let alice_ckpt_before = alice.simulation().engine().checkpoint().unwrap();
    let sam_ckpt_before = sam.simulation().engine().checkpoint().unwrap();
    assert_eq!(
        alice_ckpt_before, sam_ckpt_before,
        "both co-op clients must share identical deterministic checkpoints"
    );

    let alice_pos = alice
        .simulation()
        .engine()
        .world()
        .world_transform(ALICE_ID)
        .unwrap()
        .translation;
    let sam_pos = sam
        .simulation()
        .engine()
        .world()
        .world_transform(SAM_ID)
        .unwrap()
        .translation;
    assert!(
        alice_pos[0] <= -8.0,
        "Alice should be at/left of -8.0, got {:?}",
        alice_pos
    );
    assert!(
        sam_pos[0] >= 8.0,
        "Sam should be at/right of +8.0, got {:?}",
        sam_pos
    );

    let alice_scene_cam = follow_camera_view(alice.simulation().engine().world()).unwrap();
    let sam_scene_cam = follow_camera_view(sam.simulation().engine().world()).unwrap();
    assert_eq!(alice_scene_cam, sam_scene_cam);

    // 1) Auto (3P) mode: each client resolves its own independent local camera
    let mut alice_cam = CoopCameraController::new(CoopCameraConfig::default()).unwrap();
    let mut sam_cam = CoopCameraController::new(CoopCameraConfig::default()).unwrap();

    let alice_3p = alice_cam
        .resolve(alice.simulation(), "alice", alice_scene_cam.as_ref())
        .unwrap()
        .expect("alice 3P camera");
    let sam_3p = sam_cam
        .resolve(sam.simulation(), "sam", sam_scene_cam.as_ref())
        .unwrap()
        .expect("sam 3P camera");

    assert_eq!(alice_cam.hud_tag(), "3P");
    assert_eq!(sam_cam.hud_tag(), "3P");
    assert!(vec3_approx_eq(
        alice_3p.target,
        [alice_pos[0], alice_pos[1] + 1.6 * 0.85, alice_pos[2]],
        1e-4
    ));
    assert!(vec3_approx_eq(
        sam_3p.target,
        [sam_pos[0], sam_pos[1] + 1.6 * 0.85, sam_pos[2]],
        1e-4
    ));
    assert!(
        (sam_3p.target[0] - alice_3p.target[0]).abs() >= 16.0,
        "Alice and Sam 3P camera targets must track their distinct characters"
    );
    assert!(vec3_approx_eq(
        coop_camera_eye(&alice_3p),
        [alice_pos[0], alice_pos[1] + 2.4, alice_pos[2] + 6.0],
        1e-4
    ));
    assert!(vec3_approx_eq(
        coop_camera_eye(&sam_3p),
        [sam_pos[0] + 6.0, sam_pos[1] + 2.4, sam_pos[2]],
        1e-4
    ));

    // 2) First-person mode (cycled independently per client)
    assert_eq!(alice_cam.cycle_mode(), CoopCameraMode::FirstPerson);
    assert_eq!(sam_cam.cycle_mode(), CoopCameraMode::FirstPerson);
    let alice_1p = alice_cam
        .resolve(alice.simulation(), "alice", alice_scene_cam.as_ref())
        .unwrap()
        .expect("alice 1P camera");
    let sam_1p = sam_cam
        .resolve(sam.simulation(), "sam", sam_scene_cam.as_ref())
        .unwrap()
        .expect("sam 1P camera");

    assert_eq!(alice_cam.hud_tag(), "1P");
    assert_eq!(sam_cam.hud_tag(), "1P");
    assert!(vec3_approx_eq(
        coop_camera_eye(&alice_1p),
        [alice_pos[0], alice_pos[1] + 1.6, alice_pos[2]],
        1e-4
    ));
    assert!(vec3_approx_eq(
        coop_camera_eye(&sam_1p),
        [sam_pos[0], sam_pos[1] + 1.6, sam_pos[2]],
        1e-4
    ));
    assert!(vec3_approx_eq(
        coop_camera_forward(&alice_1p),
        [0.0, 0.0, -1.0],
        1e-4
    ));
    assert!(vec3_approx_eq(
        coop_camera_forward(&sam_1p),
        [-1.0, 0.0, 0.0],
        1e-4
    ));

    // 3) Alice switches to Scene camera while Sam stays in 1P — completely independent!
    assert_eq!(alice_cam.cycle_mode(), CoopCameraMode::Scene);
    let alice_scene = alice_cam
        .resolve(alice.simulation(), "alice", alice_scene_cam.as_ref())
        .unwrap();
    let sam_still_1p = sam_cam
        .resolve(sam.simulation(), "sam", sam_scene_cam.as_ref())
        .unwrap()
        .unwrap();
    assert_eq!(alice_cam.hud_tag(), "SCENE");
    assert_eq!(sam_cam.hud_tag(), "1P");
    assert_eq!(alice_scene, alice_scene_cam);
    assert_ne!(Some(sam_still_1p), sam_scene_cam);

    // Deterministic checkpoints remain 100% identical and untouched by presentation cameras!
    let alice_ckpt_after = alice.simulation().engine().checkpoint().unwrap();
    let sam_ckpt_after = sam.simulation().engine().checkpoint().unwrap();
    assert_eq!(alice_ckpt_after, alice_ckpt_before);
    assert_eq!(sam_ckpt_after, sam_ckpt_before);
    assert_eq!(alice_ckpt_after, sam_ckpt_after);

    alice.disconnect().unwrap();
    sam.disconnect().unwrap();
    stop.store(true, Ordering::Relaxed);
    server_thread.join().unwrap().unwrap();
}
