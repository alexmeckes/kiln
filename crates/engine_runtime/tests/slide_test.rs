#[path = "../examples/support/slide_test.rs"]
mod fixture;
#[test]
fn shared_slide_queries_commands_and_save_continuation() {
    assert_eq!(fixture::run().unwrap()["passed"], true);
}
use engine_core::{EntityBatch, Transform, kinematic_commands::*, slide_test::*};
use fixture::{command, query, request, sweeps};
use serde_json::json;
fn invalid<const D: u8>() {
    let s = sweeps::scene::<D>();
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let pin = e.world().entity_lifetime(sweeps::PUSHER).unwrap();
    let before = e.checkpoint().unwrap();
    for case in 0..8 {
        let mut q = request();
        match case {
            0 => q.max_slides = 0,
            1 => q.max_slides = 17,
            2 => q.margin = f32::NAN,
            3 => q.margin = 1.01,
            4 => q.displacement[0] = f32::INFINITY,
            5 => q.from.rotation = [0.; 4],
            6 => q.from.translation[0] = 100000.,
            _ => q.displacement[0] = 100001.,
        };
        assert!(query::<D>(e.world(), &pin, &q).is_err());
        assert_eq!(e.checkpoint().unwrap(), before);
        if ![5, 6].contains(&case) {
            assert!(sweeps::submit::<D>(&e, command(&q)).is_err());
        }
    }
    let mut stale = pin.clone();
    stale.generation += 1;
    assert!(query::<D>(e.world(), &stale, &request()).is_err());
    let e = e
        .edited_candidate(|w| {
            w.apply_entity_batch(EntityBatch {
                despawn: [sweeps::PUSHER.into()].into(),
                ..Default::default()
            })?;
            w.spawn(sweeps::PUSHER, s.entities[sweeps::PUSHER].clone())?;
            let fresh = w.entity_lifetime(sweeps::PUSHER).unwrap();
            assert!(query::<D>(w, &fresh, &request()).is_err());
            Ok(())
        })
        .unwrap();
    assert!(query::<D>(e.world(), &pin, &request()).is_err());
}
#[test]
fn malformed_requests_and_stale_sources_do_not_publish() {
    invalid::<2>();
    invalid::<3>();
}
#[test]
fn planar_requests_reject_depth_and_tilt() {
    for case in 0..3 {
        let mut q = request();
        match case {
            0 => q.displacement[2] = 1.,
            1 => q.from.translation[2] = 1.,
            _ => q.from.rotation = [0.38268343, 0., 0., 0.9238795],
        };
        assert!(q.validate::<2>().is_err());
    }
}
fn forged<const D: u8>() {
    let s = sweeps::scene::<D>();
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let (mut e, _) = sweeps::submit::<D>(&e, command(&request())).unwrap();
    sweeps::advance::<D>(&mut e, &s, 1).unwrap();
    let before = e.checkpoint().unwrap();
    for case in 0..14 {
        let mut cp = before.clone();
        let r = &mut cp
            .resources
            .get_mut(kinematic_commands_name::<D>())
            .unwrap()["records"][0];
        match case {
            0 => r["motion"]["slide"]["travel"][0] = json!(999.),
            1 => r["motion"]["slide"]["remaining"][0] = json!(1.),
            2 => r["motion"]["slide"]["status"] = json!("blocked"),
            3 => r["motion"]["slide"]["unresolved"] = json!(true),
            4 => {
                r["motion"]["slide"]["segments"][0]["motion"]["hit"]["collider"]["generation"] =
                    json!(999999)
            }
            5 => r["motion"]["slide"]["segments"][0]["penetrating"] = json!(true),
            6 => {
                r["motion"]["slide"]["segments"][1]["motion"]["from"]["translation"][0] = json!(0.)
            }
            7 => r["motion"]["slide"]["request"]["max_slides"] = json!(0),
            8 => r["motion"]["slide"]["segments"]
                .as_array_mut()
                .unwrap()
                .clear(),
            9 => r["motion"]["slide"] = serde_json::Value::Null,
            10 => r["command"]["margin"] = json!(0.5),
            11 => {
                r["motion"]["slide"]["segments"][0]["motion"]["hit"]["normal"] = json!([0., 0., 0.])
            }
            12 => {
                r["motion"]["angular"] = json!([0., 0., 1.]);
            }
            _ => {
                r["motion"]["end"]["rotation"] = json!([0., 0., 0.38268343, 0.9238795]);
            }
        }
        assert!(
            sweeps::builder::<D>()
                .unwrap()
                .restore_checkpoint(s.clone(), cp)
                .is_err(),
            "accepted corruption {case} in {D}D"
        );
        assert_eq!(e.checkpoint().unwrap(), before);
    }
}
#[test]
fn restore_rejects_forged_slide_plans_and_history() {
    forged::<2>();
    forged::<3>();
}
fn authority<const D: u8>() {
    let s = sweeps::scene::<D>();
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let (e, ticket) = sweeps::submit::<D>(&e, command(&request())).unwrap();
    let mut e = e
        .edited_candidate(|w| w.set_entity_active(sweeps::PUSHER, false))
        .unwrap();
    sweeps::advance::<D>(&mut e, &s, 1).unwrap();
    assert!(
        kinematic_command_record::<D>(e.world(), ticket)
            .unwrap()
            .outcome
            .is_none()
    );
    assert!(
        query::<D>(
            e.world(),
            &e.world().entity_lifetime(sweeps::PUSHER).unwrap(),
            &request()
        )
        .is_ok()
    );
    e = e
        .edited_candidate(|w| w.set_entity_active(sweeps::PUSHER, true))
        .unwrap();
    sweeps::advance::<D>(&mut e, &s, 1).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(e.world(), ticket)
            .unwrap()
            .outcome,
        Some(KinematicOutcome::Applied)
    );
    for kind in ["dynamic", "fixed"] {
        let mut s = s.clone();
        s.entities
            .get_mut(sweeps::PUSHER)
            .unwrap()
            .components
            .get_mut(if D == 2 {
                engine_physics2d::RIGID_BODY2D
            } else {
                engine_physics::RIGID_BODY
            })
            .unwrap()["kind"] = json!(kind);
        let e = sweeps::builder::<D>().unwrap().build(s, 1).unwrap();
        assert!(
            query::<D>(
                e.world(),
                &e.world().entity_lifetime(sweeps::PUSHER).unwrap(),
                &request()
            )
            .is_ok()
        );
        assert!(sweeps::submit::<D>(&e, command(&request())).is_err());
    }
}
#[test]
fn activation_defers_execution_and_queries_grant_no_movement_authority() {
    authority::<2>();
    authority::<3>();
}
fn bounds<const D: u8>() {
    let mut s = sweeps::scene::<D>();
    s.entities.get_mut(sweeps::WALL).unwrap().components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [2., 0., 0.],
            scale: [0.1, 100., 100.],
            rotation: [0., 0., -0.19509032, 0.9807853],
        }),
    );
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let mut q = request();
    q.displacement = [16., 16., 0.];
    let r = query::<D>(
        e.world(),
        &e.world().entity_lifetime(sweeps::PUSHER).unwrap(),
        &q,
    )
    .unwrap();
    assert!(
        r.travel[1] > 17.,
        "fixture failed to redirect enough motion: {:?}",
        r.travel
    );
    let (mut e, ticket) = sweeps::submit::<D>(&e, command(&q)).unwrap();
    sweeps::advance::<D>(&mut e, &s, 1).unwrap();
    assert_eq!(
        kinematic_command_record::<D>(e.world(), ticket)
            .unwrap()
            .outcome,
        Some(KinematicOutcome::VelocityOutOfRange)
    );
    assert_eq!(
        e.world()
            .get::<Transform>(sweeps::PUSHER)
            .unwrap()
            .translation,
        [0.; 3]
    );
}
#[test]
fn resolved_slide_velocity_is_preflighted_before_publication() {
    bounds::<2>();
    bounds::<3>();
}
fn bounded<const D: u8>() {
    let s = sweeps::scene::<D>();
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let mut q = request();
    q.max_slides = 1;
    let (mut e, ticket) = sweeps::submit::<D>(&e, command(&q)).unwrap();
    sweeps::advance::<D>(&mut e, &s, 1).unwrap();
    let slide = kinematic_command_record::<D>(e.world(), ticket)
        .unwrap()
        .motion
        .as_ref()
        .unwrap()
        .slide
        .as_ref()
        .unwrap();
    assert_eq!(slide.status, SlideStatus::IterationLimit);
    assert!(slide.unresolved);
    let mut s = s.clone();
    s.entities
        .get_mut(sweeps::WALL)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([0., 0., 0.]);
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let (mut e, ticket) = sweeps::submit::<D>(&e, command(&q)).unwrap();
    sweeps::advance::<D>(&mut e, &s, 1).unwrap();
    let m = kinematic_command_record::<D>(e.world(), ticket)
        .unwrap()
        .motion
        .as_ref()
        .unwrap();
    assert_eq!(
        m.slide.as_ref().unwrap().status,
        SlideStatus::InitialOverlap
    );
    assert_eq!(m.end.translation, [0.; 3]);
}
#[test]
fn queued_limits_and_initial_overlap_retain_explicit_outcomes() {
    bounded::<2>();
    bounded::<3>();
}
fn orientation<const D: u8>() {
    let mut s = sweeps::scene::<D>();
    s.entities
        .get_mut(sweeps::PUSHER)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["rotation"] = json!([0., 0., 0.38268343, 0.9238795]);
    let e = sweeps::builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let rotation = e.world().get::<Transform>(sweeps::PUSHER).unwrap().rotation;
    let (mut e, ticket) = sweeps::submit::<D>(&e, command(&request())).unwrap();
    sweeps::advance::<D>(&mut e, &s, 1).unwrap();
    let m = kinematic_command_record::<D>(e.world(), ticket)
        .unwrap()
        .motion
        .as_ref()
        .unwrap();
    assert_eq!(m.angular, [0.; 3]);
    assert_eq!(
        e.world().get::<Transform>(sweeps::PUSHER).unwrap().rotation,
        rotation
    );
}
#[test]
fn translation_only_execution_preserves_backend_orientation() {
    orientation::<2>();
    orientation::<3>();
}
fn rounding<const D: u8>() {
    let s = sweeps::scene::<D>();
    let e = sweeps::builder::<D>().unwrap().build(s, 1).unwrap();
    let mut q = request();
    q.from.translation = [90000., 0., 0.];
    q.displacement = [0.001, 0., 0.];
    let r = query::<D>(
        e.world(),
        &e.world().entity_lifetime(sweeps::PUSHER).unwrap(),
        &q,
    )
    .unwrap();
    assert_eq!(r.status, SlideStatus::Stalled);
    assert!(r.unresolved);
    assert_eq!(r.travel, [0.; 3]);
    assert_eq!(r.remaining, q.displacement);
}
#[test]
fn unrepresentable_small_motion_is_explicitly_stalled() {
    rounding::<2>();
    rounding::<3>();
}
