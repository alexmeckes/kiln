//! Small pair-filter contract fixture. No game, device or presentation dependency.
use engine_core::collision_exceptions::{collision_exceptions, remove_collision_exception};
use engine_core::deferred_commands::EntityLifetime;
use engine_core::{Engine, EngineBuilder, EngineWorld, EntityBatch, InputState, Transform};
use engine_model::Scene;
use serde_json::{Value, json};
pub const A: &str = "ce010000-0000-4000-8000-000000000001";
pub const B: &str = "ce010000-0000-4000-8000-000000000002";
pub const C: &str = "ce010000-0000-4000-8000-000000000003";
pub fn builder<const D: u8>() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.enable_player_controls("fixture.pause")?;
    if D == 2 {
        b.add_plugin(engine_physics2d::Physics2dPlugin)?;
    } else {
        b.add_plugin(engine_physics::PhysicsPlugin)?;
    }
    Ok(b)
}
pub fn body_name<const D: u8>() -> &'static str {
    if D == 2 {
        engine_physics2d::RIGID_BODY2D
    } else {
        engine_physics::RIGID_BODY
    }
}
pub fn state_name<const D: u8>() -> &'static str {
    if D == 2 {
        engine_physics2d::PHYSICS2D_STATE
    } else {
        engine_physics::PHYSICS_STATE
    }
}
pub fn scene<const D: u8>(sensor: bool, character: bool, top_down: bool) -> Scene {
    let mut entities = serde_json::Map::new();
    for (id, x) in [(A, -2.), (B, 0.), (C, 3.)] {
        let body = if D == 2 {
            json!(engine_physics2d::RigidBody2d {
                kind: if id == A && !character && !top_down {
                    engine_physics2d::BodyKind2d::Dynamic
                } else {
                    engine_physics2d::BodyKind2d::Kinematic
                },
                gravity_scale: 0.,
                lock_rotation: character || top_down,
                velocity: if id == A && !sensor && !character && !top_down {
                    [600., 0.]
                } else {
                    [0.; 2]
                },
                ..Default::default()
            })
        } else {
            json!(engine_physics::RigidBody {
                kind: if id == A && !character {
                    "dynamic"
                } else {
                    "kinematic"
                }
                .into(),
                gravity_scale: 0.,
                friction: 0.,
                restitution: 0.,
                velocity: if id == A && !sensor && !character {
                    [600., 0., 0.]
                } else {
                    [0.; 3]
                },
                ..Default::default()
            })
        };
        let transform = Transform {
            translation: [
                if sensor && id == A {
                    0.
                } else if character || top_down {
                    if id == A { -1. } else { x }
                } else {
                    x
                },
                0.,
                0.,
            ],
            scale: if id != A {
                [0.1, 10., 10.]
            } else if character {
                [0.4, 1., 0.4]
            } else if top_down {
                [0.4, 0.4, 1.]
            } else {
                [0.2; 3]
            },
            ..Default::default()
        };
        let mut components = serde_json::Map::from_iter([
            ("engine.transform3d@1".into(), json!(transform)),
            (body_name::<D>().into(), body),
            (
                (if D == 2 {
                    engine_physics2d::COLLIDER2D
                } else {
                    engine_physics::COLLIDER
                })
                .into(),
                json!({"shape":if id==A && character {"capsule"}else if id==A && top_down {"circle"}else{"box"},"sensor":sensor && id==B}),
            ),
        ]);
        if id == A && character {
            if D == 2 {
                components.insert(
                    engine_physics2d::CHARACTER_CONTROLLER2D.into(),
                    json!({"gravity":0.01,"max_speed":100.,"step_height":0.,"ground_snap":0.}),
                );
                components.insert(
                    engine_physics2d::CHARACTER_MOTOR2D.into(),
                    json!({"desired_velocity":100.}),
                );
            } else {
                components.insert(
                    engine_physics::CHARACTER_CONTROLLER.into(),
                    json!({"gravity":0.01,"max_speed":100.,"step_height":0.,"ground_snap":0.}),
                );
                components.insert(
                    engine_physics::CHARACTER_MOTOR.into(),
                    json!({"desired_velocity":[100.,0.]}),
                );
            }
        }
        if id == A && top_down {
            components.insert(
                engine_physics2d::TOP_DOWN_CONTROLLER2D.into(),
                json!({"max_speed":100.}),
            );
            components.insert(
                engine_physics2d::TOP_DOWN_MOTOR2D.into(),
                json!({"desired_velocity":[100.,0.]}),
            );
        }
        entities.insert(id.into(), json!({"label":id,"components":components}));
    }
    serde_json::from_value(json!({"schema_version":1,"id":"ce010000-0000-4000-8000-000000000000","label":"Collision exception fixture","entities":entities})).unwrap()
}
pub fn add<const D: u8>(
    w: &mut EngineWorld,
    a: &EntityLifetime,
    b: &EntityLifetime,
) -> Result<bool, String> {
    if D == 2 {
        engine_physics2d::add_collision_exception(w, a, b)
    } else {
        engine_physics::add_collision_exception(w, a, b)
    }
}
fn set_pair<const D: u8>(e: &mut Engine, enabled: bool) -> Result<(), String> {
    *e = e.edited_candidate(|w| {
        let a = w.entity_lifetime(A).unwrap();
        let b = w.entity_lifetime(B).unwrap();
        if enabled {
            check(add::<D>(w, &a, &b)?, "New pair was not inserted")?;
            check(
                !add::<D>(w, &b, &a)?,
                "Reverse duplicate was not idempotent",
            )?;
        } else {
            check(
                remove_collision_exception::<D>(w, &b, &a)?,
                "Pair removal failed",
            )?;
            check(
                !remove_collision_exception::<D>(w, &a, &b)?,
                "Repeated removal was not idempotent",
            )?;
        }
        Ok(())
    })?;
    Ok(())
}
pub fn observation(e: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":e.snapshot()?,"checkpoint":e.checkpoint()?}))
}
fn restored<const D: u8>(e: &Engine, source: &Scene) -> Result<Engine, String> {
    builder::<D>()?.restore_checkpoint(
        source.clone(),
        serde_json::from_value(serde_json::to_value(e.checkpoint()?).unwrap()).unwrap(),
    )
}
fn record<const D: u8>(
    e: &Engine,
    source: &Scene,
    label: &str,
    samples: &mut Vec<Value>,
) -> Result<(), String> {
    let expected = observation(e)?;
    let r = restored::<D>(e, source)?;
    check(
        observation(&r)? == expected && observation(&restored::<D>(&r, source)?)? == expected,
        "Static restore changed pair state",
    )?;
    samples.push(json!({"label":label,"observation":expected}));
    Ok(())
}
fn step<const D: u8>(e: &mut Engine, source: &Scene) -> Result<(), String> {
    let mut r = restored::<D>(e, source)?;
    e.step(InputState::default())?;
    r.step(InputState::default())?;
    check(
        observation(e)? == observation(&r)?,
        "Save continuation changed collision behavior",
    )
}
fn x(e: &Engine) -> f32 {
    e.world().get::<Transform>(A).unwrap().translation[0]
}
pub fn check(ok: bool, message: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(message.into()) }
}
fn rewind<const D: u8>(e: &mut Engine, source: &Scene) -> Result<(), String> {
    *e = e.edited_candidate(|w| {
        w.insert(
            A,
            serde_json::from_value::<Transform>(
                source.entities[A].components["engine.transform3d@1"].clone(),
            )
            .unwrap(),
        )?;
        if D == 2 {
            w.insert(
                A,
                serde_json::from_value::<engine_physics2d::RigidBody2d>(
                    source.entities[A].components[body_name::<D>()].clone(),
                )
                .unwrap(),
            )?;
        } else {
            w.insert(
                A,
                serde_json::from_value::<engine_physics::RigidBody>(
                    source.entities[A].components[body_name::<D>()].clone(),
                )
                .unwrap(),
            )?;
        }
        Ok(())
    })?;
    Ok(())
}
fn trial<const D: u8>() -> Result<Value, String> {
    let source = scene::<D>(false, false, false);
    let mut e = builder::<D>()?.build(source.clone(), 7)?;
    let mut samples = vec![];
    step::<D>(&mut e, &source)?;
    check(x(&e) < 0., "CCD baseline crossed first wall")?;
    record::<D>(&e, &source, "baseline CCD blocks first wall", &mut samples)?;
    rewind::<D>(&mut e, &source)?;
    set_pair::<D>(&mut e, true)?;
    let before = observation(&e)?;
    e = e.edited_candidate(|_| Ok(()))?;
    check(
        observation(&e)? == before,
        "No-op edit changed exception/backend state",
    )?;
    let query_hit = if D == 2 {
        engine_physics2d::ray_cast(
            e.world(),
            &engine_physics2d::RayQuery2d {
                origin: [-1., 0.],
                direction: [1., 0.],
                excluded_entities: vec![A.into()],
                ..Default::default()
            },
        )?
        .map(|h| h.entity_id)
    } else {
        engine_physics::filtered_ray_cast(
            e.world(),
            &engine_physics::RayQuery3d {
                origin: [-1., 0., 0.],
                direction: [1., 0., 0.],
                excluded_entities: vec![A.into()],
                ..Default::default()
            },
        )?
        .map(|h| h.entity_id)
    };
    check(
        query_hit.as_deref() == Some(B),
        "Geometric ray query unexpectedly inherited pair policy",
    )?;
    record::<D>(
        &e,
        &source,
        "exception admitted before fast crossing",
        &mut samples,
    )?;
    step::<D>(&mut e, &source)?;
    check(
        x(&e) > 0.2 && x(&e) < 3.,
        "CCD must ignore first wall and stop at unrelated wall",
    )?;
    record::<D>(
        &e,
        &source,
        "CCD passes excluded and hits other wall",
        &mut samples,
    )?;
    // A shape edit rebuilds the backend collider but must retain this lifetime pair.
    rewind::<D>(&mut e, &source)?;
    e = e.edited_candidate(|w| {
        let mut shape = w.get::<Transform>(B).unwrap().clone();
        shape.scale[0] = 0.2;
        w.insert(B, shape)
    })?;
    step::<D>(&mut e, &source)?;
    check(
        x(&e) > 0.2 && x(&e) < 3.,
        "Rebuilt collider lost its exception hooks",
    )?;
    record::<D>(
        &e,
        &source,
        "rebuilt collider retains pair policy",
        &mut samples,
    )?;
    rewind::<D>(&mut e, &source)?;
    set_pair::<D>(&mut e, false)?;
    step::<D>(&mut e, &source)?;
    check(x(&e) < 0., "Removal did not restore contact")?;
    record::<D>(
        &e,
        &source,
        "removed exception restores collision",
        &mut samples,
    )?;
    rewind::<D>(&mut e, &source)?;
    set_pair::<D>(&mut e, true)?;
    e.set_player_paused(true)?;
    let before_x = x(&e);
    step::<D>(&mut e, &source)?;
    check(x(&e) == before_x, "Paused collision state moved")?;
    record::<D>(&e, &source, "pause retains exception", &mut samples)?;
    e.set_player_paused(false)?;
    let old = e.world().entity_lifetime(B).unwrap();
    e = e.edited_candidate(|w| {
        w.apply_entity_batch(EntityBatch {
            despawn: [B.into()].into(),
            ..Default::default()
        })?;
        Ok(())
    })?;
    check(
        collision_exceptions::<D>(e.world())?.is_empty(),
        "Destruction did not clean pair",
    )?;
    record::<D>(&e, &source, "destroyed endpoint clears pair", &mut samples)?;
    e = e.edited_candidate(|w| w.spawn(B, source.entities[B].clone()))?;
    let cp = e.checkpoint()?;
    check(
        e.edited_candidate(|w| {
            let a = w.entity_lifetime(A).unwrap();
            add::<D>(w, &a, &old)?;
            Ok(())
        })
        .is_err(),
        "Stale endpoint was accepted",
    )?;
    check(
        e.checkpoint()? == cp,
        "Failed stale admission changed live engine",
    )?;
    step::<D>(&mut e, &source)?;
    check(x(&e) < 0., "Replacement inherited old exception")?;
    record::<D>(&e, &source, "same UUID replacement collides", &mut samples)?;
    Ok(json!({"dimension":D,"kind":"ccd_lifetime","samples":samples}))
}
fn sensor_trial<const D: u8>() -> Result<Value, String> {
    let source = scene::<D>(true, false, false);
    let mut e = builder::<D>()?.build(source.clone(), 7)?;
    let mut samples = vec![];
    for enabled in [false, true, false] {
        if !samples.is_empty() {
            if enabled {
                for _ in 0..180 {
                    e.step(InputState::default())?;
                }
                let sleeping = if D == 2 {
                    engine_physics2d::body_motion(e.world(), A)?
                } else {
                    engine_physics::body_motion(e.world(), A)?
                }
                .sleeping;
                check(
                    sleeping,
                    "Sensor test must begin its policy change with a sleeping body",
                )?;
                record::<D>(&e, &source, "sleeping sensor pair", &mut samples)?;
            }
            set_pair::<D>(&mut e, enabled)?;
        }
        step::<D>(&mut e, &source)?;
        let sensors = e.checkpoint()?.resources[state_name::<D>()]["sensors"]
            .as_array()
            .unwrap()
            .len();
        check(
            sensors == usize::from(!enabled),
            "Sensor intersection does not follow pair policy",
        )?;
        record::<D>(
            &e,
            &source,
            if enabled {
                "sensor excluded"
            } else {
                "sensor intersects"
            },
            &mut samples,
        )?;
    }
    Ok(json!({"dimension":D,"kind":"sensor","samples":samples}))
}
fn character_trial<const D: u8>(top_down: bool) -> Result<Value, String> {
    let source = scene::<D>(false, !top_down, top_down);
    let mut samples = vec![];
    for enabled in [false, true] {
        let mut e = builder::<D>()?.build(source.clone(), 7)?;
        if enabled {
            set_pair::<D>(&mut e, true)?;
        }
        step::<D>(&mut e, &source)?;
        check(
            if enabled { x(&e) > 0.3 } else { x(&e) < 0. },
            "Character sweep did not respect pair policy",
        )?;
        record::<D>(
            &e,
            &source,
            if enabled {
                "character passes excluded wall"
            } else {
                "character blocks at wall"
            },
            &mut samples,
        )?;
        if enabled {
            step::<D>(&mut e, &source)?;
            step::<D>(&mut e, &source)?;
            check(x(&e) < 3., "Character ignored unrelated wall")?;
            record::<D>(&e, &source, "character stops at other wall", &mut samples)?;
        }
    }
    Ok(json!({"dimension":D,"kind":if top_down{"top_down"}else{"capsule"},"samples":samples}))
}
fn support_trial<const D: u8>(tile: bool) -> Result<Value, String> {
    let mut source = scene::<D>(false, true, false);
    source.entities.remove(C);
    let player = &mut source.entities.get_mut(A).unwrap().components;
    player.get_mut("engine.transform3d@1").unwrap()["translation"] = json!([0., 1.01, 0.]);
    let control = if D == 2 {
        engine_physics2d::CHARACTER_CONTROLLER2D
    } else {
        engine_physics::CHARACTER_CONTROLLER
    };
    let motor = if D == 2 {
        engine_physics2d::CHARACTER_MOTOR2D
    } else {
        engine_physics::CHARACTER_MOTOR
    };
    player.get_mut(control).unwrap()["gravity"] = json!(20.);
    player.get_mut(motor).unwrap()["desired_velocity"] =
        if D == 2 { json!(0.) } else { json!([0., 0.]) };
    let floor = &mut source.entities.get_mut(B).unwrap().components;
    floor.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [0.; 3],
            scale: [10., 1., 10.],
            ..Default::default()
        }),
    );
    floor.get_mut(body_name::<D>()).unwrap()["velocity"] = if D == 2 {
        json!([1., 0.])
    } else {
        json!([1., 0., 0.])
    };
    if tile {
        floor.insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [-5., 0.5, 0.],
                ..Default::default()
            }),
        );
        floor.get_mut(body_name::<D>()).unwrap()["kind"] = json!("fixed");
        floor.get_mut(body_name::<D>()).unwrap()["velocity"] = json!([0., 0.]);
        floor.insert(engine_physics2d::TILE_COLLIDER2D.into(),json!({"size":[1,1],"cell_size":[10.,1.],"cells":[true],"shapes":[{"kind":"one_way_top"}]}));
    } else {
        floor.insert(
            (if D == 2 {
                engine_physics2d::CHARACTER_PLATFORM2D
            } else {
                engine_physics::CHARACTER_PLATFORM
            })
            .into(),
            json!({}),
        );
    }
    let mut e = builder::<D>()?.build(source.clone(), 7)?;
    let mut samples = vec![];
    step::<D>(&mut e, &source)?;
    let support = |e: &Engine| -> Option<String> {
        if D == 2 {
            e.world()
                .get::<engine_physics2d::CharacterMotor2d>(A)
                .unwrap()
                .support
                .clone()
        } else {
            e.world()
                .get::<engine_physics::CharacterMotor>(A)
                .unwrap()
                .support
                .clone()
        }
    };
    check(
        support(&e).as_deref() == Some(B),
        "Character did not establish initial support",
    )?;
    record::<D>(&e, &source, "support established", &mut samples)?;
    set_pair::<D>(&mut e, true)?;
    step::<D>(&mut e, &source)?;
    check(
        support(&e).is_none(),
        "Excluded support still grounds character",
    )?;
    let carry = if D == 2 {
        e.world()
            .get::<engine_physics2d::CharacterMotor2d>(A)
            .unwrap()
            .requested_carry
            .to_vec()
    } else {
        e.world()
            .get::<engine_physics::CharacterMotor>(A)
            .unwrap()
            .requested_carry
            .to_vec()
    };
    check(
        carry.iter().all(|v| *v == 0.),
        "Excluded platform still carries character",
    )?;
    record::<D>(&e, &source, "excluded support and carry", &mut samples)?;
    set_pair::<D>(&mut e, false)?;
    step::<D>(&mut e, &source)?;
    check(
        support(&e).as_deref() == Some(B),
        "Removing exception did not restore support",
    )?;
    record::<D>(&e, &source, "support restored", &mut samples)?;
    Ok(
        json!({"dimension":D,"kind":if tile{"one_way_tiles"}else{"support_carry"},"samples":samples}),
    )
}
pub fn run() -> Result<Value, String> {
    Ok(
        json!({"passed":true,"trials":[trial::<2>()?,trial::<3>()?,sensor_trial::<2>()?,sensor_trial::<3>()?,character_trial::<2>(false)?,character_trial::<3>(false)?,character_trial::<2>(true)?,support_trial::<2>(false)?,support_trial::<3>(false)?,support_trial::<2>(true)?]}),
    )
}
