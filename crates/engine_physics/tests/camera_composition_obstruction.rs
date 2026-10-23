use engine_core::{Engine, EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use engine_physics::*;
use serde_json::json;
use std::collections::BTreeMap;
const OWNER: &str = "83000000-0000-4000-8000-000000000001";
const WALL: &str = "83000000-0000-4000-8000-000000000002";
const CAMERA: &str = "83000000-0000-4000-8000-000000000003";
fn fixture(wall: [f32; 3], scale: [f32; 3]) -> Engine {
    let mut b = EngineBuilder::new();
    b.add_plugin(PhysicsPlugin).unwrap();
    b.add_plugin(FeaturesPlugin).unwrap();
    b.add_plugin(CameraCompositionPlugin).unwrap();
    b.add_plugin(PhysicsCameraPlugin).unwrap();
    b.add_plugin(PhysicsCameraCompositionPlugin).unwrap();
    b.enable_player_controls("pause").unwrap();
    b.register_action("move_wall", "Move obstacle", 0., 1.)
        .unwrap();
    b.add_system(
        SystemDescriptor::new("fixture.move").before("physics.step"),
        |w, c| {
            if c.input.action("move_wall") > 0. {
                w.get_mut::<Transform>(WALL).unwrap().translation[0] = 30.;
            }
            Ok(())
        },
    )
    .unwrap();
    let entity = |components: BTreeMap<String, serde_json::Value>| EntityDef {
        label: "Camera fixture".into(),
        parent: None,
        components,
    };
    let scene = Scene {
        schema_version: 1,
        id: "83000000-0000-4000-8000-000000000000".into(),
        label: "Final camera".into(),
        entities: BTreeMap::from([
            (
                OWNER.into(),
                entity(BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    json!(Transform::default()),
                )])),
            ),
            (
                WALL.into(),
                entity(BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: wall,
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
                            sensor: false
                        }),
                    ),
                ])),
            ),
            (
                CAMERA.into(),
                entity(BTreeMap::from([(
                    FOLLOW_CAMERA.into(),
                    json!(FollowCamera {
                        target: OWNER.into(),
                        offset: [0.; 3],
                        yaw: 0.,
                        pitch: 0.,
                        distance: 8.,
                        follow_factor: 1.,
                        ..Default::default()
                    }),
                )])),
            ),
        ]),
    };
    b.build(scene, 51).unwrap()
}
fn configured(e: Engine, config: CameraCompositionObstructionConfig) -> Engine {
    e.edited_candidate(|w| configure_camera_composition_obstruction(w, Some(config)))
        .unwrap()
}
fn receipt(e: &Engine) -> &CameraCompositionObstructionReceipt {
    camera_composition_obstruction_observation(e.world())
        .unwrap()
        .receipt
        .as_ref()
        .unwrap()
}
#[test]
fn opt_out_has_no_receipt_or_camera_effect_and_admission_is_atomic() {
    let mut e = fixture([0., 0., 3.], [8., 8., 1.]);
    e.advance(3, InputState::default()).unwrap();
    assert!(!camera_composition_obstruction_active(e.world()));
    assert_eq!(follow_camera_view(e.world()).unwrap().unwrap().distance, 8.);
    let before = e.checkpoint().unwrap();
    assert!(
        e.edited_candidate(|w| configure_camera_composition_obstruction(
            w,
            Some(CameraCompositionObstructionConfig {
                radius: -1.,
                ..Default::default()
            })
        ))
        .is_err()
    );
    assert_eq!(e.checkpoint().unwrap(), before);
}
#[test]
fn final_strong_impulse_is_swept_without_rewriting_requested_composition() {
    let mut e = configured(fixture([0., 0., 3.], [20., 20., 1.]), Default::default());
    e = e
        .edited_candidate(|w| {
            add_camera_impulse(
                w,
                CameraImpulseRequest {
                    owner: w.entity_lifetime(OWNER).unwrap(),
                    translation: [1., 0., 0.],
                    yaw: 0.5,
                    pitch: 0.,
                    duration_ticks: 10,
                    wave: Default::default(),
                },
            )?;
            Ok(())
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    let r = receipt(&e);
    assert_eq!(r.sightline_hit.as_ref().unwrap().entity_id, WALL);
    assert!(r.resolved_view.distance < r.requested_view.distance);
    assert_eq!(composed_camera_view(e.world()).unwrap(), &r.requested_view);
    assert_eq!(
        follow_camera_view(e.world()).unwrap().unwrap(),
        r.resolved_view
    );
    assert!(r.unresolved_overlaps.is_empty());
    assert!(!r.sightline_unresolved);
}
#[test]
fn recovery_pause_pending_disable_and_save_continuation_are_retained() {
    let mut e = configured(fixture([0., 0., 3.], [8., 8., 1.]), Default::default());
    e.step(InputState::default()).unwrap();
    let blocked = receipt(&e).resolved_view.distance;
    let saved = e.checkpoint().unwrap();
    let input = InputState {
        actions: [("move_wall".into(), 1.)].into(),
        messages: vec![],
    };
    e.step(input.clone()).unwrap();
    assert!(receipt(&e).recovery_limited);
    assert!((receipt(&e).resolved_view.distance - blocked - 0.2).abs() < 0.00001);
    e.advance(6, InputState::default()).unwrap();
    let expected = e.checkpoint().unwrap();
    e.restore(saved).unwrap();
    e.step(input).unwrap();
    e.advance(6, InputState::default()).unwrap();
    assert_eq!(e.checkpoint().unwrap(), expected);
    e.set_player_paused(true).unwrap();
    let frozen = receipt(&e).clone();
    e = e
        .edited_candidate(|w| configure_camera_composition_obstruction(w, None))
        .unwrap();
    e.advance(4, InputState::default()).unwrap();
    assert_eq!(receipt(&e), &frozen);
    assert!(camera_composition_obstruction_active(e.world()));
    let paused = e.checkpoint().unwrap();
    e.restore(paused).unwrap();
    e.set_player_paused(false).unwrap();
    e.step(InputState::default()).unwrap();
    assert!(!camera_composition_obstruction_active(e.world()));
}
#[test]
fn initial_overlap_and_minimum_conflict_are_explicit_without_depenetration() {
    let mut e = configured(fixture([0.; 3], [4.; 3]), Default::default());
    e.step(InputState::default()).unwrap();
    let r = receipt(&e);
    assert!(r.minimum_limited && r.sightline_unresolved);
    assert!(r.sightline_hit.as_ref().unwrap().started_overlapping);
    assert_eq!(r.unresolved_overlaps, vec![WALL]);
    assert_eq!(r.overlap_count, 1);
    assert_eq!(r.resolved_view.distance, 0.05);
    let saved = e.checkpoint().unwrap();
    e.restore(saved.clone()).unwrap();
    assert_eq!(e.checkpoint().unwrap(), saved);
}
#[test]
fn exclusions_are_uuid_selections_and_survive_entity_removal() {
    let mut e = configured(
        fixture([0., 0., 3.], [8., 8., 1.]),
        CameraCompositionObstructionConfig {
            exclude: vec![WALL.into()],
            ..Default::default()
        },
    );
    e.step(InputState::default()).unwrap();
    assert!(receipt(&e).sightline_hit.is_none());
    e = e
        .edited_candidate(|w| {
            w.despawn(WALL)?;
            Ok(())
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    assert!(receipt(&e).sightline_hit.is_none());
    let save = e.checkpoint().unwrap();
    e.restore(save).unwrap();
}
#[test]
fn lateral_temporal_crossing_is_detected_when_requested_sightline_is_clear() {
    let mut e = configured(fixture([-2., 0., 8.], [0.5, 4., 1.]), Default::default());
    e = e
        .edited_candidate(|w| {
            w.get_mut::<Transform>(OWNER).unwrap().translation[0] = -4.;
            Ok(())
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    assert!(receipt(&e).sightline_hit.is_none());
    e = e
        .edited_candidate(|w| {
            add_camera_impulse(
                w,
                CameraImpulseRequest {
                    owner: w.entity_lifetime(OWNER).unwrap(),
                    translation: [4., 0., 0.],
                    yaw: 0.,
                    pitch: 0.,
                    duration_ticks: 10,
                    wave: Default::default(),
                },
            )?;
            Ok(())
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    let r = receipt(&e);
    assert!(r.sightline_hit.is_none());
    assert_eq!(r.temporal_hit.as_ref().unwrap().entity_id, WALL);
    assert_ne!(r.requested_eye, r.resolved_eye);
    assert!(r.unresolved_overlaps.is_empty());
}
#[test]
fn malformed_historical_receipts_are_rejected_without_replacing_state() {
    let mut e = configured(fixture([0., 0., 3.], [8., 8., 1.]), Default::default());
    e.step(InputState::default()).unwrap();
    let before = e.checkpoint().unwrap();
    for (field, value) in [
        ("resolved_eye", json!([0., 0., 80.])),
        ("overlap_count", json!(1)),
        ("cut", json!(9007199254740992_u64)),
    ] {
        let mut resource = before.resources[CAMERA_COMPOSITION_OBSTRUCTION].clone();
        resource["receipt"][field] = value;
        assert!(
            e.edited_candidate_with_resources(
                [(CAMERA_COMPOSITION_OBSTRUCTION.into(), resource)].into(),
                |_| Ok(())
            )
            .is_err(),
            "{field}"
        );
        assert_eq!(e.checkpoint().unwrap(), before);
    }
}
#[test]
fn moving_obstacle_engulfing_prior_eye_allows_radial_escape_and_reports_history() {
    let mut e = configured(fixture([30., 0., 8.], [1., 4., 1.]), Default::default());
    e.step(InputState::default()).unwrap();
    e = e
        .edited_candidate(|w| {
            w.get_mut::<Transform>(WALL).unwrap().translation[0] = 0.;
            Ok(())
        })
        .unwrap();
    e.step(InputState::default()).unwrap();
    let r = receipt(&e);
    assert!(r.temporal_hit.as_ref().unwrap().started_overlapping);
    assert!(r.temporal_unresolved);
    assert!(r.resolved_eye[2] < 7.3);
    assert!(r.unresolved_overlaps.is_empty());
}
