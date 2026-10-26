//! Two paths in the existing physical-query fixture; no game rules or devices.
#[allow(dead_code)]
#[path = "recovery_test.rs"]
pub mod geometry;
use engine_core::{
    Engine, EngineBuilder, EngineWorld, EntityBatch, InputState, kinematic_commands::KinematicPose,
    relative_motion::*,
};
use engine_model::Scene;
pub use geometry::sweeps;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Retained {
    pub observation: Option<RelativeMotionResult>,
}
pub fn builder<const D: u8>() -> Result<EngineBuilder, String> {
    let mut b = sweeps::builder::<D>()?;
    b.register_resource("fixture.relative_motion@1", Retained::default(), |r| {
        if let Some(r) = &r.observation {
            r.validate::<D>()?;
        }
        Ok(())
    })?;
    b.add_restore_validator(|w| {
        if let Some(r) = &w.resource::<Retained>().unwrap().observation {
            r.validate_history::<D>(w)?;
        }
        Ok(())
    });
    Ok(b)
}
pub fn scene<const D: u8>() -> Scene {
    let mut s = sweeps::scene::<D>();
    geometry::transform(&mut s, sweeps::WALL, [4., 0., 0.], [1.; 3]);
    s
}
pub fn request(w: &EngineWorld) -> RelativeMotionTest {
    let path = |id, x, dx| BodyMotionPath {
        body: w.entity_lifetime(id).unwrap(),
        from: KinematicPose {
            translation: [x, 0., 0.],
            rotation: [0., 0., 0., 1.],
        },
        displacement: [dx, 0., 0.],
    };
    RelativeMotionTest {
        a: path(sweeps::PUSHER, 0., 4.),
        b: path(sweeps::WALL, 4., -4.),
        max_pair_tests: MAX_RELATIVE_PAIR_TESTS,
    }
}
pub fn query<const D: u8>(
    w: &EngineWorld,
    q: &RelativeMotionTest,
) -> Result<RelativeMotionResult, String> {
    if D == 2 {
        engine_physics2d::test_relative_motion(w, q)
    } else {
        engine_physics::test_relative_motion(w, q)
    }
}
fn check(ok: bool, msg: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(msg.into()) }
}
fn observation(e: &Engine) -> Result<Value, String> {
    Ok(json!({"checkpoint":e.checkpoint()?,"snapshot":e.snapshot()?}))
}
fn record<const D: u8>(
    e: &Engine,
    s: &Scene,
    q: &RelativeMotionTest,
    label: &str,
    samples: &mut Vec<Value>,
) -> Result<RelativeMotionResult, String> {
    let before = observation(e)?;
    let result = query::<D>(e.world(), q)?;
    result.validate_history::<D>(e.world())?;
    check(
        query::<D>(e.world(), q)? == result && observation(e)? == before,
        "Relative query mutated state",
    )?;
    let saved = e.edited_candidate(|w| {
        w.resource_mut::<Retained>().unwrap().observation = Some(result.clone());
        Ok(())
    })?;
    let restored = builder::<D>()?.restore_checkpoint(
        s.clone(),
        serde_json::from_value(json!(saved.checkpoint()?)).unwrap(),
    )?;
    check(
        observation(&saved)? == observation(&restored)?
            && restored
                .world()
                .resource::<Retained>()
                .unwrap()
                .observation
                .as_ref()
                == Some(&result),
        "Saved relative observation changed",
    )?;
    check(
        query::<D>(restored.world(), q)? == result,
        "Restored query changed",
    )?;
    samples.push(json!({"label":label,"result":result,"observation":observation(&restored)?}));
    Ok(result)
}
pub fn part<const D: u8>(x: f32, y: f32) -> Value {
    if D == 2 {
        json!({"shape":{"kind":"box","size":[0.5,0.5]},"translation":[x,y],"rotation":0.})
    } else {
        json!({"shape":{"kind":"box","size":[0.5,0.5,0.5]},"translation":[x,y,0.],"rotation":[0.,0.,0.,1.]})
    }
}
fn trial<const D: u8>() -> Result<Value, String> {
    let s = scene::<D>();
    let e = builder::<D>()?.build(s.clone(), 1)?;
    let q = request(e.world());
    let mut samples = vec![];
    let result = record::<D>(&e, &s, &q, "head on", &mut samples)?;
    let h = result.hit.as_ref().ok_or("Missed head-on crossing")?;
    check(
        (h.fraction - 0.375).abs() < 1e-5
            && (h.point_a[0] - 2.).abs() < 1e-5
            && (h.point_b[0] - 2.).abs() < 1e-5
            && h.normal_a[0] > 0.99
            && h.normal_b[0] < -0.99
            && h.pose_a.translation == [1.5, 0., 0.]
            && h.pose_b.translation == [2.5, 0., 0.],
        "Head-on time, moving witnesses or poses incorrect",
    )?;
    let mut reverse = q.clone();
    std::mem::swap(&mut reverse.a, &mut reverse.b);
    let r = record::<D>(&e, &s, &reverse, "swapped paths", &mut samples)?;
    let rh = r.hit.unwrap();
    check(
        (rh.fraction - h.fraction).abs() < 1e-5
            && rh.normal_a == h.normal_b
            && rh.pose_a == h.pose_b,
        "Swapping paths changed physical impact",
    )?;
    let mut crossing = q.clone();
    crossing.a.from.translation = [-2., 0., 0.];
    crossing.a.displacement = [4., 0., 0.];
    crossing.b.from.translation = [0., -2., 0.];
    crossing.b.displacement = [0., 4., 0.];
    let r = record::<D>(&e, &s, &crossing, "perpendicular crossing", &mut samples)?;
    check(
        (r.hit.ok_or("Missed crossing")?.fraction - 0.25).abs() < 1e-5,
        "Crossing time wrong",
    )?;
    let mut unequal = q.clone();
    unequal.a.displacement = [8., 0., 0.];
    unequal.b.displacement = [2., 0., 0.];
    let r = record::<D>(&e, &s, &unequal, "overtaking", &mut samples)?;
    let h = r.hit.unwrap();
    check(
        (h.fraction - 0.5).abs() < 1e-5
            && (h.point_a[0] - 4.5).abs() < 1e-5
            && (h.point_b[0] - 4.5).abs() < 1e-5,
        "Overtaking witnesses used starting frames",
    )?;
    for (label, a, b) in [
        ("equal speed", [4., 0., 0.], [4., 0., 0.]),
        ("separating", [-4., 0., 0.], [4., 0., 0.]),
        ("stationary", [0.; 3], [0.; 3]),
    ] {
        let mut q = q.clone();
        q.a.displacement = a;
        q.b.displacement = b;
        check(
            record::<D>(&e, &s, &q, label, &mut samples)?.hit.is_none(),
            "Clear paths reported impact",
        )?;
    }
    let mut stationary = q.clone();
    stationary.b.displacement = [0.; 3];
    let r = record::<D>(&e, &s, &stationary, "stationary target", &mut samples)?;
    check(
        (r.hit.unwrap().fraction - 0.75).abs() < 1e-5,
        "Stationary specialization differs",
    )?;
    let mut overlap = q.clone();
    overlap.b.from.translation = [0.5, 0., 0.];
    let r = record::<D>(&e, &s, &overlap, "initial penetration", &mut samples)?;
    check(
        r.hit
            .as_ref()
            .is_some_and(|h| h.penetrating && h.fraction == 0.),
        "Initial penetration missed",
    )?;
    for (label, dx, hit) in [
        ("touch into", 4., true),
        ("touch away", -4., false),
        ("touch stationary", 0., true),
    ] {
        let mut t = q.clone();
        t.b.from.translation = [1., 0., 0.];
        t.b.displacement = [0.; 3];
        t.a.displacement = [dx, 0., 0.];
        let r = record::<D>(&e, &s, &t, label, &mut samples)?;
        check(
            r.hit.is_some() == hit
                && r.hit
                    .as_ref()
                    .is_none_or(|h| !h.penetrating && h.fraction == 0.),
            "Touch policy wrong",
        )?;
    }
    let mut t = q.clone();
    t.b.from.translation = [1., 0., 0.];
    t.b.displacement = [0.; 3];
    t.a.displacement = [0., 2., 0.];
    check(
        record::<D>(&e, &s, &t, "touch tangent", &mut samples)?
            .hit
            .is_none(),
        "Tangential touch stuck",
    )?;
    let mut rotated = q.clone();
    rotated.a.from.rotation = [0., 0., 0.38268343, 0.9238795];
    rotated.b.from.rotation = rotated.a.from.rotation;
    let r = record::<D>(&e, &s, &rotated, "explicit orientations", &mut samples)?;
    check(
        r.hit.is_some_and(|h| h.fraction < 0.375),
        "Explicit orientation lost",
    )?;
    let mut compounds = s.clone();
    geometry::compound::<D>(
        &mut compounds,
        sweeps::PUSHER,
        vec![part::<D>(0., -2.), part::<D>(0., 2.)],
    );
    geometry::compound::<D>(
        &mut compounds,
        sweeps::WALL,
        vec![part::<D>(0., 0.), part::<D>(0., 4.)],
    );
    let c = builder::<D>()?.build(compounds.clone(), 1)?;
    check(
        record::<D>(&c, &compounds, &q, "moving compound gaps", &mut samples)?
            .hit
            .is_none(),
        "Compound gaps became solid",
    )?;
    geometry::compound::<D>(
        &mut compounds,
        sweeps::WALL,
        vec![part::<D>(0., 4.), part::<D>(0., 2.)],
    );
    let c = builder::<D>()?.build(compounds.clone(), 1)?;
    let r = record::<D>(&c, &compounds, &q, "compound child impact", &mut samples)?;
    let h = r.hit.unwrap();
    check(
        h.part_a == 1 && h.part_b == 1 && (h.fraction - 0.4375).abs() < 1e-5,
        "Compound child identity/time lost",
    )?;
    for (label, filter) in [
        ("inactive", RelativeMotionFilter::Inactive),
        ("sensor", RelativeMotionFilter::Sensor),
        ("mask", RelativeMotionFilter::CollisionGroups),
        ("exception", RelativeMotionFilter::Exception),
    ] {
        let mut filtered = s.clone();
        if label == "sensor" || label == "mask" {
            let entity = filtered.entities.get_mut(sweeps::PUSHER).unwrap();
            let col = entity
                .components
                .get_mut(if D == 2 {
                    engine_physics2d::COLLIDER2D
                } else {
                    engine_physics::COLLIDER
                })
                .unwrap();
            if label == "sensor" {
                col["sensor"] = json!(true)
            } else if D == 2 {
                col["filter"] = json!(0)
            } else {
                entity.components.insert(
                    engine_physics::COLLISION_GROUPS.into(),
                    json!({"memberships":1,"filter":0}),
                );
            }
        }
        let mut f = builder::<D>()?.build(filtered.clone(), 1)?;
        if label == "inactive" {
            f = f.edited_candidate(|w| w.set_entity_active(sweeps::PUSHER, false))?;
        }
        if label == "exception" {
            f = f.edited_candidate(|w| {
                if D == 2 {
                    engine_physics2d::add_collision_exception(w, &q.a.body, &q.b.body)?;
                } else {
                    engine_physics::add_collision_exception(w, &q.a.body, &q.b.body)?;
                }
                Ok(())
            })?;
        }
        let r = record::<D>(&f, &filtered, &q, label, &mut samples)?;
        check(
            r.filtered == Some(filter) && r.hit.is_none() && r.pair_tests == 0,
            "Pair filter lost",
        )?;
        let mut swap = q.clone();
        std::mem::swap(&mut swap.a, &mut swap.b);
        check(
            query::<D>(f.world(), &swap)?.filtered == r.filtered,
            "Filter is asymmetric",
        )?;
    }
    let mut retained = e.edited_candidate(|w| {
        w.resource_mut::<Retained>().unwrap().observation = Some(result.clone());
        Ok(())
    })?;
    retained.set_player_paused(true)?;
    check(
        record::<D>(&retained, &s, &q, "paused query", &mut samples)?.hit == result.hit,
        "Pause altered explicit paths",
    )?;
    // Preserve the actual result as game-owned checkpoint state, replace both
    // UUIDs, then restore and continue: historical witnesses must never repin.
    for id in [sweeps::WALL, sweeps::PUSHER] {
        retained = retained.edited_candidate(|w| {
            w.apply_entity_batch(EntityBatch {
                despawn: [id.into()].into(),
                ..Default::default()
            })?;
            w.spawn(id, s.entities[id].clone())?;
            let mut fresh = q.clone();
            fresh.a.body = w.entity_lifetime(sweeps::PUSHER).unwrap();
            fresh.b.body = w.entity_lifetime(sweeps::WALL).unwrap();
            check(
                query::<D>(w, &fresh).is_err(),
                "Unreconciled replacement accepted",
            )
        })?;
        check(
            query::<D>(retained.world(), &q).is_err(),
            "Expired query pin followed replacement",
        )?;
        let cp = retained.checkpoint()?;
        let mut restored = builder::<D>()?
            .restore_checkpoint(s.clone(), serde_json::from_value(json!(cp)).unwrap())?;
        check(
            observation(&retained)? == observation(&restored)?
                && restored
                    .world()
                    .resource::<Retained>()
                    .unwrap()
                    .observation
                    .as_ref()
                    == Some(&result),
            "Historical result repinned on restore",
        )?;
        retained.set_player_paused(false)?;
        restored.set_player_paused(false)?;
        for _ in 0..3 {
            retained.advance(1, InputState::default())?;
            restored.advance(1, InputState::default())?;
            check(
                observation(&retained)? == observation(&restored)?,
                "Save continuation differs",
            )?;
        }
        samples
            .push(json!({"label":format!("replaced {id}"),"observation":observation(&restored)?}));
    }
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?]}))
}
