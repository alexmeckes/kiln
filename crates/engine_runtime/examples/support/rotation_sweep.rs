//! Two paths in the existing physical-query fixture; no game rules or devices.
#![allow(dead_code)]
#[path = "recovery_test.rs"]
pub mod geometry;
use engine_core::{
    Engine, EngineBuilder, EngineWorld, EntityBatch, InputState, kinematic_commands::KinematicPose,
    relative_motion::RelativeMotionFilter, rotation_sweep::*,
};
use engine_model::Scene;
pub use geometry::sweeps;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Retained {
    pub observation: Option<RotationSweepResult>,
}
pub fn builder<const D: u8>() -> Result<EngineBuilder, String> {
    let mut b = sweeps::builder::<D>()?;
    b.register_resource("fixture.rotation_sweep@1", Retained::default(), |r| {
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
    geometry::transform(&mut s, sweeps::WALL, [1.5, 1.5, 0.], [0.1, 0.1, 0.1]);
    geometry::compound::<D>(
        &mut s,
        sweeps::PUSHER,
        vec![box_part::<D>([3., 0.1, 0.1], [1.5, 0., 0.])],
    );
    s
}
pub fn box_part<const D: u8>(size: [f32; 3], translation: [f32; 3]) -> Value {
    if D == 2 {
        json!({"shape":{"kind":"box","size":[size[0],size[1]]},"translation":[translation[0],translation[1]],"rotation":0.})
    } else {
        json!({"shape":{"kind":"box","size":size},"translation":translation,"rotation":[0.,0.,0.,1.]})
    }
}
pub fn request(w: &EngineWorld) -> RotationSweep {
    let path = |id, angle| {
        let t = w.get::<engine_core::Transform>(id).unwrap();
        RotatingBodyPath {
            body: w.entity_lifetime(id).unwrap(),
            from: KinematicPose {
                translation: t.translation,
                rotation: t.rotation,
            },
            displacement: [0.; 3],
            pivot: [0.; 3],
            axis: [0., 0., 1.],
            angle,
        }
    };
    RotationSweep {
        initial_contact: InitialContact::Stop,
        a: path(sweeps::PUSHER, std::f32::consts::FRAC_PI_2),
        b: path(sweeps::WALL, 0.),
        max_pair_tests: MAX_ROTATION_PAIR_TESTS,
        max_samples: 4096,
    }
}
pub fn query<const D: u8>(
    w: &EngineWorld,
    q: &RotationSweep,
) -> Result<RotationSweepResult, String> {
    if D == 2 {
        engine_physics2d::test_rotation_sweep(w, q)
    } else {
        engine_physics::test_rotation_sweep(w, q)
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
    q: &RotationSweep,
    label: &str,
    samples: &mut Vec<Value>,
) -> Result<RotationSweepResult, String> {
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
fn trial<const D: u8>() -> Result<Value, String> {
    let s = scene::<D>();
    let e = builder::<D>()?.build(s.clone(), 1)?;
    let q = request(e.world());
    let mut samples = vec![];
    let result = record::<D>(&e, &s, &q, "door crosses thin post", &mut samples)?;
    let hit = result.hit.as_ref().ok_or("Rotating door missed post")?;
    check(
        hit.fraction > 0.44 && hit.fraction < 0.5 && !hit.penetrating,
        "Door impact time incorrect",
    )?;
    check(
        (0..3).all(|i| (hit.point_a[i] - hit.point_b[i]).abs() < 0.001),
        "Door witnesses do not meet",
    )?;
    for t in [0., 1.] {
        let mut endpoint = q.clone();
        endpoint.a.from = q.a.pose_at(t);
        endpoint.a.angle = 0.;
        check(
            record::<D>(
                &e,
                &s,
                &endpoint,
                &format!("clear endpoint {t}"),
                &mut samples,
            )?
            .hit
            .is_none(),
            "Fixture endpoint was not clear",
        )?;
    }
    let mut swap = q.clone();
    std::mem::swap(&mut swap.a, &mut swap.b);
    let h = record::<D>(&e, &s, &swap, "swapped rotating bodies", &mut samples)?
        .hit
        .ok_or("Swapped door missed")?;
    check(
        (h.fraction - hit.fraction).abs() < 0.001,
        "Swapping changed TOI",
    )?;
    let mut full = q.clone();
    full.a.angle = std::f32::consts::TAU;
    let h = record::<D>(&e, &s, &full, "full turn identical endpoints", &mut samples)?
        .hit
        .ok_or("Full revolution missed intermediate crossing")?;
    check(
        (h.fraction * 4. - hit.fraction).abs() < 0.001,
        "Full turn followed shortest quaternion arc",
    )?;
    let mut reverse = q.clone();
    reverse.a.angle = -q.a.angle;
    reverse.b.from.translation[1] *= -1.;
    let h = record::<D>(&e, &s, &reverse, "negative rotation", &mut samples)?
        .hit
        .ok_or("Negative rotation missed")?;
    check(
        (h.fraction - hit.fraction).abs() < 0.001,
        "Negative rotation time wrong",
    )?;
    let mut both = q.clone();
    both.b.angle = -q.a.angle;
    check(
        record::<D>(&e, &s, &both, "both rotate", &mut samples)?
            .hit
            .is_some(),
        "Both-rotating query missed",
    )?;
    let mut moving = q.clone();
    moving.a.displacement = [2., 3., 0.];
    moving.b.displacement = moving.a.displacement;
    let h = record::<D>(&e, &s, &moving, "translation plus rotation", &mut samples)?
        .hit
        .ok_or("Translated rotation missed")?;
    check(
        (h.fraction - hit.fraction).abs() < 0.001
            && (0..3).all(|i| {
                (h.point_a[i] - hit.point_a[i] - moving.a.displacement[i] * h.fraction).abs()
                    < 0.005
            }),
        "Moving witnesses lost shared translation",
    )?;
    let mut approaching = q.clone();
    approaching.a.displacement = [0., 0.5, 0.];
    approaching.b.displacement = [0.2, 0., 0.];
    let h = record::<D>(
        &e,
        &s,
        &approaching,
        "unequal translation plus rotation",
        &mut samples,
    )?
    .hit
    .ok_or("Translating door missed moving target")?;
    check(
        h.fraction < hit.fraction - 0.01,
        "Unequal translation failed to change impact time",
    )?;
    let mut pivot_scene = s.clone();
    geometry::transform(&mut pivot_scene, sweeps::PUSHER, [1.5, 0., 0.], [1.; 3]);
    geometry::compound::<D>(
        &mut pivot_scene,
        sweeps::PUSHER,
        vec![box_part::<D>([3., 0.1, 0.1], [0.; 3])],
    );
    let p = builder::<D>()?.build(pivot_scene.clone(), 1)?;
    let mut pivot = request(p.world());
    pivot.a.pivot = [-1.5, 0., 0.];
    let h = record::<D>(
        &p,
        &pivot_scene,
        &pivot,
        "off-center body pivot",
        &mut samples,
    )?
    .hit
    .ok_or("Off-center hinge missed")?;
    check(
        (h.fraction - hit.fraction).abs() < 0.001 && h.pose_a.translation[1] > 0.9,
        "Pivot rotated about body origin",
    )?;
    let mut gaps = s.clone();
    geometry::compound::<D>(
        &mut gaps,
        sweeps::PUSHER,
        vec![
            box_part::<D>([0.3; 3], [1., 0., 0.]),
            box_part::<D>([0.3; 3], [3., 0., 0.]),
        ],
    );
    let g = builder::<D>()?.build(gaps.clone(), 1)?;
    let mut gap = request(g.world());
    gap.a.angle = std::f32::consts::TAU;
    check(
        record::<D>(
            &g,
            &gaps,
            &gap,
            "rotating compound radial gap",
            &mut samples,
        )?
        .hit
        .is_none(),
        "Compound gap became solid",
    )?;
    gap.b.from.translation = [2.1, 2.1, 0.];
    let h = record::<D>(&g, &gaps, &gap, "rotating compound child hit", &mut samples)?
        .hit
        .ok_or("Outer rotating child missed")?;
    check(h.part_a == 1, "Compound child identity lost")?;
    let mut depth = q.clone();
    if D == 3 {
        depth.a.axis = [0., 1., 0.];
        depth.b.from.translation = [1.5, 0., -1.5];
    }
    check(
        record::<D>(&e, &s, &depth, "dimensional rotation axis", &mut samples)?
            .hit
            .is_some(),
        "World rotation axis lost",
    )?;
    let mut initial = q.clone();
    initial.b.from.translation = [1.5, 0., 0.];
    let h = record::<D>(&e, &s, &initial, "initial overlap", &mut samples)?
        .hit
        .ok_or("Initial overlap missed")?;
    check(
        h.fraction == 0. && h.penetrating,
        "Overlap did not stop at zero",
    )?;
    initial.b.from.translation = [1.5, 0.1, 0.];
    check(
        record::<D>(&e, &s, &initial, "initial touching", &mut samples)?
            .hit
            .is_some_and(|h| h.fraction == 0.),
        "Touch did not stop",
    )?;
    let mut zero = q.clone();
    zero.a.angle = 0.;
    check(
        record::<D>(&e, &s, &zero, "zero motion", &mut samples)?
            .hit
            .is_none(),
        "Static separated pair hit",
    )?;
    for (label, filter) in [
        ("inactive", RelativeMotionFilter::Inactive),
        ("sensor", RelativeMotionFilter::Sensor),
        ("mask", RelativeMotionFilter::CollisionGroups),
        ("exception", RelativeMotionFilter::Exception),
    ] {
        let mut fs = s.clone();
        if label == "sensor" || label == "mask" {
            let entity = fs.entities.get_mut(sweeps::WALL).unwrap();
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
        let mut f = builder::<D>()?.build(fs.clone(), 1)?;
        if label == "inactive" {
            f = f.edited_candidate(|w| w.set_entity_active(sweeps::WALL, false))?;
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
        let r = record::<D>(&f, &fs, &q, label, &mut samples)?;
        check(
            r.filtered == Some(filter) && r.samples == 0,
            "Filter ignored",
        )?;
        check(
            query::<D>(f.world(), &swap)?.filtered == r.filtered,
            "Asymmetric filter",
        )?;
    }
    let mut saved = e.edited_candidate(|w| {
        w.resource_mut::<Retained>().unwrap().observation = Some(result.clone());
        Ok(())
    })?;
    saved.set_player_paused(true)?;
    check(
        record::<D>(&saved, &s, &q, "paused query", &mut samples)?.hit == result.hit,
        "Pause changed explicit sweep",
    )?;
    for id in [sweeps::WALL, sweeps::PUSHER] {
        saved = saved.edited_candidate(|w| {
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
                "Unreconciled replacement queried",
            )
        })?;
        check(
            query::<D>(saved.world(), &q).is_err(),
            "Expired pin followed replacement",
        )?;
        let mut restored = builder::<D>()?.restore_checkpoint(
            s.clone(),
            serde_json::from_value(json!(saved.checkpoint()?)).unwrap(),
        )?;
        check(
            observation(&restored)? == observation(&saved)?
                && restored
                    .world()
                    .resource::<Retained>()
                    .unwrap()
                    .observation
                    .as_ref()
                    == Some(&result),
            "Saved rotating hit repinned",
        )?;
        saved.set_player_paused(false)?;
        restored.set_player_paused(false)?;
        for _ in 0..3 {
            saved.advance(1, InputState::default())?;
            restored.advance(1, InputState::default())?;
            check(
                observation(&saved)? == observation(&restored)?,
                "Rotation save continuation differs",
            )?;
        }
        samples.push(json!({"label":format!("replaced {id}"),"observation":observation(&saved)?}));
    }
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?]}))
}
