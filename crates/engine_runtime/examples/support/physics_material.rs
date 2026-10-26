//! Two-body material fixture: fixed floor and sliding/bouncing box, no game.
use engine_core::body_controls::BodyMotion;
use engine_core::body_motion_settings::BodyMotionSettings;
use engine_core::physics_material::{
    MaterialCombineRule as Rule, PhysicsMaterial, PhysicsMaterialSample,
};
use engine_core::{Engine, EngineBuilder, InputState, Transform};
use engine_model::Scene;
use serde_json::{Value, json};
pub const BOX: &str = "ba020000-0000-4000-8000-000000000001";
pub const FLOOR: &str = "ba020000-0000-4000-8000-000000000002";
pub fn builder<const D: u8>() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.enable_player_controls("fixture.pause")?;
    builder.add_plugin(engine_core::activation::ActivationPlugin)?;
    if D == 2 {
        builder.add_plugin(engine_physics2d::Physics2dPlugin)?;
    } else {
        builder.add_plugin(engine_physics::PhysicsPlugin)?;
    }
    Ok(builder)
}
pub fn name<const D: u8>() -> &'static str {
    if D == 2 {
        engine_physics2d::PHYSICS_MATERIAL
    } else {
        engine_physics::PHYSICS_MATERIAL
    }
}
pub fn state_name<const D: u8>() -> &'static str {
    if D == 2 {
        "engine.physics2d.state@1"
    } else {
        "engine.physics.state@1"
    }
}
pub fn scene<const D: u8>() -> Scene {
    let mut entities = serde_json::Map::new();
    for (id, kind, y, scale) in [
        (BOX, "dynamic", 0.5, [1.; 3]),
        (FLOOR, "fixed", -0.5, [20., 1., 20.]),
    ] {
        let body = if D == 2 {
            json!(engine_physics2d::RigidBody2d {
                kind: if kind == "fixed" {
                    engine_physics2d::BodyKind2d::Fixed
                } else {
                    engine_physics2d::BodyKind2d::Dynamic
                },
                ..Default::default()
            })
        } else {
            json!(engine_physics::RigidBody {
                kind: kind.into(),
                restitution: 0.,
                ..Default::default()
            })
        };
        entities.insert(id.into(),json!({"label":id,"components":{
            "engine.transform3d@1": Transform { translation:[0.,y,0.], scale, ..Default::default() },
            (if D==2 { engine_physics2d::RIGID_BODY2D } else { engine_physics::RIGID_BODY }):body,
            (if D==2 { engine_physics2d::COLLIDER2D } else { engine_physics::COLLIDER }):{"shape":"box","sensor":false}
        }}));
    }
    let mut scene: Scene = serde_json::from_value(json!({"schema_version":1,"id":"ba020000-0000-4000-8000-000000000000","label":"Physics materials","entities":entities})).unwrap();
    scene.entities.get_mut(BOX).unwrap().components.insert(
        (if D == 2 {
            engine_physics2d::BODY_MOTION_SETTINGS
        } else {
            engine_physics::BODY_MOTION_SETTINGS
        })
        .into(),
        json!(BodyMotionSettings::<D> {
            lock_rotation: if D == 2 {
                [false, false, true]
            } else {
                [true; 3]
            },
            ..Default::default()
        }),
    );
    scene
}
pub fn material<const D: u8>(friction: f32, restitution: f32, rule: Rule) -> PhysicsMaterial<D> {
    PhysicsMaterial {
        friction: Some(friction),
        restitution: Some(restitution),
        friction_combine: rule,
        restitution_combine: rule,
    }
}
pub fn sample<const D: u8>(engine: &Engine, id: &str) -> Result<PhysicsMaterialSample, String> {
    if D == 2 {
        engine_physics2d::physics_material(engine.world(), id)
    } else {
        engine_physics::physics_material(engine.world(), id)
    }
}
pub fn motion<const D: u8>(engine: &Engine) -> Result<BodyMotion, String> {
    if D == 2 {
        engine_physics2d::body_motion(engine.world(), BOX)
    } else {
        engine_physics::body_motion(engine.world(), BOX)
    }
}
fn check(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn observe(engine: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":engine.snapshot()?,"checkpoint":engine.checkpoint()?}))
}
fn restore<const D: u8>(engine: &Engine, source: &Scene) -> Result<Engine, String> {
    builder::<D>()?.restore_checkpoint(
        source.clone(),
        serde_json::from_value(serde_json::to_value(engine.checkpoint()?).unwrap()).unwrap(),
    )
}
fn record<const D: u8>(
    engine: &Engine,
    source: &Scene,
    label: &str,
    samples: &mut Vec<Value>,
) -> Result<(), String> {
    let observation = observe(engine)?;
    let restored = restore::<D>(engine, source)?;
    check(
        observe(&restored)? == observation
            && observe(&restore::<D>(&restored, source)?)? == observation,
        "Static material restore changed state",
    )?;
    samples.push(json!({"label":label,"observation":observation}));
    Ok(())
}
pub fn advance<const D: u8>(
    engine: &mut Engine,
    source: &Scene,
    ticks: usize,
) -> Result<(), String> {
    let mut resumed = restore::<D>(engine, source)?;
    for _ in 0..ticks {
        engine.step(InputState::default())?;
        resumed.step(InputState::default())?;
    }
    check(
        observe(engine)? == observe(&resumed)?,
        "Saved material continuation differs",
    )
}
pub fn legacy<const D: u8>(
    world: &mut engine_core::EngineWorld,
    id: &str,
    friction: f32,
    restitution: f32,
) -> Result<(), String> {
    if D == 2 {
        let mut c = world
            .get::<engine_physics2d::Collider2d>(id)
            .unwrap()
            .clone();
        c.friction = friction;
        c.restitution = restitution;
        world.insert(id, c)
    } else {
        let mut c = world.get::<engine_physics::RigidBody>(id).unwrap().clone();
        c.friction = friction;
        c.restitution = restitution;
        world.insert(id, c)
    }
}
fn velocity<const D: u8>(
    world: &mut engine_core::EngineWorld,
    value: [f32; 3],
) -> Result<(), String> {
    if D == 2 {
        let mut body = world
            .get::<engine_physics2d::RigidBody2d>(BOX)
            .unwrap()
            .clone();
        body.velocity = [value[0], value[1]];
        world.insert(BOX, body)
    } else {
        let mut body = world.get::<engine_physics::RigidBody>(BOX).unwrap().clone();
        body.velocity = value;
        world.insert(BOX, body)
    }
}
fn handles<const D: u8>(engine: &Engine) -> Result<Value, String> {
    let cp = engine.checkpoint()?;
    let links = &cp.resources[state_name::<D>()]["links"];
    Ok(json!([
        links[BOX]["body"],
        links[BOX]["collider"],
        links[FLOOR]["body"],
        links[FLOOR]["collider"]
    ]))
}
fn trial<const D: u8>() -> Result<Value, String> {
    let mut samples = vec![];
    let mut slide = vec![];
    let mut bounce = vec![];
    // Both actual contact responses and conflicting precedence are exercised.
    for rule in [Rule::Average, Rule::Min, Rule::Multiply, Rule::Max] {
        let mut source = scene::<D>();
        source.entities.get_mut(BOX).unwrap().components.insert(
            name::<D>().into(),
            json!(material::<D>(0.2, 0.2, Rule::Average)),
        );
        source
            .entities
            .get_mut(FLOOR)
            .unwrap()
            .components
            .insert(name::<D>().into(), json!(material::<D>(0.8, 0.8, rule)));
        let mut engine = builder::<D>()?.build(source.clone(), 7)?;
        engine = engine.edited_candidate(|world| velocity::<D>(world, [4., 0., 0.]))?;
        advance::<D>(&mut engine, &source, 60)?;
        slide.push(motion::<D>(&engine)?.linear[0]);
        record::<D>(&engine, &source, &format!("sliding {rule:?}"), &mut samples)?;
        let mut engine = builder::<D>()?.build(source.clone(), 7)?;
        engine = engine.edited_candidate(|world| {
            let mut transform = world.get::<Transform>(BOX).unwrap().clone();
            transform.translation[1] = 2.;
            world.insert(BOX, transform)?;
            velocity::<D>(world, [0., -3., 0.])
        })?;
        let mut peak = 0f32;
        for _ in 0..80 {
            engine.step(InputState::default())?;
            peak = peak.max(motion::<D>(&engine)?.linear[1]);
        }
        bounce.push(peak);
        record::<D>(
            &engine,
            &source,
            &format!("bouncing {rule:?}"),
            &mut samples,
        )?;
        advance::<D>(&mut engine, &source, 8)?;
        record::<D>(
            &engine,
            &source,
            &format!("bounce continuation {rule:?}"),
            &mut samples,
        )?;
    }
    check(
        slide[2] > slide[1] + 0.1 && slide[1] > slide[0] + 0.5 && slide[0] >= slide[3] - 0.05,
        "Sliding response did not follow multiply < min < average < max friction",
    )?;
    check(
        bounce[3] > bounce[0] + 0.5 && bounce[0] > bounce[1] + 0.5 && bounce[1] > bounce[2] + 0.05,
        "Bounce response did not follow rule precedence",
    )?;
    let source = scene::<D>();
    let mut engine = builder::<D>()?.build(source.clone(), 7)?;
    record::<D>(&engine, &source, "legacy defaults", &mut samples)?;
    advance::<D>(&mut engine, &source, 240)?;
    check(motion::<D>(&engine)?.sleeping, "Resting body did not sleep")?;
    let before = engine.checkpoint()?.resources[state_name::<D>()]["world"].clone();
    let original_handles = handles::<D>(&engine)?;
    engine = engine.edited_candidate(|w| w.insert(FLOOR, PhysicsMaterial::<D>::default()))?;
    check(
        before == engine.checkpoint()?.resources[state_name::<D>()]["world"],
        "Default component changed solver bytes",
    )?;
    record::<D>(&engine, &source, "default preserves sleep", &mut samples)?;
    engine = engine.edited_candidate(|w| w.insert(FLOOR, material::<D>(0., 0., Rule::Min)))?;
    check(
        handles::<D>(&engine)? == original_handles,
        "Material edit reallocated colliders",
    )?;
    record::<D>(&engine, &source, "changed sleeping floor", &mut samples)?;
    advance::<D>(&mut engine, &source, 1)?;
    check(
        !motion::<D>(&engine)?.sleeping,
        "Changed fixed floor did not wake resting contact partner",
    )?;
    engine = engine.edited_candidate(|w| velocity::<D>(w, [4., 0., 0.]))?;
    advance::<D>(&mut engine, &source, 30)?;
    check(
        motion::<D>(&engine)?.linear[0] > 3.9,
        "Cached contact retained old friction",
    )?;
    record::<D>(&engine, &source, "ice after resting contact", &mut samples)?;
    engine = engine.edited_candidate(|w| legacy::<D>(w, FLOOR, 1., 0.8))?;
    check(
        sample::<D>(&engine, FLOOR)?.friction == 0.,
        "Override failed to mask legacy edit",
    )?;
    record::<D>(&engine, &source, "masked legacy edit", &mut samples)?;
    engine = engine.edited_candidate(|w| {
        w.remove_component::<PhysicsMaterial<D>>(FLOOR)?;
        Ok(())
    })?;
    check(
        sample::<D>(&engine, FLOOR)?.friction == 1.
            && sample::<D>(&engine, FLOOR)?.restitution == 0.8,
        "Removal failed to restore legacy values",
    )?;
    check(
        handles::<D>(&engine)? == original_handles,
        "Legacy edit or removal reallocated colliders",
    )?;
    advance::<D>(&mut engine, &source, 10)?;
    record::<D>(&engine, &source, "removed override", &mut samples)?;
    // Mixed rules: Max wins regardless of which endpoint supplies it.
    engine = engine.edited_candidate(|w| {
        w.insert(BOX, material::<D>(0.2, 0.2, Rule::Max))?;
        w.insert(FLOOR, material::<D>(0.8, 0.8, Rule::Min))
    })?;
    advance::<D>(&mut engine, &source, 1)?;
    record::<D>(&engine, &source, "conflicting max and min", &mut samples)?;
    engine.set_player_paused(true)?;
    advance::<D>(&mut engine, &source, 1)?;
    record::<D>(&engine, &source, "paused materials", &mut samples)?;
    engine = engine.edited_candidate(|world| {
        world.set_entity_active(FLOOR, false)?;
        world.insert(FLOOR, material::<D>(0.3, 0.4, Rule::Multiply))
    })?;
    check(
        !sample::<D>(&engine, FLOOR)?.enabled,
        "Inactive material reported enabled",
    )?;
    record::<D>(&engine, &source, "inactive edit", &mut samples)?;
    engine = engine.edited_candidate(|world| {
        world.set_entity_active(FLOOR, true)?;
        let mut transform = world.get::<Transform>(FLOOR).unwrap().clone();
        transform.scale[0] = 30.;
        world.insert(FLOOR, transform)
    })?;
    engine.set_player_paused(false)?;
    advance::<D>(&mut engine, &source, 1)?;
    check(
        sample::<D>(&engine, FLOOR)?.friction == 0.3,
        "Geometry rebuild lost material",
    )?;
    record::<D>(
        &engine,
        &source,
        "reactivated rebuilt material",
        &mut samples,
    )?;
    let old = sample::<D>(&engine, FLOOR)?.target;
    engine = engine.edited_candidate(|world| {
        world.apply_entity_batch(engine_core::EntityBatch {
            despawn: [FLOOR.into()].into(),
            ..Default::default()
        })?;
        world.spawn(FLOOR, source.entities[FLOOR].clone())
    })?;
    let fresh = sample::<D>(&engine, FLOOR)?;
    check(
        fresh.target != old && fresh.friction == 0.6 && fresh.friction_combine == Rule::Average,
        "Replacement inherited material",
    )?;
    advance::<D>(&mut engine, &source, 1)?;
    record::<D>(&engine, &source, "replacement defaults", &mut samples)?;
    Ok(
        json!({"dimension":D,"sliding_velocities":slide,"bounce_peak_velocities":bounce,"samples":samples}),
    )
}
pub fn run() -> Result<Value, String> {
    Ok(json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?]}))
}
