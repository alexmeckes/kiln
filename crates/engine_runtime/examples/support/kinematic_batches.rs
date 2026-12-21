//! Extend the existing query fixture with coordinated movers; no game or devices.
#![allow(dead_code)]
#[path = "rotation_move.rs"]
pub mod turns;
use engine_core::{
    Engine, EngineWorld, EntityBatch, Transform, kinematic_batches::*,
    kinematic_commands::KinematicOutcome,
};
use engine_model::Scene;
use serde_json::{Value, json};
pub use turns::{check, record, sweeps};
pub const THIRD: &str = "bc030000-0000-4000-8000-000000000003";
pub fn scene<const D: u8>() -> Scene {
    let mut s = sweeps::scene::<D>();
    for (id, pos) in [
        (sweeps::PUSHER, [-2., 0., 0.]),
        (sweeps::WALL, [2., 0., 0.]),
    ] {
        turns::rotations::geometry::transform(&mut s, id, pos, [0.5; 3]);
        s.entities
            .get_mut(id)
            .unwrap()
            .components
            .get_mut(if D == 2 {
                engine_physics2d::RIGID_BODY2D
            } else {
                engine_physics::RIGID_BODY
            })
            .unwrap()["kind"] = json!("kinematic");
    }
    s
}
pub fn request(w: &EngineWorld) -> KinematicBatch {
    KinematicBatch {
        members: [
            (sweeps::PUSHER, [4., 0., 0.]),
            (sweeps::WALL, [-4., 0., 0.]),
        ]
        .into_iter()
        .map(|(id, displacement)| KinematicBatchMember {
            target: w.entity_lifetime(id).unwrap(),
            displacement,
            pivot: [0.; 3],
            axis: [0., 0., 1.],
            angle: 0.,
        })
        .collect(),
        max_pair_tests: 65536,
        max_samples: 65536,
    }
}
pub fn queue<const D: u8>(
    w: &mut EngineWorld,
    q: KinematicBatch,
) -> Result<KinematicBatchId, String> {
    if D == 2 {
        engine_physics2d::queue_kinematic_batch(w, q)
    } else {
        engine_physics::queue_kinematic_batch(w, q)
    }
}
pub fn submit<const D: u8>(
    e: &Engine,
    q: KinematicBatch,
) -> Result<(Engine, KinematicBatchId), String> {
    let mut ticket = None;
    let e = e.edited_candidate(|w| {
        ticket = Some(queue::<D>(w, q)?);
        Ok(())
    })?;
    Ok((e, ticket.unwrap()))
}
pub fn receipt<const D: u8>(e: &Engine, t: KinematicBatchId) -> &KinematicBatchRecord {
    kinematic_batch_record::<D>(e.world(), t).unwrap()
}
fn trial<const D: u8>() -> Result<Value, String> {
    let mut samples = vec![];
    for label in [
        "fast crossing",
        "perpendicular crossing",
        "parallel",
        "rotating doors",
        "translation plus rotation",
        "three members",
        "compound gap",
        "external obstacle",
        "pair exhaustion",
        "sample exhaustion",
        "initial overlap",
        "full turns",
    ] {
        let mut s = scene::<D>();
        if label == "perpendicular crossing" {
            turns::rotations::geometry::transform(&mut s, sweeps::WALL, [0., -2., 0.], [0.5; 3]);
        }
        if label == "initial overlap" {
            turns::rotations::geometry::transform(&mut s, sweeps::WALL, [-2., 0., 0.], [0.5; 3]);
        }
        if label == "parallel" || label == "full turns" {
            turns::rotations::geometry::transform(&mut s, sweeps::WALL, [-2., 3., 0.], [0.5; 3]);
        }
        if label == "rotating doors" || label == "translation plus rotation" {
            for (id, y) in [(sweeps::PUSHER, -1.), (sweeps::WALL, 1.)] {
                turns::rotations::geometry::transform(&mut s, id, [0., y, 0.], [1.; 3]);
                turns::rotations::geometry::compound::<D>(
                    &mut s,
                    id,
                    vec![turns::rotations::box_part::<D>(
                        [3., 0.1, 0.1],
                        [1.5, 0., 0.],
                    )],
                );
            }
        }
        if label == "compound gap" {
            for id in [sweeps::PUSHER, sweeps::WALL] {
                turns::rotations::geometry::transform(
                    &mut s,
                    id,
                    if id == sweeps::PUSHER {
                        [-2., 0., 0.]
                    } else {
                        [2., 0., 0.]
                    },
                    [1.; 3],
                );
            }
            turns::rotations::geometry::compound::<D>(
                &mut s,
                sweeps::PUSHER,
                vec![
                    turns::rotations::box_part::<D>([0.2; 3], [0., -1., 0.]),
                    turns::rotations::box_part::<D>([0.2; 3], [0., 1., 0.]),
                ],
            );
            turns::rotations::geometry::compound::<D>(
                &mut s,
                sweeps::WALL,
                vec![turns::rotations::box_part::<D>([0.2; 3], [0.; 3])],
            );
        }
        if label == "three members" || label == "external obstacle" {
            s.entities
                .insert(THIRD.into(), s.entities[sweeps::WALL].clone());
            turns::rotations::geometry::transform(
                &mut s,
                THIRD,
                if label == "three members" {
                    [0., -2., 0.]
                } else {
                    [-1., 0., 0.]
                },
                [0.5; 3],
            );
            if label == "external obstacle" {
                s.entities
                    .get_mut(THIRD)
                    .unwrap()
                    .components
                    .get_mut(if D == 2 {
                        engine_physics2d::RIGID_BODY2D
                    } else {
                        engine_physics::RIGID_BODY
                    })
                    .unwrap()["kind"] = json!("fixed");
            }
        }
        let e = sweeps::builder::<D>()?.build(s.clone(), 1)?;
        let mut q = request(e.world());
        match label {
            "perpendicular crossing" => q.members[1].displacement = [0., 4., 0.],
            "parallel" => q.members[1].displacement = [4., 0., 0.],
            "rotating doors" | "translation plus rotation" => {
                for (i, m) in q.members.iter_mut().enumerate() {
                    m.displacement = if label == "translation plus rotation" {
                        [0.25, 0., 0.]
                    } else {
                        [0.; 3]
                    };
                    m.angle = if i == 0 {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        -std::f32::consts::FRAC_PI_2
                    };
                }
            }
            "three members" => {
                let mut m = q.members[0].clone();
                m.target = e.world().entity_lifetime(THIRD).unwrap();
                m.displacement = [0., 4., 0.];
                q.members.push(m);
            }
            "pair exhaustion" => q.max_pair_tests = 1,
            "sample exhaustion" => q.max_samples = 1,
            "full turns" => {
                for m in &mut q.members {
                    m.angle = std::f32::consts::TAU;
                    m.displacement = [0.; 3];
                }
            }
            _ => {}
        }
        // Pair exhaustion must need more than one convex pair.
        if label == "pair exhaustion" {
            q.members[0].angle = std::f32::consts::FRAC_PI_2;
        }
        let (mut e, t) = submit::<D>(&e, q)?;
        record::<D>(&e, &s, &format!("{label}: pending"), &mut samples)?;
        sweeps::advance::<D>(&mut e, &s, 1)?;
        let r = receipt::<D>(&e, t);
        let expected = if label.ends_with("exhaustion") {
            KinematicOutcome::QueryFailed
        } else {
            KinematicOutcome::Applied
        };
        check(
            r.outcome == Some(expected),
            &format!("{D} {label}: unexpected outcome {:?}", r.outcome),
        )?;
        if let Some(result) = &r.result {
            let clear = matches!(label, "parallel" | "compound gap" | "full turns");
            check(
                result.hit.is_none() == clear,
                &format!("{D} {label}: unexpected collision"),
            )?;
            check(
                result.completed_fraction() == 1. || !clear,
                "Clear batch stopped early",
            )?;
            if !clear {
                check(
                    result.completed_fraction() < 0.6,
                    "Crossing batch did not stop before crossing",
                )?;
                if label == "external obstacle" {
                    check(
                        result.hit.as_ref().unwrap().request.b.body.entity_id == THIRD,
                        "Wrong external blocker",
                    )?;
                }
            }
            if label == "fast crossing" {
                let a = e
                    .world()
                    .get::<Transform>(sweeps::PUSHER)
                    .unwrap()
                    .translation[0];
                let b = e
                    .world()
                    .get::<Transform>(sweeps::WALL)
                    .unwrap()
                    .translation[0];
                check(
                    a < b && (a + b).abs() < 0.0001,
                    "Movers crossed or lost shared stop",
                )?;
            }
        } else {
            for id in [sweeps::PUSHER, sweeps::WALL] {
                check(
                    e.world().get::<Transform>(id).unwrap().translation
                        == if id == sweeps::PUSHER {
                            [-2., 0., 0.]
                        } else {
                            [2., 0., 0.]
                        },
                    "Failed batch partially moved",
                )?;
            }
        }
        record::<D>(&e, &s, &format!("{label}: applied"), &mut samples)?;
        let end: Vec<_> = [sweeps::PUSHER, sweeps::WALL]
            .map(|id| e.world().get::<Transform>(id).unwrap().clone())
            .into();
        sweeps::advance::<D>(&mut e, &s, 2)?;
        for (i, id) in [sweeps::PUSHER, sweeps::WALL].iter().enumerate() {
            check(
                *e.world().get::<Transform>(id).unwrap() == end[i],
                "Batch did not hold endpoint",
            )?;
        }
        record::<D>(&e, &s, &format!("{label}: held"), &mut samples)?;
    }
    let s = scene::<D>();
    for label in ["cancelled", "expired", "inactive", "paused"] {
        let e = sweeps::builder::<D>()?.build(s.clone(), 2)?;
        let (mut e, t) = submit::<D>(&e, request(e.world()))?;
        if label == "paused" {
            e.set_player_paused(true)?;
        } else {
            e = e.edited_candidate(|w| {
                match label {
                    "cancelled" => {
                        check(cancel_kinematic_batch::<D>(w, t)?, "Cancel failed")?;
                    }
                    "expired" => {
                        w.apply_entity_batch(EntityBatch {
                            despawn: [sweeps::WALL.into()].into(),
                            ..Default::default()
                        })?;
                        w.spawn(sweeps::WALL, s.entities[sweeps::WALL].clone())?;
                    }
                    "inactive" => w.set_entity_active(sweeps::WALL, false)?,
                    _ => {}
                }
                Ok(())
            })?;
        }
        record::<D>(&e, &s, &format!("{label}: pending"), &mut samples)?;
        sweeps::advance::<D>(&mut e, &s, 1)?;
        let expected = match label {
            "cancelled" => Some(KinematicOutcome::Cancelled),
            "expired" => Some(KinematicOutcome::TargetExpired),
            _ => None,
        };
        check(
            receipt::<D>(&e, t).outcome == expected,
            "Batch lifetime/pause policy failed",
        )?;
        check(
            e.world()
                .get::<Transform>(sweeps::PUSHER)
                .unwrap()
                .translation
                == [-2., 0., 0.],
            "Cancelled/deferred batch partially moved",
        )?;
        record::<D>(&e, &s, &format!("{label}: deferred"), &mut samples)?;
        if label == "paused" {
            e.set_player_paused(false)?;
        }
        if label == "inactive" {
            e = e.edited_candidate(|w| w.set_entity_active(sweeps::WALL, true))?;
        }
        sweeps::advance::<D>(&mut e, &s, 1)?;
        if label == "paused" || label == "inactive" {
            check(
                receipt::<D>(&e, t).outcome == Some(KinematicOutcome::Applied),
                "Deferred batch did not resume",
            )?;
        }
        record::<D>(&e, &s, &format!("{label}: continued"), &mut samples)?;
        e = e.edited_candidate(|w| acknowledge_kinematic_batch::<D>(w, t))?;
        record::<D>(&e, &s, &format!("{label}: acknowledged"), &mut samples)?;
    }
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?]}))
}
