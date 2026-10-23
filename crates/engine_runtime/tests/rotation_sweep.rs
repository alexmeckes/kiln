#[path = "../examples/support/rotation_sweep.rs"]
mod fixture;
use engine_core::rotation_sweep::*;
use fixture::{Retained, box_part, builder, geometry, query, request, scene, sweeps};
use serde_json::json;
#[test]
fn rotating_doors_compounds_filters_and_save_continuation() {
    assert_eq!(fixture::run().unwrap()["passed"], true);
}
fn invalid<const D: u8>() {
    let e = builder::<D>().unwrap().build(scene::<D>(), 1).unwrap();
    let cp = e.checkpoint().unwrap();
    for case in 0..16 {
        let mut q = request(e.world());
        match case {
            0 => q.a.axis = [0.; 3],
            1 => q.b.axis = [0., 0., 2.],
            2 => q.a.angle = f32::NAN,
            3 => q.b.angle = 7.,
            4 => q.a.pivot = [1001., 0., 0.],
            5 => q.b.displacement = [f32::INFINITY, 0., 0.],
            6 => q.max_pair_tests = 0,
            7 => q.max_samples = 0,
            8 => q.max_samples = 65537,
            9 => q.max_pair_tests = 65537,
            10 => q.a.body.generation += 100000,
            11 => q.b.body.generation += 100000,
            12 => q.b.body = q.a.body.clone(),
            13 => q.a.from.rotation = [0.; 4],
            14 => {
                q.a.from.translation = [99999., 0., 0.];
                q.a.pivot = [1., 0., 0.];
            }
            _ => q.b.pivot = [f32::NAN, 0., 0.],
        }
        assert!(
            query::<D>(e.world(), &q).is_err(),
            "case {case} dimension {D}"
        );
        assert_eq!(e.checkpoint().unwrap(), cp);
    }
}
#[test]
fn malformed_paths_and_both_expired_pins_do_not_publish() {
    invalid::<2>();
    invalid::<3>();
}
#[test]
fn xy_paths_reject_tilt_depth_and_nonplanar_pivots() {
    let e = builder::<2>().unwrap().build(scene::<2>(), 1).unwrap();
    for side in 0..2 {
        for case in 0..4 {
            let mut q = request(e.world());
            let p = if side == 0 { &mut q.a } else { &mut q.b };
            match case {
                0 => p.axis = [1., 0., 0.],
                1 => p.pivot[2] = 1.,
                2 => p.displacement[2] = 1.,
                _ => p.from.translation[2] = 1.,
            }
            assert!(query::<2>(e.world(), &q).is_err());
        }
    }
}
fn budgets<const D: u8>() {
    let s = scene::<D>();
    let e = builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let cp = e.checkpoint().unwrap();
    let mut q = request(e.world());
    q.max_samples = 1;
    assert!(
        query::<D>(e.world(), &q)
            .unwrap_err()
            .contains("sample budget")
    );
    assert_eq!(e.checkpoint().unwrap(), cp);
    let mut s = s;
    geometry::compound::<D>(
        &mut s,
        sweeps::PUSHER,
        vec![
            box_part::<D>([0.3; 3], [1., 0., 0.]),
            box_part::<D>([0.3; 3], [3., 0., 0.]),
        ],
    );
    let e = builder::<D>().unwrap().build(s, 1).unwrap();
    let mut q = request(e.world());
    q.b.from.translation = [1., 0., 0.];
    q.max_pair_tests = 1;
    assert!(
        query::<D>(e.world(), &q)
            .unwrap_err()
            .contains("pair-test budget")
    );
    q.max_pair_tests = 2;
    let r = query::<D>(e.world(), &q).unwrap();
    assert_eq!(r.pair_tests, 2);
    assert_eq!(r.hit.unwrap().fraction, 0.);
}
#[test]
fn bounded_work_never_returns_partial_clear_or_partial_earliest_hit() {
    budgets::<2>();
    budgets::<3>();
}
fn corrupt<const D: u8>() {
    let s = scene::<D>();
    let e = builder::<D>().unwrap().build(s.clone(), 1).unwrap();
    let result = query::<D>(e.world(), &request(e.world())).unwrap();
    let e = e
        .edited_candidate(|w| {
            w.resource_mut::<Retained>().unwrap().observation = Some(result.clone());
            Ok(())
        })
        .unwrap();
    let cp = e.checkpoint().unwrap();
    for case in 0..12 {
        let mut forged = cp.clone();
        let r = &mut forged
            .resources
            .get_mut("fixture.rotation_sweep@1")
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
            8 => r["samples"] = json!(0),
            9 => r["samples"] = json!(65537),
            10 => r["hit"]["separation"] = json!(0.2),
            _ => r["hit"]["part_b"] = json!(999999),
        }
        assert!(
            builder::<D>()
                .unwrap()
                .restore_checkpoint(s.clone(), forged)
                .is_err(),
            "corruption {case} dimension {D}"
        );
        assert_eq!(e.checkpoint().unwrap(), cp);
    }
}
#[test]
fn restore_validates_paths_poses_work_and_history_without_resampling() {
    corrupt::<2>();
    corrupt::<3>();
}
fn linear<const D: u8>() {
    let mut s = scene::<D>();
    geometry::compound::<D>(
        &mut s,
        sweeps::PUSHER,
        vec![box_part::<D>([1.; 3], [0.; 3])],
    );
    geometry::transform(&mut s, sweeps::WALL, [4., 0., 0.], [1.; 3]);
    let e = builder::<D>().unwrap().build(s, 1).unwrap();
    let mut q = request(e.world());
    q.a.angle = 0.;
    q.a.displacement = [4., 0., 0.];
    q.b.displacement = [-4., 0., 0.];
    let r = query::<D>(e.world(), &q).unwrap();
    let h = r.hit.unwrap();
    assert!((h.fraction - 0.375).abs() < 0.0001);
    assert!((h.point_a[0] - 2.).abs() < 0.0001);
    assert!((h.point_b[0] - 2.).abs() < 0.0001);
    q.a.displacement = [0.; 3];
    q.b.displacement = [0.; 3];
    q.b.from.translation = [1.00005, 0., 0.];
    let h = query::<D>(e.world(), &q).unwrap().hit.unwrap();
    assert_eq!(h.fraction, 0.);
    assert!(h.separation > 0. && h.separation <= ROTATION_SWEEP_TOLERANCE);
    assert!(!h.penetrating);
}
#[test]
fn zero_angle_translation_matches_known_toi_and_proximity_is_explicit() {
    linear::<2>();
    linear::<3>();
}
#[test]
fn sampled_pivot_path_has_explicit_signed_turn_and_world_axis() {
    let e = builder::<3>().unwrap().build(scene::<3>(), 1).unwrap();
    let mut p = request(e.world()).a;
    p.from.translation = [2., 0., 0.];
    p.pivot = [-2., 0., 0.];
    p.displacement = [1., 2., 3.];
    p.angle = std::f32::consts::PI;
    let mid = p.pose_at(0.5);
    assert!((mid.translation[0] - 0.5).abs() < 0.00001);
    assert!((mid.translation[1] - 3.).abs() < 0.00001);
    assert_eq!(mid.translation[2], 1.5);
    let end = p.pose_at(1.);
    assert!((end.translation[0] + 1.).abs() < 0.00001);
    assert!((end.translation[1] - 2.).abs() < 0.00001);
}
