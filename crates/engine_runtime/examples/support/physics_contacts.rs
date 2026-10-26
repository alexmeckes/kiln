//! A two-body fixture shared by native tests and Node-Wasm; no game policy.
use engine_core::contact_observations::{ContactEvent, ContactPhase, inspect_contacts};
use engine_core::messages::SubscriptionId;
use engine_core::{Engine, EngineBuilder, EntityBatch, InputState, Transform};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const FLOOR: &str = "bc010000-0000-4000-8000-000000000001";
const BODY: &str = "bc010000-0000-4000-8000-000000000002";
const SENSOR: &str = "bc010000-0000-4000-8000-000000000003";
#[derive(Clone, Default, Serialize, Deserialize)]
struct Readers {
    ids: Vec<SubscriptionId>,
}
pub fn builder<const D: u8>() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.enable_player_controls("fixture.pause")?;
    b.register_resource("fixture.contact_readers@1", Readers::default(), |_| Ok(()))?;
    if D == 2 {
        b.add_plugin(engine_physics2d::Physics2dPlugin)?;
        b.add_plugin(engine_physics2d::Physics2dContactsPlugin {
            notifications: true,
        })?;
    } else {
        b.add_plugin(engine_physics::PhysicsPlugin)?;
        b.add_plugin(engine_physics::PhysicsContactsPlugin {
            notifications: true,
        })?;
    }
    Ok(b)
}
pub fn scene<const D: u8>() -> Scene {
    let mut entities = serde_json::Map::new();
    for (id, y, kind, sensor) in [
        (FLOOR, 0., "fixed", false),
        (BODY, 0.98, "dynamic", false),
        (SENSOR, 0.98, "fixed", true),
    ] {
        let mut components = serde_json::Map::new();
        components.insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [0., y, 0.],
                scale: if id == FLOOR {
                    [10., 1., if D == 2 { 1. } else { 10. }]
                } else {
                    [1.; 3]
                },
                ..Default::default()
            }),
        );
        components.insert(
            if D == 2 {
                engine_physics2d::RIGID_BODY2D
            } else {
                engine_physics::RIGID_BODY
            }
            .into(),
            if D == 2 {
                json!({"kind":kind})
            } else {
                json!(engine_physics::RigidBody {
                    kind: kind.into(),
                    restitution: 0.,
                    ..Default::default()
                })
            },
        );
        components.insert(
            if D == 2 {
                engine_physics2d::COLLIDER2D
            } else {
                engine_physics::COLLIDER
            }
            .into(),
            json!({"shape":"box","sensor":sensor}),
        );
        entities.insert(id.into(), json!({"label":id,"components":components}));
    }
    serde_json::from_value(json!({"schema_version":1,"id":"bc010000-0000-4000-8000-000000000000","label":"Contact measurements","entities":entities})).unwrap()
}
fn check(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn observe(run: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?}))
}
fn restore<const D: u8>(run: &Engine) -> Result<Engine, String> {
    builder::<D>()?.restore_checkpoint(
        scene::<D>(),
        serde_json::from_str(
            &serde_json::to_string(&run.checkpoint()?).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?,
    )
}
fn record<const D: u8>(run: &Engine, label: &str, samples: &mut Vec<Value>) -> Result<(), String> {
    let original = observe(run)?;
    let restored = restore::<D>(run)?;
    check(
        observe(&restored)? == original && observe(&restore::<D>(&restored)?)? == original,
        "Static contact restore changed state",
    )?;
    samples.push(json!({"label":label,"observation":original}));
    Ok(())
}
fn step<const D: u8>(run: &mut Engine) -> Result<(), String> {
    let mut restored = restore::<D>(run)?;
    run.step(InputState::default())?;
    restored.step(InputState::default())?;
    check(
        observe(run)? == observe(&restored)?,
        "Contact saved continuation differs",
    )
}
fn drain<const D: u8>(run: &mut Engine) -> Result<Vec<ContactEvent<D>>, String> {
    let ids = run.world().resource::<Readers>().unwrap().ids.clone();
    let first = run.world().read_messages::<ContactEvent<D>>(ids[0], 128)?;
    let second = run.world().read_messages::<ContactEvent<D>>(ids[1], 128)?;
    check(
        serde_json::to_value(&first).unwrap() == serde_json::to_value(&second).unwrap(),
        "Independent readers disagree",
    )?;
    if let Some(last) = first.last() {
        let sequence = last.sequence;
        *run =
            run.edited_candidate(|w| w.acknowledge_messages::<ContactEvent<D>>(ids[0], sequence))?;
        check(
            run.world()
                .read_messages::<ContactEvent<D>>(ids[1], 128)?
                .len()
                == second.len(),
            "First reader stole second reader delivery",
        )?;
        *run =
            run.edited_candidate(|w| w.acknowledge_messages::<ContactEvent<D>>(ids[1], sequence))?;
    }
    Ok(first.into_iter().map(|v| v.payload).collect())
}
pub fn trial<const D: u8>() -> Result<Value, String> {
    let mut run = builder::<D>()?.build(scene::<D>(), 41)?;
    run = run.edited_candidate(|w| {
        let ids = vec![
            w.subscribe_messages::<ContactEvent<D>>(None)?,
            w.subscribe_messages::<ContactEvent<D>>(None)?,
        ];
        w.resource_mut::<Readers>().unwrap().ids = ids;
        Ok(())
    })?;
    let mut samples = vec![];
    record::<D>(&run, "empty before first step", &mut samples)?;
    step::<D>(&mut run)?;
    let frame = inspect_contacts::<D>(run.world())?.clone();
    check(
        frame.pairs.len() == 1,
        "Expected one solid pair; sensor must be excluded",
    )?;
    let pair = &frame.pairs[0];
    check(
        pair.first.entity_id == FLOOR && pair.second.entity_id == BODY,
        "Contact UUID ordering",
    )?;
    check(
        pair.total_normal_impulse.is_some_and(|v| v > 0.),
        "Awake support must expose measured impulse",
    )?;
    for p in &pair.points {
        check(
            (p.normal[1] - 1.).abs() < 0.001 && p.normal[0].abs() < 0.001,
            "Floor normal must point upward",
        )?;
        check(
            (p.first_point[1] - 0.5).abs() < 0.001,
            "Floor witness must lie on top face",
        )?;
        let bottom = run.world().get::<Transform>(BODY).unwrap().translation[1] - 0.5;
        check(
            (p.second_point[1] - bottom).abs() < 0.002,
            "Body witness must use completed collider pose",
        )?;
        check(
            (p.separation - (bottom - 0.5)).abs() < 0.002,
            "Separation oracle",
        )?;
    }
    check(
        drain::<D>(&mut run)?.is_empty(),
        "Contact delivered before next boundary",
    )?;
    record::<D>(&run, "begin pending", &mut samples)?;
    run.set_player_paused(true)?;
    step::<D>(&mut run)?;
    check(
        inspect_contacts::<D>(run.world())? == &frame,
        "Pause changed contact sample",
    )?;
    let events = drain::<D>(&mut run)?;
    check(
        events.len() == 1 && events[0].phase == ContactPhase::Begin,
        "Pending begin must deliver while paused",
    )?;
    record::<D>(&run, "paused begin delivery acknowledged", &mut samples)?;
    run.set_player_paused(false)?;
    for _ in 0..6 {
        step::<D>(&mut run)?;
        drain::<D>(&mut run)?;
    }
    record::<D>(&run, "persisted contact", &mut samples)?;
    // Historical geometry survives edits until a real sample, including deletion.
    let old = inspect_contacts::<D>(run.world())?.clone();
    let old_pin = run.world().entity_lifetime(BODY).unwrap();
    run = run.edited_candidate(|w| {
        w.apply_entity_batch(EntityBatch {
            despawn: [BODY.into()].into(),
            ..Default::default()
        })?;
        Ok(())
    })?;
    check(
        inspect_contacts::<D>(run.world())? == &old,
        "Deletion silently resampled contact history",
    )?;
    record::<D>(&run, "destroyed body retains history", &mut samples)?;
    // Replace the same UUID before the next sample: old end and new begin coexist.
    run = run.edited_candidate(|w| w.spawn(BODY, scene::<D>().entities[BODY].clone()))?;
    check(
        run.world().entity_lifetime(BODY).unwrap() != old_pin,
        "Replacement must change incarnation",
    )?;
    step::<D>(&mut run)?;
    drain::<D>(&mut run)?;
    record::<D>(&run, "replacement end and begin pending", &mut samples)?;
    step::<D>(&mut run)?;
    let events = drain::<D>(&mut run)?;
    check(
        events.len() == 2
            && events[0].phase == ContactPhase::End
            && events[0].second == old_pin
            && events[1].phase == ContactPhase::Begin
            && events[1].second != old_pin,
        "Replacement must end old lifetime and begin new lifetime",
    )?;
    // Teleport away, keeping the last contact frame across the zero-time edit.
    let old = inspect_contacts::<D>(run.world())?.clone();
    run = run.edited_candidate(|w| {
        w.get_mut::<Transform>(BODY).unwrap().translation[0] = 20.;
        Ok(())
    })?;
    check(
        inspect_contacts::<D>(run.world())? == &old,
        "Teleport resampled history",
    )?;
    record::<D>(&run, "teleported pending separation", &mut samples)?;
    step::<D>(&mut run)?;
    drain::<D>(&mut run)?;
    check(
        inspect_contacts::<D>(run.world())?.pairs.is_empty(),
        "Separated pair retained",
    )?;
    record::<D>(&run, "end pending", &mut samples)?;
    step::<D>(&mut run)?;
    let events = drain::<D>(&mut run)?;
    check(
        events.len() == 1
            && events[0].phase == ContactPhase::End
            && events[0].contact_sequence < events[0].sample_sequence,
        "End must carry historical measurement",
    )?;
    record::<D>(&run, "end delivered", &mut samples)?;
    Ok(json!({"dimension":D,"samples":samples}))
}
fn frame_builder<const D: u8>() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    if D == 2 {
        b.add_plugin(engine_physics2d::Physics2dPlugin)?;
        b.add_plugin(engine_physics2d::Physics2dContactsPlugin::default())?;
    } else {
        b.add_plugin(engine_physics::PhysicsPlugin)?;
        b.add_plugin(engine_physics::PhysicsContactsPlugin::default())?;
    }
    Ok(b)
}
fn geometry_and_sleep<const D: u8>() -> Result<Value, String> {
    let mut samples = vec![];
    for mode in ["reversed_uuid", "compound_offset", "sleeping"] {
        let mut source = scene::<D>();
        source.entities.remove(SENSOR);
        if mode == "reversed_uuid" {
            let a = source.entities.remove(FLOOR).unwrap();
            let b = source.entities.remove(BODY).unwrap();
            source.entities.insert(FLOOR.into(), b);
            source.entities.insert(BODY.into(), a);
        }
        if mode == "compound_offset" {
            let floor = &mut source.entities.get_mut(FLOOR).unwrap().components;
            floor.insert(
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: [0., -1., 0.],
                    ..Default::default()
                }),
            );
            if D == 2 {
                floor.insert(
                    engine_physics2d::COLLIDER2D.into(),
                    json!({"shape":"compound","parts":[
                        {"shape":{"kind":"box","size":[2,1]},"translation":[-1,1]},
                        {"shape":{"kind":"box","size":[2,1]},"translation":[1,1]}
                    ]}),
                );
            } else {
                floor.insert(
                    engine_physics::COLLIDER.into(),
                    json!({"shape":"compound","sensor":false}),
                );
                floor.insert(engine_physics::COMPOUND_COLLIDER.into(),json!({"parts":[
                    {"shape":{"kind":"box","size":[2,1,2]},"translation":[-1,1,0],"rotation":[0,0,0,1]},
                    {"shape":{"kind":"box","size":[2,1,2]},"translation":[1,1,0],"rotation":[0,0,0,1]}
                ]}));
            }
            source
                .entities
                .get_mut(BODY)
                .unwrap()
                .components
                .get_mut("engine.transform3d@1")
                .unwrap()["scale"] = json!([3, 1, 1]);
        }
        let mut run = frame_builder::<D>()?.build(source.clone(), 43)?;
        run.advance(
            if mode == "sleeping" { 600 } else { 1 },
            InputState::default(),
        )?;
        let frame = inspect_contacts::<D>(run.world())?;
        check(frame.pairs.len() == 1, "Geometry case must retain contact")?;
        let pair = &frame.pairs[0];
        for point in &pair.points {
            let (normal, floor) = if mode == "reversed_uuid" {
                (-1., point.second_point)
            } else {
                (1., point.first_point)
            };
            check(
                (point.normal[1] - normal).abs() < 0.002 && (floor[1] - 0.5).abs() < 0.002,
                "Reversed or compound normal/witness oracle",
            )?;
        }
        if mode == "sleeping" {
            check(
                pair.total_normal_impulse.is_none()
                    && pair.points.iter().all(|p| p.normal_impulse.is_none()),
                "Sleeping cached impulse reported as current",
            )?;
        } else {
            check(
                pair.total_normal_impulse.is_some_and(|v| v > 0.),
                "Actual solver manifold impulse missing",
            )?;
        }
        if mode == "compound_offset" && D == 3 {
            check(
                pair.points.iter().all(|p| p.first_subshape.is_none()),
                "Merged solver cluster must not invent point subshape provenance",
            )?;
        }
        let before = observe(&run)?;
        let mut restored = frame_builder::<D>()?.restore_checkpoint(
            source.clone(),
            serde_json::from_value(serde_json::to_value(run.checkpoint()?).unwrap()).unwrap(),
        )?;
        check(
            observe(&restored)? == before,
            "Geometry/sleep static restoration changed state",
        )?;
        for _ in 0..4 {
            run.step(InputState::default())?;
            restored.step(InputState::default())?;
            check(
                observe(&run)? == observe(&restored)?,
                "Geometry/sleep continuation mismatch",
            )?;
        }
        samples.push(json!({"case":mode,"observation":before,"continuation":observe(&run)?}));
    }
    Ok(json!({"dimension":D,"samples":samples}))
}
pub fn run() -> Result<Value, String> {
    Ok(
        json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?],"geometry":[geometry_and_sleep::<2>()?,geometry_and_sleep::<3>()?],"assertions":["independent floor normal and completed-pose witnesses","sensor exclusion","next-boundary independent acknowledged readers","pause freezes sampling but delivers pending notices","same UUID incarnation replacement","zero-time teleport/destruction history","twice JSON static restore and full next-step solver continuation"]}),
    )
}
