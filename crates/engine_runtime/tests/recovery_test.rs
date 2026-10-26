#[path = "../examples/support/recovery_test.rs"]
mod fixture;
use engine_core::{EntityBatch, Transform};
use fixture::{query, request, scene, sweeps};
use serde_json::json;
#[test]
fn recovery_geometry_budgets_and_saves() {
    assert_eq!(fixture::run().unwrap()["passed"], true);
}
fn invalid<const D: u8>() {
    let source = scene::<D>();
    let e = sweeps::builder::<D>()
        .unwrap()
        .build(source.clone(), 1)
        .unwrap();
    let target = e.world().entity_lifetime(sweeps::PUSHER).unwrap();
    let before = e.checkpoint().unwrap();
    for case in 0..9 {
        let mut q = request();
        match case {
            0 => q.clearance = f32::NAN,
            1 => q.clearance = -0.1,
            2 => q.clearance = 1.1,
            3 => q.max_distance = f32::INFINITY,
            4 => q.max_distance = 10.1,
            5 => q.max_iterations = 0,
            6 => q.max_iterations = 17,
            7 => q.from.rotation = [0.; 4],
            _ => q.from.translation[0] = 100001.,
        }
        assert!(query::<D>(e.world(), &target, &q).is_err());
        assert_eq!(e.checkpoint().unwrap(), before);
    }
    let e = e
        .edited_candidate(|w| {
            w.apply_entity_batch(EntityBatch {
                despawn: [sweeps::PUSHER.into()].into(),
                ..Default::default()
            })?;
            assert!(query::<D>(w, &target, &request()).is_err());
            w.spawn(sweeps::PUSHER, source.entities[sweeps::PUSHER].clone())?;
            let fresh = w.entity_lifetime(sweeps::PUSHER).unwrap();
            assert!(query::<D>(w, &fresh, &request()).is_err());
            Ok(())
        })
        .unwrap();
    assert!(query::<D>(e.world(), &target, &request()).is_err());
    assert!(
        query::<D>(
            e.world(),
            &e.world().entity_lifetime(sweeps::PUSHER).unwrap(),
            &request()
        )
        .is_ok()
    );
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
fn malformed_requests_and_stale_or_unsupported_sources_reject() {
    invalid::<2>();
    invalid::<3>();
}
fn admission<const D: u8>() {
    let source = scene::<D>();
    let e = sweeps::builder::<D>().unwrap().build(source, 1).unwrap();
    let pin = e.world().entity_lifetime(sweeps::PUSHER).unwrap();
    let old = query::<D>(e.world(), &pin, &request()).unwrap();
    let e = e
        .edited_candidate(|w| {
            let mut t = w.get::<Transform>(sweeps::WALL).unwrap().clone();
            t.translation[0] = 3.;
            w.insert(sweeps::WALL, t)?;
            assert_eq!(query::<D>(w, &pin, &request())?, old);
            Ok(())
        })
        .unwrap();
    assert_eq!(
        query::<D>(e.world(), &pin, &request()).unwrap().correction,
        [0.; 3]
    );
}
#[test]
fn queries_do_not_reconcile_pending_edits() {
    admission::<2>();
    admission::<3>();
}
fn overflow<const D: u8>() {
    let mut source = scene::<D>();
    let wall = source.entities[sweeps::WALL].clone();
    for i in 0..64 {
        source
            .entities
            .insert(format!("bc040000-0000-4000-8000-{i:012}"), wall.clone());
    }
    let e = sweeps::builder::<D>().unwrap().build(source, 1).unwrap();
    let before = e.checkpoint().unwrap();
    let error = query::<D>(
        e.world(),
        &e.world().entity_lifetime(sweeps::PUSHER).unwrap(),
        &request(),
    )
    .unwrap_err();
    assert!(error.contains("contact limit"), "{error}");
    assert_eq!(e.checkpoint().unwrap(), before);
}
#[test]
fn contact_capacity_never_returns_partial_success() {
    overflow::<2>();
    overflow::<3>();
}
#[test]
fn planar_recovery_rejects_depth_and_nonplanar_rotation() {
    let e = sweeps::builder::<2>()
        .unwrap()
        .build(scene::<2>(), 1)
        .unwrap();
    let pin = e.world().entity_lifetime(sweeps::PUSHER).unwrap();
    let mut q = request();
    q.from.translation[2] = 1.;
    assert!(query::<2>(e.world(), &pin, &q).is_err());
    q.from.translation[2] = 0.;
    q.from.rotation = [0.38268343, 0., 0., 0.9238795];
    assert!(query::<2>(e.world(), &pin, &q).is_err());
}

fn work_limit<const D: u8>(sparse: bool) {
    let mut source = scene::<D>();
    let part = if D == 2 {
        json!({"shape":{"kind":"circle","diameter":1.0},"translation":[0.,0.],"rotation":0.})
    } else {
        json!({"shape":{"kind":"sphere","radius":0.5},"translation":[0.,0.,0.],"rotation":[0.,0.,0.,1.]})
    };
    fixture::compound::<D>(&mut source, sweeps::PUSHER, vec![part.clone(); 16]);
    let mut blockers = vec![part; 16];
    if sparse {
        // Whole-body bounds overlap the source, but every child AABB misses.
        // Broadphase rejection must still consume the child-pair work budget.
        for (i, part) in blockers.iter_mut().enumerate() {
            part["translation"][0] = json!(if i % 2 == 0 { -2. } else { 2. });
        }
        fixture::transform(&mut source, sweeps::WALL, [0.; 3], [1.; 3]);
    } else {
        // Intersecting child AABBs, separated circles/spheres: narrow-phase
        // work exhausts the same budget without filling contact capacity.
        fixture::transform(&mut source, sweeps::WALL, [0.9, 0.9, 0.], [1.; 3]);
    }
    fixture::compound::<D>(&mut source, sweeps::WALL, blockers);
    let blocker = source.entities[sweeps::WALL].clone();
    for i in 0..256 {
        source
            .entities
            .insert(format!("bc050000-0000-4000-8000-{i:012}"), blocker.clone());
    }
    let e = sweeps::builder::<D>().unwrap().build(source, 1).unwrap();
    let before = e.checkpoint().unwrap();
    let error = query::<D>(
        e.world(),
        &e.world().entity_lifetime(sweeps::PUSHER).unwrap(),
        &request(),
    )
    .unwrap_err();
    assert!(error.contains("work limit"), "{error}");
    assert_eq!(e.checkpoint().unwrap(), before);
}
#[test]
fn pair_work_exhaustion_never_returns_partial_success() {
    for sparse in [false, true] {
        work_limit::<2>(sparse);
        work_limit::<3>(sparse);
    }
}
fn rounding<const D: u8>() {
    use engine_core::recovery_test::RecoveryStatus;
    for case in 0..3 {
        let mut source = scene::<D>();
        let mut q = request();
        if case == 0 {
            q.from.translation = [100000., 0., 0.];
            fixture::transform(&mut source, sweeps::WALL, [99999.6, 0., 0.], [0.1, 8., 8.]);
        } else {
            q.from.translation = [90000., 0., 0.];
            fixture::transform(&mut source, sweeps::WALL, [90001., 0., 0.], [1., 8., 8.]);
        }
        if case == 2 {
            q.clearance = 0.006;
            q.max_distance = 0.006;
        }
        let e = sweeps::builder::<D>().unwrap().build(source, 1).unwrap();
        let before = e.checkpoint().unwrap();
        let result = query::<D>(
            e.world(),
            &e.world().entity_lifetime(sweeps::PUSHER).unwrap(),
            &q,
        )
        .unwrap();
        assert_eq!(
            result.status,
            match case {
                0 => RecoveryStatus::PositionLimit,
                1 => RecoveryStatus::Stalled,
                _ => RecoveryStatus::DistanceLimit,
            }
        );
        assert!(result.unresolved);
        assert_eq!(result.correction, [0.; 3]);
        assert!(result.distance_used <= q.max_distance);
        assert_eq!(e.checkpoint().unwrap(), before);
    }
}
#[test]
fn world_limits_and_rounded_corrections_cannot_claim_clearance_or_overspend() {
    rounding::<2>();
    rounding::<3>();
}

#[test]
fn generated_tile_compounds_preserve_part_indices_beyond_authored_compound_limits() {
    let mut source = scene::<2>();
    fixture::transform(&mut source, sweeps::WALL, [0.; 3], [1.; 3]);
    source
        .entities
        .get_mut(sweeps::WALL)
        .unwrap()
        .components
        .insert(
            engine_physics2d::TILE_COLLIDER2D.into(),
            json!(engine_physics2d::TileCollider2d {
                size: [64, 9],
                cell_size: [1., 1.],
                cells: (0..576).map(|i| i % 2 == 0).collect(),
                shapes: None,
            }),
        );
    let e = sweeps::builder::<2>().unwrap().build(source, 1).unwrap();
    let before = e.checkpoint().unwrap();
    let mut q = request();
    q.max_distance = 0.;
    q.from.translation = [62.5, -8.5, 0.];
    let result = query::<2>(
        e.world(),
        &e.world().entity_lifetime(sweeps::PUSHER).unwrap(),
        &q,
    )
    .unwrap();
    assert!(
        result
            .initial_contacts
            .iter()
            .any(|c| c.collider_part == Some(287))
    );
    q.from.translation = [-62.5, 8.5, 0.];
    let result = query::<2>(
        e.world(),
        &e.world().entity_lifetime(sweeps::WALL).unwrap(),
        &q,
    )
    .unwrap();
    assert!(result.initial_contacts.iter().any(|c| c.source_part == 287));
    assert_eq!(e.checkpoint().unwrap(), before);
}
