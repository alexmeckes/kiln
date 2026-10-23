#[path = "../examples/support/relative_motion.rs"]
mod fixture;
use engine_core::relative_motion::*;
use fixture::{Retained, builder, geometry, part, query, request, scene, sweeps};
use serde_json::json;
#[test]
fn moving_pairs_filters_and_historical_save_continuation() {
    assert_eq!(fixture::run().unwrap()["passed"], true);
}
fn invalid<const D: u8>() {
    let s = scene::<D>();
    let e = builder::<D>().unwrap().build(s, 1).unwrap();
    let before = e.checkpoint().unwrap();
    for case in 0..12 {
        let mut q = request(e.world());
        match case {
            0 => q.max_pair_tests = 0,
            1 => q.max_pair_tests = MAX_RELATIVE_PAIR_TESTS + 1,
            2 => q.a.displacement[0] = f32::NAN,
            3 => q.b.displacement[0] = f32::INFINITY,
            4 => q.a.from.rotation = [0.; 4],
            5 => q.b.from.rotation = [0.; 4],
            6 => q.a.from.translation[0] = 100000.,
            7 => q.b.from.translation[0] = -100000.,
            8 => q.a.body.generation += 10000,
            9 => q.b.body.generation += 10000,
            10 => q.b.body = q.a.body.clone(),
            _ => q.b.displacement[0] = 100001.,
        }
        assert!(query::<D>(e.world(), &q).is_err(), "case {case}, dim {D}");
        assert_eq!(e.checkpoint().unwrap(), before);
    }
}
#[test]
fn invalid_paths_and_both_stale_endpoints_are_atomic() {
    invalid::<2>();
    invalid::<3>();
}
#[test]
fn planar_paths_reject_depth_and_tilt_on_either_body() {
    let e = builder::<2>().unwrap().build(scene::<2>(), 1).unwrap();
    for body in 0..2 {
        for case in 0..3 {
            let mut q = request(e.world());
            let p = if body == 0 { &mut q.a } else { &mut q.b };
            match case {
                0 => p.from.translation[2] = 1.,
                1 => p.displacement[2] = 1.,
                _ => p.from.rotation = [0.38268343, 0., 0., 0.9238795],
            }
            assert!(query::<2>(e.world(), &q).is_err());
        }
    }
}
fn budget<const D: u8>() {
    let mut s = scene::<D>();
    geometry::compound::<D>(
        &mut s,
        sweeps::PUSHER,
        vec![part::<D>(0., 0.), part::<D>(0., 2.)],
    );
    geometry::compound::<D>(
        &mut s,
        sweeps::WALL,
        vec![part::<D>(0., 0.), part::<D>(0., 4.)],
    );
    let e = builder::<D>().unwrap().build(s, 1).unwrap();
    let cp = e.checkpoint().unwrap();
    let mut q = request(e.world());
    q.b.from.translation = [0.; 3]; // an immediate hit cannot hide incomplete work
    q.max_pair_tests = 3;
    assert!(query::<D>(e.world(), &q).unwrap_err().contains("budget"));
    assert_eq!(e.checkpoint().unwrap(), cp);
    q.max_pair_tests = 4;
    let r = query::<D>(e.world(), &q).unwrap();
    assert_eq!(r.pair_tests, 4);
    assert!(r.hit.unwrap().penetrating);
    q.b.from.translation = [0., 100., 0.];
    q.max_pair_tests = 1;
    let r = query::<D>(e.world(), &q).unwrap();
    assert_eq!(r.pair_tests, 0);
    assert!(r.hit.is_none());
}
#[test]
fn complete_pair_budget_counts_broadphase_misses_and_never_returns_partial_hits() {
    budget::<2>();
    budget::<3>();
}
fn corrupt<const D: u8>() {
    let s = scene::<D>();
    let e = builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let r = query::<D>(e.world(), &request(e.world())).unwrap();
    let e = e
        .edited_candidate(|w| {
            w.resource_mut::<Retained>().unwrap().observation = Some(r.clone());
            Ok(())
        })
        .unwrap();
    let cp = e.checkpoint().unwrap();
    for case in 0..11 {
        let mut forged = cp.clone();
        let r = &mut forged
            .resources
            .get_mut("fixture.relative_motion@1")
            .unwrap()["observation"];
        match case {
            0 => r["request"]["a"]["body"]["generation"] = json!(9999999),
            1 => r["request"]["b"]["body"]["generation"] = json!(9999999),
            2 => r["hit"]["fraction"] = json!(2.),
            3 => r["hit"]["pose_a"]["translation"][0] = json!(99.),
            4 => r["hit"]["pose_b"]["rotation"] = json!([0., 0., 1., 0.]),
            5 => r["hit"]["normal_a"] = json!([0., 0., 0.]),
            6 => r["hit"]["penetrating"] = json!(true),
            7 => r["filtered"] = json!("sensor"),
            8 => r["pair_tests"] = json!(0),
            9 => r["pair_tests"] = json!(65537),
            _ => r["hit"]["part_b"] = json!(999999),
        }
        assert!(
            builder::<D>()
                .unwrap()
                .restore_checkpoint(s.clone(), forged)
                .is_err(),
            "corruption {case} dim {D}"
        );
        assert_eq!(e.checkpoint().unwrap(), cp);
    }
}
#[test]
fn saved_observations_validate_without_live_resampling() {
    corrupt::<2>();
    corrupt::<3>();
}
fn drift<const D: u8>() {
    let e = builder::<D>().unwrap().build(scene::<D>(), 1).unwrap();
    let mut q = request(e.world());
    q.a.displacement[1] = 6.;
    q.b.displacement[1] = 6.;
    let h = query::<D>(e.world(), &q).unwrap().hit.unwrap();
    assert!((h.fraction - 0.375).abs() < 1e-5);
    assert!((h.point_a[1] - h.point_b[1]).abs() < 1e-5);
    assert!((h.point_a[1] - 2.25).abs() <= 0.5 + 1e-5);
    assert_eq!(h.pose_a.translation[1], 2.25);
    assert_eq!(h.pose_b.translation[1], 2.25);
    q.a.from.translation[1] = 30.;
    q.b.from.translation[1] = 30.;
    let shifted = query::<D>(e.world(), &q).unwrap().hit.unwrap();
    assert!((shifted.point_a[1] - h.point_a[1] - 30.).abs() < 1e-5);
    assert!((shifted.point_b[1] - h.point_b[1] - 30.).abs() < 1e-5);
}
#[test]
fn moving_witnesses_include_shared_translation_and_hypothetical_origin() {
    drift::<2>();
    drift::<3>();
}
#[test]
fn three_dimensional_crossing_uses_depth() {
    let e = builder::<3>().unwrap().build(scene::<3>(), 1).unwrap();
    let mut q = request(e.world());
    q.a.displacement = [0., 0., 4.];
    q.b.from.translation = [0., 0., 4.];
    q.b.displacement = [0., 0., -4.];
    let h = query::<3>(e.world(), &q).unwrap().hit.unwrap();
    assert!((h.fraction - 0.375).abs() < 1e-5);
    assert!((h.point_a[2] - 2.).abs() < 1e-5);
    assert!(h.normal_a[2] > 0.99);
}
