//! Small geometry fixture; reuse the existing command fixture's factory and saves.
#![allow(dead_code)]
#[path = "kinematic_commands.rs"]
mod commands;
pub use commands::{PUSHER, advance, builder, submit};
use engine_core::kinematic_commands::*;
use engine_core::{Engine, EngineWorld, Transform};
use engine_model::Scene;
use serde_json::{Value, json};
pub const WALL: &str = commands::CRATE;
const OTHER: &str = "bc030000-0000-4000-8000-000000000003";
pub fn scene<const D: u8>() -> Scene {
    let mut source = commands::scene::<D>();
    let wall = source.entities.get_mut(WALL).unwrap();
    wall.components
        .get_mut(if D == 2 {
            engine_physics2d::RIGID_BODY2D
        } else {
            engine_physics::RIGID_BODY
        })
        .unwrap()["kind"] = json!("fixed");
    wall.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [2., 0., 0.],
            scale: [0.1, 8., 8.],
            ..Default::default()
        }),
    );
    source
}
pub fn command(displacement: [f32; 3]) -> KinematicCommand {
    KinematicCommand::MoveAndCollide {
        displacement,
        margin: 0.001,
    }
}
fn check(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn record<const D: u8>(
    e: &Engine,
    source: &Scene,
    label: &str,
    samples: &mut Vec<Value>,
) -> Result<(), String> {
    let checkpoint = e.checkpoint()?;
    let restored = builder::<D>()?.restore_checkpoint(
        source.clone(),
        serde_json::from_value(serde_json::to_value(&checkpoint).unwrap()).unwrap(),
    )?;
    check(
        restored.checkpoint()? == checkpoint && restored.snapshot()? == e.snapshot()?,
        "Static sweep restore changed state",
    )?;
    samples.push(
        json!({"label":label,"observation":{"snapshot":e.snapshot()?,"checkpoint":checkpoint}}),
    );
    Ok(())
}
pub fn sample<const D: u8>(e: &Engine, id: KinematicCommandId) -> &KinematicSweep {
    kinematic_command_record::<D>(e.world(), id)
        .unwrap()
        .motion
        .as_ref()
        .unwrap()
        .sweep
        .as_ref()
        .unwrap()
}
fn transform(source: &mut Scene, id: &str, value: Transform) {
    source
        .entities
        .get_mut(id)
        .unwrap()
        .components
        .insert("engine.transform3d@1".into(), json!(value));
}
fn compound<const D: u8>(source: &mut Scene, gap: bool) {
    let parts:Vec<_>=[-1.,1.].iter().map(|&side| {
        if D==2 {json!({"shape":{"kind":"box","size":[0.5,0.5]},"translation":if gap {[0.,side]} else {[side*0.5,0.]},"rotation":0.})}
        else {json!({"shape":{"kind":"box","size":[0.5,0.5,0.5]},"translation":if gap {[0.,side,0.]} else {[side*0.5,0.,0.]},"rotation":[0.,0.,0.,1.]})}
    }).collect();
    let e = source.entities.get_mut(PUSHER).unwrap();
    if D == 2 {
        let c = e.components.get_mut(engine_physics2d::COLLIDER2D).unwrap();
        c["shape"] = json!("compound");
        c["parts"] = json!(parts);
    } else {
        e.components.get_mut(engine_physics::COLLIDER).unwrap()["shape"] = json!("compound");
        e.components.insert(
            engine_physics::COMPOUND_COLLIDER.into(),
            json!({"parts":parts}),
        );
    }
    if gap {
        transform(
            source,
            WALL,
            Transform {
                translation: [2., 0., 0.],
                scale: [0.1, 0.25, 0.25],
                ..Default::default()
            },
        );
    }
}
fn exclude<const D: u8>(w: &mut EngineWorld) -> Result<(), String> {
    let a = w.entity_lifetime(PUSHER).unwrap();
    let b = w.entity_lifetime(WALL).unwrap();
    if D == 2 {
        engine_physics2d::add_collision_exception(w, &a, &b)?;
    } else {
        engine_physics::add_collision_exception(w, &a, &b)?;
    }
    Ok(())
}
fn trial<const D: u8>() -> Result<Value, String> {
    let mut samples = vec![];
    for label in [
        "thin wall",
        "free",
        "zero clear",
        "overlap away",
        "zero overlap",
        "sensor",
        "inactive",
        "mask",
        "exception",
        "compound",
        "compound gap",
        "rotated scaled",
        "corner",
        "parented",
        "compound blocker",
        "touch tangent",
        "touch away",
    ] {
        let mut source = scene::<D>();
        let mut displacement = [8., 0., 0.];
        match label {
            "free" => displacement = [-2., 0., 0.],
            "zero clear" => displacement = [0.; 3],
            "overlap away" | "zero overlap" => {
                transform(
                    &mut source,
                    WALL,
                    Transform {
                        translation: [0.2, 0., 0.],
                        scale: [0.1, 8., 8.],
                        ..Default::default()
                    },
                );
                displacement = if label == "zero overlap" {
                    [0.; 3]
                } else {
                    [-2., 0., 0.]
                };
            }
            "sensor" => {
                source
                    .entities
                    .get_mut(WALL)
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
                        .get_mut(WALL)
                        .unwrap()
                        .components
                        .get_mut(engine_physics2d::COLLIDER2D)
                        .unwrap()["filter"] = json!(0);
                } else {
                    source.entities.get_mut(WALL).unwrap().components.insert(
                        engine_physics::COLLISION_GROUPS.into(),
                        json!({"memberships":1,"filter":0}),
                    );
                }
            }
            "compound" | "compound gap" => compound::<D>(&mut source, label == "compound gap"),
            "rotated scaled" => transform(
                &mut source,
                PUSHER,
                Transform {
                    rotation: [0., 0., 0.38268343, 0.9238795],
                    scale: [2.; 3],
                    ..Default::default()
                },
            ),
            "corner" => {
                source
                    .entities
                    .insert(OTHER.into(), source.entities[WALL].clone());
                transform(
                    &mut source,
                    OTHER,
                    Transform {
                        translation: [0., 2., 0.],
                        scale: [8., 0.1, 8.],
                        ..Default::default()
                    },
                );
                displacement = [8., 8., 0.];
            }
            "parented" => {
                source.entities.insert(OTHER.into(),serde_json::from_value(json!({"label":"anchor","components":{"engine.transform3d@1":Transform{translation:[0.5,0.,0.],scale:[2.;3],..Default::default()}}})).unwrap());
                source.entities.get_mut(PUSHER).unwrap().parent = Some(OTHER.into());
            }
            "compound blocker" => {
                transform(&mut source, WALL, Transform::default());
                let parts:Vec<Value>=[([0.1,8.,8.],[2.,0.,0.]),([20.,1.,20.],[0.,-1.,0.])].into_iter().map(|(size,translation)| {
                    if D==2 {json!({"shape":{"kind":"box","size":[size[0],size[1]]},"translation":[translation[0],translation[1]],"rotation":0.})}
                    else {json!({"shape":{"kind":"box","size":size},"translation":translation,"rotation":[0.,0.,0.,1.]})}
                }).collect();
                if D == 2 {
                    let c = source
                        .entities
                        .get_mut(WALL)
                        .unwrap()
                        .components
                        .get_mut(engine_physics2d::COLLIDER2D)
                        .unwrap();
                    c["shape"] = json!("compound");
                    c["parts"] = json!(parts);
                } else {
                    let e = source.entities.get_mut(WALL).unwrap();
                    e.components.get_mut(engine_physics::COLLIDER).unwrap()["shape"] =
                        json!("compound");
                    e.components.insert(
                        engine_physics::COMPOUND_COLLIDER.into(),
                        json!({"parts":parts}),
                    );
                }
            }
            "touch tangent" | "touch away" => {
                transform(
                    &mut source,
                    WALL,
                    Transform {
                        translation: [0., -1., 0.],
                        scale: [20., 1., 20.],
                        ..Default::default()
                    },
                );
                displacement = if label == "touch away" {
                    [0., 2., 0.]
                } else {
                    [2., 0., 0.]
                };
            }
            _ => {}
        }
        let mut e = builder::<D>()?.build(source.clone(), 7)?;
        if label == "inactive" {
            e = e.edited_candidate(|w| w.set_entity_active(WALL, false))?;
        }
        if label == "exception" {
            e = e.edited_candidate(exclude::<D>)?;
        }
        let before_query = e.checkpoint()?;
        let transform = e.world().world_transform(PUSHER)?;
        let request = engine_core::motion_test::MotionTest {
            from: KinematicPose {
                translation: transform.translation,
                rotation: transform.rotation,
            },
            displacement,
            margin: 0.001,
        };
        let target = e.world().entity_lifetime(PUSHER).unwrap();
        let prediction = if D == 2 {
            engine_physics2d::test_motion(e.world(), &target, &request)?
        } else {
            engine_physics::test_motion(e.world(), &target, &request)?
        };
        check(
            e.checkpoint()? == before_query,
            "Motion query mutated complete checkpoint",
        )?;
        let (mut e, ticket) = submit::<D>(&e, command(displacement))?;
        if label == "thin wall" {
            record::<D>(&e, &source, "pending fast crossing", &mut samples)?;
        }
        advance::<D>(&mut e, &source, 1)?;
        check(
            kinematic_command_record::<D>(e.world(), ticket)
                .unwrap()
                .outcome
                == Some(KinematicOutcome::Applied),
            &format!("Sweep failed: {label} dimension {D}"),
        )?;
        let s = sample::<D>(&e, ticket);
        check(
            (0..3).all(|i| {
                (prediction.travel[i] - s.travel[i]).abs() < 0.00001
                    && (prediction.remainder[i] - s.remainder[i]).abs() < 0.00001
            }) && prediction.hit.as_ref().map(|h| &h.collider)
                == s.hit.as_ref().map(|h| &h.collider)
                && prediction
                    .hit
                    .as_ref()
                    .zip(s.hit.as_ref())
                    .is_none_or(|(a, b)| {
                        (a.fraction - b.fraction).abs() < 0.00001
                            && (0..3).all(|i| {
                                (a.normal[i] - b.normal[i]).abs() < 0.00001
                                    && (a.point[i] - b.point[i]).abs() < 0.00001
                            })
                    }),
            &format!("Prediction disagrees with execution: {label} dimension {D}"),
        )?;
        match label {
            "thin wall" | "corner" | "compound blocker" => {
                let h = s.hit.as_ref().ok_or("Thin wall crossing missed")?;
                check(
                    h.collider.entity_id == WALL
                        && h.normal[0] < -0.99
                        && !h.started_overlapping
                        && (s.travel[0] - 1.449).abs() < 0.002
                        && s.remainder[0] > 6.,
                    "Wrong thin-wall stop or normal",
                )?;
            }
            "overlap away" | "zero overlap" => check(
                s.travel == [0.; 3]
                    && s.hit
                        .as_ref()
                        .is_some_and(|h| h.started_overlapping && h.fraction == 0.),
                "Initial overlap must stop without depenetration",
            )?,
            "parented" => check(
                s.hit.is_some() && (s.travel[0] - 0.449).abs() < 0.002,
                "Sweep did not use composed parent geometry",
            )?,
            "compound" => check(
                s.hit.is_some() && (s.travel[0] - 1.199).abs() < 0.002,
                "Compound sweep ignored offset geometry",
            )?,
            "rotated scaled" => check(
                s.hit.is_some() && s.travel[0] > 0.4 && s.travel[0] < 0.7,
                "Sweep ignored rotation or scale",
            )?,
            _ => check(
                s.hit.is_none() && (0..3).all(|i| (s.travel[i] - displacement[i]).abs() < 0.001),
                &format!("Filtered or clear sweep blocked: {label} dimension {D}"),
            )?,
        }
        record::<D>(&e, &source, label, &mut samples)?;
        samples.last_mut().unwrap()["prediction"] = json!(prediction);
        if label == "thin wall" {
            let historical = sample::<D>(&e, ticket).clone();
            advance::<D>(&mut e, &source, 2)?;
            check(
                sample::<D>(&e, ticket) == &historical,
                "Holding rewrote sweep receipt",
            )?;
            record::<D>(&e, &source, "held swept endpoint", &mut samples)?;
            e = e.edited_candidate(|w| {
                w.apply_entity_batch(engine_core::EntityBatch {
                    despawn: [WALL.into()].into(),
                    ..Default::default()
                })?;
                w.spawn(WALL, source.entities[WALL].clone())
            })?;
            check(
                sample::<D>(&e, ticket) == &historical
                    && e.world().entity_lifetime(WALL).unwrap()
                        != historical.hit.as_ref().unwrap().collider,
                "Historical hit retargeted replacement",
            )?;
            record::<D>(&e, &source, "historical replaced blocker", &mut samples)?;
        }
    }
    let source = scene::<D>();
    let e = builder::<D>()?.build(source.clone(), 7)?;
    let (mut e, ticket) = submit::<D>(&e, command([8., 0., 0.]))?;
    e.set_player_paused(true)?;
    advance::<D>(&mut e, &source, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), ticket)
            .unwrap()
            .outcome
            .is_none(),
        "Pause consumed sweep",
    )?;
    record::<D>(&e, &source, "paused sweep", &mut samples)?;
    e.set_player_paused(false)?;
    e = e.edited_candidate(|w| w.set_entity_active(PUSHER, false))?;
    advance::<D>(&mut e, &source, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), ticket)
            .unwrap()
            .outcome
            .is_none(),
        "Inactive mover consumed sweep",
    )?;
    record::<D>(&e, &source, "inactive sweep", &mut samples)?;
    e = e.edited_candidate(|w| {
        w.set_entity_active(PUSHER, true)?;
        let mut t = w.get::<Transform>(WALL).unwrap().clone();
        t.translation[0] = 3.;
        w.insert(WALL, t)
    })?;
    advance::<D>(&mut e, &source, 1)?;
    check(
        (sample::<D>(&e, ticket).travel[0] - 2.449).abs() < 0.002,
        "Sweep did not sample edited blocker",
    )?;
    record::<D>(&e, &source, "resumed edited blocker", &mut samples)?;
    let (e, cancel) = submit::<D>(&e, command([-2., 0., 0.]))?;
    let mut e = e.edited_candidate(|w| {
        cancel_kinematic_command::<D>(w, cancel)?;
        Ok(())
    })?;
    advance::<D>(&mut e, &source, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), cancel)
            .unwrap()
            .outcome
            == Some(KinematicOutcome::Cancelled),
        "Cancelled sweep executed",
    )?;
    record::<D>(&e, &source, "cancelled sweep", &mut samples)?;
    let (e, expired) = submit::<D>(&e, command([8., 0., 0.]))?;
    let mut e = e.edited_candidate(|w| {
        w.apply_entity_batch(engine_core::EntityBatch {
            despawn: [PUSHER.into()].into(),
            ..Default::default()
        })?;
        w.spawn(PUSHER, source.entities[PUSHER].clone())
    })?;
    advance::<D>(&mut e, &source, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), expired)
            .unwrap()
            .outcome
            == Some(KinematicOutcome::TargetExpired),
        "Replacement inherited sweep",
    )?;
    record::<D>(&e, &source, "expired sweep", &mut samples)?;
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?]}))
}
