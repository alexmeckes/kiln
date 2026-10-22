#[path = "../examples/support/camera_composition.rs"]
mod fixture;
use engine_core::{Engine, InputState};
use engine_features::*;

fn engine() -> Engine {
    let mut engine = fixture::builder()
        .unwrap()
        .build(fixture::scene(), 47)
        .unwrap();
    engine.step(InputState::default()).unwrap();
    engine
}
fn view(engine: &Engine) -> FollowCameraView {
    composed_camera_view(engine.world())
        .cloned()
        .or_else(|| follow_camera_view(engine.world()).unwrap())
        .unwrap()
}
#[test]
fn fixture_pauses_and_replays_complete_checkpoint_exactly() {
    let report = fixture::run().unwrap();
    assert_eq!(report["checkpoint_roundtrip"], true);
    assert_eq!(report["pause_frozen"], true);
}
#[test]
fn priority_release_and_owner_reincarnation_preserve_ticket_identity() {
    let mut engine = engine();
    let mut high = None;
    engine = engine
        .edited_candidate(|world| {
            fixture::request(world, fixture::OTHER, -4., 1, 0)?;
            high = Some(fixture::request(world, fixture::OWNER, 9., 10, 0)?);
            Ok(())
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(view(&engine).target[0], 9.);
    let old = high.unwrap();
    engine = engine
        .edited_candidate(|world| {
            assert!(release_camera_ticket(world, &old)?);
            assert!(!release_camera_ticket(world, &old)?);
            Ok(())
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(view(&engine).target[0], -4.);
    engine = engine
        .edited_candidate(|world| {
            fixture::request(world, fixture::OWNER, 12., 20, 0)?;
            world.despawn(fixture::OWNER)?;
            world.spawn(
                fixture::OWNER,
                fixture::scene().entities.remove(fixture::OWNER).unwrap(),
            )?;
            Ok(())
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(
        view(&engine).target[0],
        -4.,
        "Reused UUID must not inherit the expired owner's override"
    );
}
#[test]
fn interruption_continues_from_current_resolved_view_and_projection_change_cuts() {
    let mut engine = engine();
    engine.step(fixture::input("select_camera")).unwrap();
    engine.advance(3, InputState::default()).unwrap();
    let before = view(&engine);
    assert!(before.target[0] > 0. && before.target[0] < 8.);
    engine.step(fixture::input("interrupt_blend")).unwrap();
    let interrupted = view(&engine);
    assert!(interrupted.target[0] < before.target[0]);
    assert!(interrupted.target[0] > -6.);
    // The first interruption tick should travel only one eighth of the new path.
    assert!(
        (interrupted.target[0] - (before.target[0] + (-6. - before.target[0]) / 8.)).abs()
            < 0.00001
    );
    let cuts = camera_composition_cut(engine.world());
    engine = engine
        .edited_candidate(|world| {
            let mut destination = fixture::view(15.);
            destination.projection = FollowCameraProjection::Orthographic;
            request_camera_override(
                world,
                CameraOverrideRequest {
                    owner: world.entity_lifetime(fixture::OWNER).unwrap(),
                    source: CameraSource::View { view: destination },
                    priority: 100,
                    blend_ticks: 50,
                },
            )?;
            Ok(())
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(
        view(&engine).projection,
        FollowCameraProjection::Orthographic
    );
    assert_eq!(view(&engine).target[0], 15.);
    assert!(camera_composition_cut(engine.world()) > cuts);
}
#[test]
fn impulses_decay_cancel_and_expire_with_their_owner() {
    let mut engine = engine();
    let base = view(&engine);
    let mut ticket = None;
    engine = engine
        .edited_candidate(|world| {
            ticket = Some(fixture::impulse(world, 8)?);
            Ok(())
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    let first = view(&engine);
    assert!(first.target[0] > base.target[0]);
    engine.advance(2, InputState::default()).unwrap();
    assert!(view(&engine).target[0] < first.target[0]);
    engine = engine
        .edited_candidate(|world| {
            release_camera_ticket(world, ticket.as_ref().unwrap())?;
            Ok(())
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(view(&engine), base);
    engine.step(fixture::input("impulse")).unwrap();
    engine.advance(15, InputState::default()).unwrap();
    assert_eq!(view(&engine), base);
    engine.step(fixture::input("impulse")).unwrap();
    engine.step(fixture::input("destroy_owner")).unwrap();
    assert_eq!(view(&engine), base);
}
#[test]
fn invalid_requests_are_atomic_and_unknown_saved_fields_are_rejected() {
    let engine = engine();
    let before = engine.checkpoint().unwrap();
    assert!(
        engine
            .edited_candidate(|world| {
                let mut malformed = fixture::view(0.);
                malformed.distance = -1.;
                request_camera_override(
                    world,
                    CameraOverrideRequest {
                        owner: world.entity_lifetime(fixture::OWNER).unwrap(),
                        source: CameraSource::View { view: malformed },
                        priority: 0,
                        blend_ticks: 1,
                    },
                )?;
                Ok(())
            })
            .is_err()
    );
    assert_eq!(engine.checkpoint().unwrap(), before);
    let mut malformed = before.clone();
    malformed
        .resources
        .get_mut("engine.camera_composition@1")
        .unwrap()["unexpected"] = serde_json::json!(true);
    let resource = malformed.resources["engine.camera_composition@1"].clone();
    assert!(
        engine
            .edited_candidate_with_resources(
                [("engine.camera_composition@1".into(), resource)].into(),
                |_| Ok(())
            )
            .is_err()
    );
    assert_eq!(engine.checkpoint().unwrap(), before);
}

#[test]
fn malformed_retained_blends_tickets_and_impulses_fail_semantic_admission() {
    let mut engine = engine();
    engine.step(fixture::input("select_camera")).unwrap();
    engine.step(fixture::input("impulse")).unwrap();
    let saved = engine.checkpoint().unwrap();
    let source = saved.resources[CAMERA_COMPOSITION].clone();
    for kind in [
        "blend",
        "active_ticket",
        "impulse_clock",
        "view_bounds",
        "output_presence",
        "owner_generation",
        "negative_duration",
    ] {
        let mut resource = source.clone();
        match kind {
            "blend" => {
                resource["blend"]["elapsed_ticks"] = resource["blend"]["duration_ticks"].clone()
            }
            "active_ticket" => resource["active"]["serial"] = serde_json::json!(999999),
            "impulse_clock" => {
                let impulse = resource["impulses"]
                    .as_object_mut()
                    .unwrap()
                    .values_mut()
                    .next()
                    .unwrap();
                impulse["elapsed_ticks"] = impulse["request"]["duration_ticks"].clone();
            }
            "owner_generation" => {
                let entry = resource["overrides"]
                    .as_object_mut()
                    .unwrap()
                    .values_mut()
                    .next()
                    .unwrap();
                entry["request"]["owner"]["generation"] = serde_json::json!(999999);
            }
            "negative_duration" => resource["blend"]["duration_ticks"] = serde_json::json!(-1),
            "view_bounds" => resource["output"]["distance"] = serde_json::json!(-1),
            _ => resource["output"] = serde_json::Value::Null,
        }
        assert!(
            engine
                .edited_candidate_with_resources(
                    [(CAMERA_COMPOSITION.into(), resource)].into(),
                    |_| Ok(())
                )
                .is_err(),
            "{kind}"
        );
        assert_eq!(engine.checkpoint().unwrap(), saved);
    }
}

const PROVIDER: &str = "92000000-0000-4000-8000-000000000005";
fn provider_entity() -> engine_model::EntityDef {
    engine_model::EntityDef {
        label: "Disabled authored camera provider".into(), parent: None,
        components: [(FOLLOW_CAMERA.into(), serde_json::json!({"target":fixture::TARGET,"enabled":false,"offset":[0,0,0],"follow_factor":1,"distance":9,"pitch":0.5}))].into(),
    }
}
#[test]
fn disabled_provider_samples_motion_and_projection_and_pins_its_own_incarnation() {
    let mut engine = engine();
    engine = engine
        .edited_candidate(|world| {
            world.spawn(PROVIDER, provider_entity())?;
            request_camera_override(
                world,
                CameraOverrideRequest {
                    owner: world.entity_lifetime(fixture::OWNER).unwrap(),
                    source: CameraSource::Follow {
                        camera: world.entity_lifetime(PROVIDER).unwrap(),
                    },
                    priority: 10,
                    blend_ticks: 8,
                },
            )?;
            Ok(())
        })
        .unwrap();
    engine.advance(9, InputState::default()).unwrap();
    engine = engine
        .edited_candidate(|world| {
            world
                .get_mut::<engine_core::Transform>(fixture::TARGET)
                .unwrap()
                .translation[0] = 5.;
            Ok(())
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(view(&engine).target[0], 5.);
    assert_eq!(view(&engine).distance, 9.);
    let cuts = camera_composition_cut(engine.world());
    engine = engine
        .edited_candidate(|world| {
            world.get_mut::<FollowCamera>(PROVIDER).unwrap().projection =
                FollowCameraProjection::Orthographic;
            Ok(())
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(
        view(&engine).projection,
        FollowCameraProjection::Orthographic
    );
    assert!(camera_composition_cut(engine.world()) > cuts);
    engine = engine
        .edited_candidate(|world| {
            world.despawn(PROVIDER)?;
            world.spawn(PROVIDER, provider_entity())?;
            Ok(())
        })
        .unwrap();
    engine.advance(10, InputState::default()).unwrap();
    assert!(
        camera_composition_observation(engine.world())
            .unwrap()
            .overrides
            .is_empty()
    );
    assert_ne!(view(&engine).distance, 9.);
}
#[test]
fn equal_priority_uses_newest_ticket_and_capacity_failure_does_not_consume_serial() {
    let mut engine = engine();
    engine = engine
        .edited_candidate(|world| {
            fixture::request(world, fixture::OWNER, 3., 1, 0)?;
            fixture::request(world, fixture::OTHER, 7., 1, 0)?;
            Ok(())
        })
        .unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(view(&engine).target[0], 7.);
    engine = engine
        .edited_candidate(|world| {
            for index in 2..64 {
                fixture::request(world, fixture::OWNER, index as f32, 0, 0)?;
            }
            let before = camera_composition_observation(world).unwrap().clone();
            assert!(fixture::request(world, fixture::OWNER, 100., 0, 0).is_err());
            assert_eq!(camera_composition_observation(world).unwrap(), &before);
            Ok(())
        })
        .unwrap();
    assert_eq!(
        camera_composition_observation(engine.world())
            .unwrap()
            .overrides
            .len(),
        64
    );
}
#[test]
fn two_dimensional_camera_rejects_composition_atomically() {
    let mut scene = fixture::scene();
    scene.entities.remove(fixture::CAMERA);
    scene
        .entities
        .get_mut(fixture::OWNER)
        .unwrap()
        .components
        .insert(
            "engine.camera2d@1".into(),
            serde_json::json!({"height":10,"minimum_width":10}),
        );
    scene
        .entities
        .get_mut(fixture::OWNER)
        .unwrap()
        .components
        .insert(
            "engine.transform3d@1".into(),
            serde_json::json!(engine_core::Transform::default()),
        );
    let engine = fixture::builder().unwrap().build(scene, 47).unwrap();
    let before = engine.checkpoint().unwrap();
    assert!(
        engine
            .edited_candidate(|world| {
                fixture::request(world, fixture::OWNER, 3., 1, 0)?;
                Ok(())
            })
            .is_err()
    );
    assert_eq!(engine.checkpoint().unwrap(), before);
}
#[test]
fn sole_override_release_without_baseline_and_idle_impulse_do_not_retain_work() {
    let mut scene = fixture::scene();
    scene.entities.remove(fixture::CAMERA);
    let mut engine = fixture::builder().unwrap().build(scene, 47).unwrap();
    let mut ticket = None;
    engine = engine
        .edited_candidate(|world| {
            ticket = Some(fixture::request(world, fixture::OWNER, 3., 1, 8)?);
            Ok(())
        })
        .unwrap();
    engine.advance(3, InputState::default()).unwrap();
    engine = engine
        .edited_candidate(|world| {
            release_camera_ticket(world, ticket.as_ref().unwrap())?;
            Ok(())
        })
        .unwrap();
    engine.advance(10, InputState::default()).unwrap();
    assert!(composed_camera_view(engine.world()).is_none());
    assert!(
        camera_composition_observation(engine.world())
            .unwrap()
            .blend
            .is_none()
    );
    // Either rejecting an unrenderable impulse or aging it to completion is valid.
    let result = engine.edited_candidate(|world| {
        fixture::impulse(world, 3)?;
        Ok(())
    });
    if let Ok(candidate) = result {
        engine = candidate;
        engine.advance(5, InputState::default()).unwrap();
        assert!(
            camera_composition_observation(engine.world())
                .unwrap()
                .impulses
                .is_empty()
        );
    }
}
