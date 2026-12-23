//! Reuse the existing pusher/wall fixture for bounded recovery observations.
#![allow(dead_code)]
#[path = "motion_test.rs"]
mod motion;
use engine_core::{Engine, EngineWorld, Transform, deferred_commands::EntityLifetime};
use engine_core::{kinematic_commands::*, recovery_test::*};
use engine_model::Scene;
pub use motion::sweeps;
use serde_json::{Value, json};
pub const OTHER: &str = "bc030000-0000-4000-8000-000000000003";
pub fn request() -> RecoveryTest {
    RecoveryTest {
        from: motion::request().from,
        clearance: 0.001,
        max_distance: 2.,
        max_iterations: 8,
    }
}
pub fn query<const D: u8>(
    world: &EngineWorld,
    target: &EntityLifetime,
    q: &RecoveryTest,
) -> Result<RecoveryTestResult, String> {
    if D == 2 {
        engine_physics2d::test_recovery(world, target, q)
    } else {
        engine_physics::test_recovery(world, target, q)
    }
}
pub fn transform(source: &mut Scene, id: &str, translation: [f32; 3], scale: [f32; 3]) {
    source.entities.get_mut(id).unwrap().components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation,
            scale,
            ..Default::default()
        }),
    );
}
pub fn scene<const D: u8>() -> Scene {
    let mut s = sweeps::scene::<D>();
    transform(&mut s, sweeps::WALL, [0.4, 0., 0.], [0.1, 8., 8.]);
    s
}
pub fn compound<const D: u8>(s: &mut Scene, id: &str, parts: Vec<Value>) {
    let entity = s.entities.get_mut(id).unwrap();
    let collider = entity
        .components
        .get_mut(if D == 2 {
            engine_physics2d::COLLIDER2D
        } else {
            engine_physics::COLLIDER
        })
        .unwrap();
    collider["shape"] = json!("compound");
    if D == 2 {
        collider["parts"] = json!(parts)
    } else {
        entity.components.insert(
            engine_physics::COMPOUND_COLLIDER.into(),
            json!({"parts":parts}),
        );
    }
}
fn part<const D: u8>(size: [f32; 3], translation: [f32; 3]) -> Value {
    if D == 2 {
        json!({"shape":{"kind":"box","size":[size[0],size[1]]},"translation":[translation[0],translation[1]],"rotation":0.})
    } else {
        json!({"shape":{"kind":"box","size":size},"translation":translation,"rotation":[0.,0.,0.,1.]})
    }
}
fn check(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn record<const D: u8>(
    e: &Engine,
    source: &Scene,
    label: &str,
    q: &RecoveryTest,
    samples: &mut Vec<Value>,
) -> Result<RecoveryTestResult, String> {
    let cp = e.checkpoint()?;
    let snapshot = e.snapshot()?;
    let target = e.world().entity_lifetime(sweeps::PUSHER).unwrap();
    let result = query::<D>(e.world(), &target, q)?;
    check(
        query::<D>(e.world(), &target, q)? == result
            && cp == e.checkpoint()?
            && snapshot == e.snapshot()?,
        "Recovery query changed state",
    )?;
    if !result.unresolved && q.clearance > RECOVERY_TOLERANCE {
        let motion = engine_core::motion_test::MotionTest {
            from: result.end.clone(),
            displacement: [0.; 3],
            margin: 0.,
        };
        let hit = if D == 2 {
            engine_physics2d::test_motion(e.world(), &target, &motion)?
        } else {
            engine_physics::test_motion(e.world(), &target, &motion)?
        };
        check(
            hit.hit.is_none(),
            "Independent motion query still finds penetration at recovered pose",
        )?;
    }
    let retained: RecoveryTestResult =
        serde_json::from_value(json!(result)).map_err(|e| e.to_string())?;
    check(
        retained == result,
        "Recovery observation failed serialization",
    )?;
    let r = sweeps::builder::<D>()?
        .restore_checkpoint(source.clone(), serde_json::from_value(json!(cp)).unwrap())?;
    check(
        query::<D>(r.world(), &target, q)? == result && r.checkpoint()? == cp,
        "Restored recovery differs",
    )?;
    check(
        result.distance_used <= q.max_distance && result.iterations <= q.max_iterations,
        "Recovery exceeded work or distance bounds",
    )?;
    check(
        result.unresolved
            == result
                .remaining_contacts
                .iter()
                .any(|c| q.clearance - c.separation > RECOVERY_TOLERANCE),
        "Final clearance flag disagrees with complete sample",
    )?;
    samples.push(json!({"label":label,"request":q,"result":result,"observation":{"checkpoint":cp,"snapshot":snapshot}}));
    Ok(result)
}
fn trial<const D: u8>() -> Result<Value, String> {
    let mut samples = vec![];
    for label in [
        "clear",
        "single",
        "corner",
        "compound blocker",
        "compound mover",
        "compound gap",
        "tight space",
        "distance limit",
        "zero budget",
        "touch",
        "zero clearance",
        "rotated scaled",
        "sensor",
        "mask",
        "inactive blocker",
        "exception",
        "inactive source",
        "hypothetical",
        "paused",
    ] {
        let mut source = scene::<D>();
        let mut q = request();
        match label {
            "clear" => transform(&mut source, sweeps::WALL, [2., 0., 0.], [0.1, 8., 8.]),
            "corner" | "tight space" => {
                source
                    .entities
                    .insert(OTHER.into(), source.entities[sweeps::WALL].clone());
                if label == "corner" {
                    transform(&mut source, OTHER, [0., -0.4, 0.], [8., 0.1, 8.]);
                } else {
                    transform(&mut source, OTHER, [-0.4, 0., 0.], [0.1, 8., 8.]);
                    q.max_distance = 10.;
                    q.max_iterations = 4;
                }
            }
            "compound blocker" => {
                transform(&mut source, sweeps::WALL, [0.; 3], [1.; 3]);
                compound::<D>(
                    &mut source,
                    sweeps::WALL,
                    vec![
                        part::<D>([0.1, 8., 8.], [0.4, 0., 0.]),
                        part::<D>([8., 0.1, 8.], [0., -0.4, 0.]),
                    ],
                );
            }
            "compound mover" | "compound gap" => {
                compound::<D>(
                    &mut source,
                    sweeps::PUSHER,
                    vec![
                        part::<D>([0.5; 3], [0., -1., 0.]),
                        part::<D>([0.5; 3], [0., 1., 0.]),
                    ],
                );
                transform(
                    &mut source,
                    sweeps::WALL,
                    [0.2, 0., 0.],
                    if label == "compound gap" {
                        [0.1, 0.25, 0.25]
                    } else {
                        [0.1, 8., 8.]
                    },
                );
            }
            "distance limit" => q.max_distance = 0.05,
            "zero budget" => q.max_distance = 0.,
            "touch" | "zero clearance" => {
                transform(&mut source, sweeps::WALL, [0.55, 0., 0.], [0.1, 8., 8.]);
                if label == "zero clearance" {
                    q.clearance = 0.;
                }
            }
            "rotated scaled" => {
                transform(&mut source, sweeps::PUSHER, [0.; 3], [2.; 3]);
                q.from.rotation = [0., 0., 0.38268343, 0.9238795];
            }
            "sensor" => {
                source
                    .entities
                    .get_mut(sweeps::WALL)
                    .unwrap()
                    .components
                    .get_mut(if D == 2 {
                        engine_physics2d::COLLIDER2D
                    } else {
                        engine_physics::COLLIDER
                    })
                    .unwrap()["sensor"] = json!(true)
            }
            "mask" => {
                if D == 2 {
                    source
                        .entities
                        .get_mut(sweeps::WALL)
                        .unwrap()
                        .components
                        .get_mut(engine_physics2d::COLLIDER2D)
                        .unwrap()["filter"] = json!(0);
                } else {
                    source
                        .entities
                        .get_mut(sweeps::WALL)
                        .unwrap()
                        .components
                        .insert(
                            engine_physics::COLLISION_GROUPS.into(),
                            json!({"memberships":1,"filter":0}),
                        );
                }
            }
            "hypothetical" => q.from.translation = [0., 10., 0.],
            _ => {}
        }
        let mut e = sweeps::builder::<D>()?.build(source.clone(), 5)?;
        if label == "inactive blocker" || label == "inactive source" {
            e = e.edited_candidate(|w| {
                w.set_entity_active(
                    if label == "inactive source" {
                        sweeps::PUSHER
                    } else {
                        sweeps::WALL
                    },
                    false,
                )
            })?;
        }
        if label == "exception" {
            e = e.edited_candidate(|w| {
                let a = w.entity_lifetime(sweeps::PUSHER).unwrap();
                let b = w.entity_lifetime(sweeps::WALL).unwrap();
                if D == 2 {
                    engine_physics2d::add_collision_exception(w, &a, &b)?;
                } else {
                    engine_physics::add_collision_exception(w, &a, &b)?;
                }
                Ok(())
            })?;
        }
        if label == "paused" {
            e.set_player_paused(true)?;
        }
        let result = record::<D>(&e, &source, label, &q, &mut samples)?;
        if ["tight space", "distance limit", "zero budget"].contains(&label) {
            check(
                result.unresolved && result.status != RecoveryStatus::Satisfied,
                &format!("Impossible/capped recovery falsely succeeded: {label} {D}"),
            )?;
        } else {
            check(
                !result.unresolved,
                &format!("Recovery unresolved: {label} {D}: {result:?}"),
            )?;
        }
        if [
            "clear",
            "compound gap",
            "sensor",
            "mask",
            "inactive blocker",
            "exception",
            "hypothetical",
            "zero clearance",
        ]
        .contains(&label)
        {
            check(
                result.correction == [0.; 3],
                "Clear/filtered geometry moved",
            )?;
        }
        if ["single", "inactive source", "paused"].contains(&label) {
            check(
                (result.correction[0] + 0.151).abs() < 0.002,
                "Wrong wall separation",
            )?;
        }
        if ["corner", "compound blocker"].contains(&label) {
            check(
                result.initial_contacts.len() == 2
                    && result.correction[0] < -0.14
                    && result.correction[1] > 0.14,
                "Corner lost a contact",
            )?;
        }
        if label == "compound blocker" {
            check(
                result.initial_contacts[0].collider_part == Some(0)
                    && result.initial_contacts[1].collider_part == Some(1),
                "Compound child identity lost",
            )?;
        }
        if label == "compound mover" {
            check(
                result.initial_contacts.len() == 2
                    && result.initial_contacts[0].source_part == 0
                    && result.initial_contacts[1].source_part == 1,
                "Mover child contacts lost",
            )?;
        }
        if label == "single" {
            let (mut applied, _) = sweeps::submit::<D>(
                &e,
                KinematicCommand::Teleport {
                    pose: result.end.clone(),
                },
            )?;
            sweeps::advance::<D>(&mut applied, &source, 1)?;
            let mut after = q.clone();
            after.from = result.end;
            let rechecked = record::<D>(
                &applied,
                &source,
                "explicit application",
                &after,
                &mut samples,
            )?;
            check(
                !rechecked.unresolved && rechecked.correction == [0.; 3],
                "Explicitly applied correction still overlaps",
            )?;
        }
    }
    let source = scene::<D>();
    let e = sweeps::builder::<D>()?.build(source.clone(), 5)?;
    let old = record::<D>(&e, &source, "before replacement", &request(), &mut samples)?;
    let e = e.edited_candidate(|w| {
        w.apply_entity_batch(engine_core::EntityBatch {
            despawn: [sweeps::WALL.into()].into(),
            ..Default::default()
        })?;
        w.spawn(sweeps::WALL, source.entities[sweeps::WALL].clone())
    })?;
    let new = record::<D>(&e, &source, "after replacement", &request(), &mut samples)?;
    check(
        old.initial_contacts[0].collider != new.initial_contacts[0].collider
            && old.correction == new.correction,
        "Historical contacts repinned replacement",
    )?;
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?]}))
}
