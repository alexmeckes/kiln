//! Extend the existing body-query fixture; no game or device dependency.
#[allow(dead_code)]
#[path = "recovery_test.rs"]
mod geometry;
use engine_core::{
    Engine, EngineWorld, Transform, deferred_commands::EntityLifetime, kinematic_commands::*,
    slide_test::*,
};
use engine_model::Scene;
pub use geometry::sweeps;
use serde_json::{Value, json};
pub fn request() -> SlideTest {
    SlideTest {
        from: KinematicPose {
            translation: [0.; 3],
            rotation: [0., 0., 0., 1.],
        },
        displacement: [4., 3., 0.],
        margin: 0.001,
        max_slides: 8,
    }
}
pub fn command(q: &SlideTest) -> KinematicCommand {
    KinematicCommand::MoveAndSlide {
        displacement: q.displacement,
        margin: q.margin,
        max_slides: q.max_slides,
    }
}
pub fn query<const D: u8>(
    w: &EngineWorld,
    target: &EntityLifetime,
    q: &SlideTest,
) -> Result<SlideTestResult, String> {
    if D == 2 {
        engine_physics2d::test_slide(w, target, q)
    } else {
        engine_physics::test_slide(w, target, q)
    }
}
fn check(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn observation(e: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?}))
}
fn record<const D: u8>(
    e: &Engine,
    s: &Scene,
    label: &str,
    samples: &mut Vec<Value>,
) -> Result<(), String> {
    let saved = e.checkpoint()?;
    let restored = sweeps::builder::<D>()?
        .restore_checkpoint(s.clone(), serde_json::from_value(json!(saved)).unwrap())?;
    check(
        observation(e)? == observation(&restored)?,
        "Static slide restoration differs",
    )?;
    samples.push(json!({"label":label,"observation":observation(e)?}));
    Ok(())
}
fn query_record<const D: u8>(
    s: &Scene,
    label: &str,
    q: &SlideTest,
    samples: &mut Vec<Value>,
) -> Result<SlideTestResult, String> {
    let e = sweeps::builder::<D>()?.build(s.clone(), 1)?;
    let pin = e.world().entity_lifetime(sweeps::PUSHER).unwrap();
    let before = observation(&e)?;
    let result = query::<D>(e.world(), &pin, q)?;
    result.validate::<D>()?;
    check(
        query::<D>(e.world(), &pin, q)? == result && observation(&e)? == before,
        "Slide query mutated state or repeated differently",
    )?;
    let retained: SlideTestResult =
        serde_json::from_value(json!(result)).map_err(|e| e.to_string())?;
    check(retained == result, "Serialized slide changed")?;
    let restored = sweeps::builder::<D>()?.restore_checkpoint(
        s.clone(),
        serde_json::from_value(json!(e.checkpoint()?)).unwrap(),
    )?;
    check(
        query::<D>(restored.world(), &pin, q)? == result && observation(&restored)? == before,
        "Restored slide query differs",
    )?;
    samples.push(json!({"label":label,"result":result,"observation":before}));
    Ok(result)
}
fn part<const D: u8>(x: f32, y: f32) -> Value {
    if D == 2 {
        json!({"shape":{"kind":"box","size":[0.5,0.5]},"translation":[x,y],"rotation":0.})
    } else {
        json!({"shape":{"kind":"box","size":[0.5,0.5,0.5]},"translation":[x,y,0.],"rotation":[0.,0.,0.,1.]})
    }
}
fn trial<const D: u8>() -> Result<Value, String> {
    let source = sweeps::scene::<D>();
    let mut samples = vec![];
    let q = request();
    let wall = query_record::<D>(&source, "diagonal wall", &q, &mut samples)?;
    check(
        wall.status == SlideStatus::Complete
            && wall.segments.len() == 2
            && (wall.travel[0] - 1.4492).abs() < 0.002
            && (wall.travel[1] - 3.).abs() < 1e-5,
        "Wall did not slide",
    )?;
    let mut limited = q.clone();
    limited.max_slides = 1;
    let r = query_record::<D>(&source, "bounded work", &limited, &mut samples)?;
    check(
        r.status == SlideStatus::IterationLimit && r.unresolved && r.remaining[1] > 1.,
        "Iteration limit hid residual",
    )?;
    let mut corner = source.clone();
    corner.entities.insert(
        geometry::OTHER.into(),
        source.entities[sweeps::WALL].clone(),
    );
    geometry::transform(&mut corner, geometry::OTHER, [0., 2., 0.], [8., 0.1, 8.]);
    let r = query_record::<D>(&corner, "inside corner", &q, &mut samples)?;
    check(
        r.status == SlideStatus::Blocked
            && r.segments.len() == 2
            && r.travel[0] < 1.45
            && r.travel[1] < 1.45
            && r.remaining == [0.; 3],
        "Corner escaped or oscillated",
    )?;
    let mut crease = q.clone();
    if D == 3 {
        crease.displacement[2] = 3.;
    }
    let r = query_record::<D>(&corner, "crease", &crease, &mut samples)?;
    check(
        if D == 3 {
            r.status == SlideStatus::Complete && (r.travel[2] - 3.).abs() < 1e-5
        } else {
            r.status == SlideStatus::Blocked
        },
        "Contact planes lost crease motion",
    )?;
    let mut narrow = corner.clone();
    geometry::transform(&mut narrow, sweeps::WALL, [0.6, 0., 0.], [0.1, 8., 8.]);
    geometry::transform(&mut narrow, geometry::OTHER, [-0.6, 0., 0.], [0.1, 8., 8.]);
    let mut along = q.clone();
    along.displacement = [0., 3., 0.];
    let r = query_record::<D>(&narrow, "narrow passage", &along, &mut samples)?;
    check(
        r.status == SlideStatus::Complete && r.travel == along.displacement,
        "Narrow clear passage blocked",
    )?;
    let mut touch = source.clone();
    geometry::transform(&mut touch, sweeps::WALL, [1., 0., 0.], [1., 8., 8.]);
    let r = query_record::<D>(&touch, "touching into wall", &q, &mut samples)?;
    check(
        r.status == SlideStatus::Complete && r.travel[0] == 0. && r.travel[1] == 3.,
        "Touching misclassified as penetration",
    )?;
    geometry::transform(&mut touch, sweeps::WALL, [0.9, 0., 0.], [1., 8., 8.]);
    let r = query_record::<D>(&touch, "initial overlap", &q, &mut samples)?;
    check(
        r.status == SlideStatus::InitialOverlap && r.unresolved && r.travel == [0.; 3],
        "Overlap recovered implicitly",
    )?;
    let mut zero = q.clone();
    zero.displacement = [0.; 3];
    let r = query_record::<D>(&source, "zero motion", &zero, &mut samples)?;
    check(
        r.status == SlideStatus::Complete && r.travel == [0.; 3],
        "Zero motion changed placement",
    )?;
    let mut alternate = q.clone();
    alternate.from.translation = [0., 10., 0.];
    let r = query_record::<D>(&source, "hypothetical pose", &alternate, &mut samples)?;
    check(
        r.travel == alternate.displacement,
        "Hypothetical origin ignored",
    )?;
    let mut compound = source.clone();
    geometry::compound::<D>(
        &mut compound,
        sweeps::PUSHER,
        vec![part::<D>(-0.25, 0.), part::<D>(0.25, 0.)],
    );
    let r = query_record::<D>(&compound, "compound mover", &q, &mut samples)?;
    check(
        r.status == SlideStatus::Complete && r.travel[0] < 1.45 && r.travel[1] == 3.,
        "Compound mover failed to slide",
    )?;
    let mut gaps = source.clone();
    geometry::transform(&mut gaps, sweeps::WALL, [2., 0., 0.], [1.; 3]);
    geometry::compound::<D>(
        &mut gaps,
        sweeps::WALL,
        vec![part::<D>(0., -2.), part::<D>(0., 2.)],
    );
    let mut straight = q.clone();
    straight.displacement = [4., 0., 0.];
    let r = query_record::<D>(&gaps, "compound gap", &straight, &mut samples)?;
    check(
        r.travel == straight.displacement,
        "Compound gap became solid",
    )?;
    let mut rotated = source.clone();
    rotated
        .entities
        .get_mut(sweeps::WALL)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["rotation"] = json!([0., 0., 0.38268343, 0.9238795]);
    let r = query_record::<D>(&rotated, "angled surface", &q, &mut samples)?;
    check(
        r.segments.len() > 1 && r.travel[0] > 0. && r.travel[1] < 3.,
        "Angled surface did not slide",
    )?;
    for kind in ["sensor", "mask"] {
        let mut filtered = source.clone();
        let c = filtered
            .entities
            .get_mut(sweeps::WALL)
            .unwrap()
            .components
            .get_mut(if D == 2 {
                engine_physics2d::COLLIDER2D
            } else {
                engine_physics::COLLIDER
            })
            .unwrap();
        if kind == "sensor" {
            c["sensor"] = json!(true);
        } else if D == 2 {
            c["filter"] = json!(0);
        } else {
            filtered
                .entities
                .get_mut(sweeps::WALL)
                .unwrap()
                .components
                .insert(
                    engine_physics::COLLISION_GROUPS.into(),
                    json!({"memberships":1,"filter":0}),
                );
        }
        let r = query_record::<D>(&filtered, kind, &q, &mut samples)?;
        check(r.travel == q.displacement, "Slide ignored filter")?;
    }
    let mut oriented = q.clone();
    oriented.from.rotation = [0., 0., 0.38268343, 0.9238795];
    let r = query_record::<D>(&source, "rotated source", &oriented, &mut samples)?;
    check(
        r.status == SlideStatus::Complete
            && r.travel[0] < wall.travel[0]
            && r.end.rotation == oriented.from.rotation,
        "Source orientation lost",
    )?;
    let mut round = source.clone();
    let shape = if D == 2 {
        json!({"shape":{"kind":"circle","diameter":1.0},"translation":[0.,0.],"rotation":0.})
    } else {
        json!({"shape":{"kind":"sphere","radius":0.5},"translation":[0.,0.,0.],"rotation":[0.,0.,0.,1.]})
    };
    geometry::compound::<D>(&mut round, sweeps::PUSHER, vec![shape]);
    let r = query_record::<D>(&round, "round convex source", &q, &mut samples)?;
    check(
        r.status == SlideStatus::Complete && (r.travel[1] - 3.).abs() < 0.001,
        "Round source did not slide",
    )?;
    let e = sweeps::builder::<D>()?.build(source.clone(), 1)?;
    let (mut e, ticket) = sweeps::submit::<D>(&e, command(&q))?;
    record::<D>(&e, &source, "queued slide", &mut samples)?;
    e.set_player_paused(true)?;
    sweeps::advance::<D>(&mut e, &source, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), ticket)
            .unwrap()
            .outcome
            .is_none(),
        "Paused slide consumed",
    )?;
    record::<D>(&e, &source, "paused pending", &mut samples)?;
    e.set_player_paused(false)?;
    sweeps::advance::<D>(&mut e, &source, 1)?;
    let receipt = kinematic_command_record::<D>(e.world(), ticket).unwrap();
    check(
        receipt.outcome == Some(KinematicOutcome::Applied)
            && receipt.motion.as_ref().unwrap().slide.as_ref() == Some(&wall),
        "Queued slide/query disagree",
    )?;
    record::<D>(&e, &source, "applied slide", &mut samples)?;
    let endpoint = e.world().get::<Transform>(sweeps::PUSHER).unwrap().clone();
    sweeps::advance::<D>(&mut e, &source, 3)?;
    check(
        e.world().get::<Transform>(sweeps::PUSHER) == Some(&endpoint),
        "Slide endpoint drifted",
    )?;
    record::<D>(&e, &source, "held endpoint", &mut samples)?;
    e = e.edited_candidate(|w| {
        w.apply_entity_batch(engine_core::EntityBatch {
            despawn: [sweeps::WALL.into()].into(),
            ..Default::default()
        })?;
        w.spawn(sweeps::WALL, source.entities[sweeps::WALL].clone())
    })?;
    check(
        kinematic_command_record::<D>(e.world(), ticket)
            .unwrap()
            .motion
            .as_ref()
            .unwrap()
            .slide
            .as_ref()
            == Some(&wall),
        "Historical slide hit repinned",
    )?;
    record::<D>(&e, &source, "replaced blocker history", &mut samples)?;
    let (mut e, cancelled) = sweeps::submit::<D>(&e, command(&q))?;
    e = e.edited_candidate(|w| {
        cancel_kinematic_command::<D>(w, cancelled)?;
        Ok(())
    })?;
    sweeps::advance::<D>(&mut e, &source, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), cancelled)
            .unwrap()
            .outcome
            == Some(KinematicOutcome::Cancelled),
        "Cancellation lost",
    )?;
    record::<D>(&e, &source, "cancelled slide", &mut samples)?;
    let (e, old) = sweeps::submit::<D>(&e, command(&q))?;
    let (mut e, new) = sweeps::submit::<D>(
        &e,
        KinematicCommand::Teleport {
            pose: q.from.clone(),
        },
    )?;
    sweeps::advance::<D>(&mut e, &source, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), old)
            .unwrap()
            .outcome
            == Some(KinematicOutcome::Superseded)
            && kinematic_command_record::<D>(e.world(), new)
                .unwrap()
                .outcome
                == Some(KinematicOutcome::Applied),
        "Mixed supersession failed",
    )?;
    record::<D>(&e, &source, "superseded slide", &mut samples)?;
    let (mut e, expired) = sweeps::submit::<D>(&e, command(&q))?;
    e = e.edited_candidate(|w| {
        w.apply_entity_batch(engine_core::EntityBatch {
            despawn: [sweeps::PUSHER.into()].into(),
            ..Default::default()
        })?;
        w.spawn(sweeps::PUSHER, source.entities[sweeps::PUSHER].clone())
    })?;
    sweeps::advance::<D>(&mut e, &source, 1)?;
    check(
        kinematic_command_record::<D>(e.world(), expired)
            .unwrap()
            .outcome
            == Some(KinematicOutcome::TargetExpired),
        "Replacement inherited slide",
    )?;
    record::<D>(&e, &source, "expired slide", &mut samples)?;
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?]}))
}
