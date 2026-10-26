#[path = "../examples/support/motion_test.rs"]
mod fixture;
use engine_core::{EngineWorld, EntityBatch, Transform};
use fixture::{query, request, sweeps};
use serde_json::json;
#[test]
fn hypothetical_queries_are_read_only_and_restore_exactly() {
    assert_eq!(fixture::run().unwrap()["passed"], true);
}
fn rejected<const D: u8>() {
    let source = sweeps::scene::<D>();
    let e = sweeps::builder::<D>()
        .unwrap()
        .build(source.clone(), 1)
        .unwrap();
    let target = e.world().entity_lifetime(sweeps::PUSHER).unwrap();
    let before = e.checkpoint().unwrap();
    for case in 0..8 {
        let mut q = request();
        match case {
            0 => q.from.translation[0] = f32::NAN,
            1 => q.from.rotation = [0.; 4],
            2 => q.displacement[0] = f32::INFINITY,
            3 => q.margin = -0.1,
            4 => q.margin = 1.1,
            5 => q.margin = f32::NAN,
            6 => q.from.translation[0] = 100000.,
            _ => q.displacement[0] = 100001.,
        }
        assert!(query::<D>(e.world(), &target, &q).is_err());
        assert_eq!(e.checkpoint().unwrap(), before);
    }
    let mut forged = target.clone();
    forged.generation += 1;
    assert!(query::<D>(e.world(), &forged, &request()).is_err());
    let e = e
        .edited_candidate(|w| {
            w.apply_entity_batch(EntityBatch {
                despawn: [sweeps::PUSHER.into()].into(),
                ..Default::default()
            })?;
            assert!(query::<D>(w, &target, &request()).is_err());
            w.spawn(sweeps::PUSHER, source.entities[sweeps::PUSHER].clone())?;
            let fresh = w.entity_lifetime(sweeps::PUSHER).unwrap();
            assert!(
                query::<D>(w, &fresh, &request()).is_err(),
                "Unreconciled replacement reused previous collider"
            );
            Ok(())
        })
        .unwrap();
    assert!(query::<D>(e.world(), &target, &request()).is_err());
    let fresh = e.world().entity_lifetime(sweeps::PUSHER).unwrap();
    assert!(query::<D>(e.world(), &fresh, &request()).is_ok());
    let mut source = source;
    source
        .entities
        .get_mut(sweeps::PUSHER)
        .unwrap()
        .components
        .get_mut(if D == 2 {
            engine_physics2d::COLLIDER2D
        } else {
            engine_physics::COLLIDER
        })
        .unwrap()["sensor"] = json!(true);
    let e = sweeps::builder::<D>().unwrap().build(source, 1).unwrap();
    let before = e.checkpoint().unwrap();
    assert!(
        query::<D>(
            e.world(),
            &e.world().entity_lifetime(sweeps::PUSHER).unwrap(),
            &request()
        )
        .is_err()
    );
    assert_eq!(e.checkpoint().unwrap(), before);
}
#[test]
fn invalid_requests_and_expired_or_unreconciled_sources_reject() {
    rejected::<2>();
    rejected::<3>();
}
#[test]
fn xy_rejects_nonplanar_motion_and_orientation() {
    let e = sweeps::builder::<2>()
        .unwrap()
        .build(sweeps::scene::<2>(), 1)
        .unwrap();
    let target = e.world().entity_lifetime(sweeps::PUSHER).unwrap();
    for case in 0..3 {
        let mut q = request();
        match case {
            0 => q.from.translation[2] = 1.,
            1 => q.displacement[2] = 1.,
            _ => q.from.rotation = [0.38268343, 0., 0., 0.9238795],
        };
        assert!(query::<2>(e.world(), &target, &q).is_err());
    }
}
fn admitted<const D: u8>() {
    let source = sweeps::scene::<D>();
    let e = sweeps::builder::<D>().unwrap().build(source, 1).unwrap();
    let target = e.world().entity_lifetime(sweeps::PUSHER).unwrap();
    let old = query::<D>(e.world(), &target, &request()).unwrap();
    let edited = e
        .edited_candidate(|w: &mut EngineWorld| {
            let mut transform = w.get::<Transform>(sweeps::WALL).unwrap().clone();
            transform.translation[0] = 3.;
            w.insert(sweeps::WALL, transform)?;
            assert_eq!(
                query::<D>(w, &target, &request())?,
                old,
                "Query reconciled live edits"
            );
            Ok(())
        })
        .unwrap();
    assert!(
        (query::<D>(edited.world(), &target, &request())
            .unwrap()
            .travel[0]
            - 2.449)
            .abs()
            < 0.002
    );
}
#[test]
fn queries_observe_admitted_state_without_reconciling_authored_edits() {
    admitted::<2>();
    admitted::<3>();
}
