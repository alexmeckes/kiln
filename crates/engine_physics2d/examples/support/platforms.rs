//! One shared Rust platform workload supplies native and Wasm conformance.
#![allow(dead_code)]
use super::fixture;
use engine_core::{Engine, EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics2d::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const PLAYER: &str = "c2d00000-0000-4000-8000-000000000001";
pub const UPPER: &str = "c2d00000-0000-4000-8000-000000000002";
pub const LOWER: &str = "c2d00000-0000-4000-8000-000000000003";

pub fn platform(position: [f32; 3], scale: [f32; 3], moving: bool, one_way: bool) -> EntityDef {
    let mut entity = fixture::entity(
        position,
        scale,
        if moving {
            BodyKind2d::Kinematic
        } else {
            BodyKind2d::Fixed
        },
        ColliderShape2d::Box,
    );
    entity.components.get_mut(RIGID_BODY2D).unwrap()["lock_rotation"] = json!(true);
    entity.components.insert(
        CHARACTER_PLATFORM2D.into(),
        json!(CharacterPlatform2d {
            one_way,
            ..Default::default()
        }),
    );
    entity
}

pub fn scene(moving: bool) -> Scene {
    let mut player = fixture::entity(
        [0., 5., 2.],
        [0.8, 1.8, 1.],
        BodyKind2d::Kinematic,
        ColliderShape2d::Capsule,
    );
    player.components.get_mut(RIGID_BODY2D).unwrap()["lock_rotation"] = json!(true);
    player.components.insert(
        CHARACTER_CONTROLLER2D.into(),
        json!(CharacterController2d {
            jump_speed: 12.,
            ..Default::default()
        }),
    );
    player
        .components
        .insert(CHARACTER_MOTOR2D.into(), json!(CharacterMotor2d::default()));
    Scene {
        schema_version: 1,
        id: "c2d00000-0000-4000-8000-000000000000".into(),
        label: "One-way surfaces and translating character support".into(),
        entities: BTreeMap::from([
            (PLAYER.into(), player),
            (
                UPPER.into(),
                platform([0., 3., 0.], [6., 0.4, 1.], moving, true),
            ),
            (
                LOWER.into(),
                platform([0., 0., 0.], [20., 0.4, 1.], false, true),
            ),
        ]),
    }
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = fixture::builder()?;
    for (name, label, min, max) in [
        ("move", "Character world X intent", -1., 1.),
        ("jump", "One-tick jump", 0., 1.),
        ("drop", "One-tick drop through current support", 0., 1.),
        ("platform_x", "Platform X speed divided by 100", -1., 1.),
        ("platform_y", "Platform Y speed divided by 100", -1., 1.),
    ] {
        builder.register_action(name, label, min, max)?;
    }
    builder.add_system(
        SystemDescriptor::new("platforms.controls")
            .before("physics2d.step")
            .writes(CHARACTER_MOTOR2D)
            .writes(RIGID_BODY2D),
        |world, context| {
            let mut motor = world
                .get::<CharacterMotor2d>(PLAYER)
                .ok_or("Missing platform fixture player")?
                .clone();
            motor.desired_velocity = context.input.action("move") * 6.;
            motor.jump = context.input.action("jump") > 0.;
            motor.drop_through = context.input.action("drop") > 0.;
            world.insert(PLAYER, motor)?;
            if let Some(body) = world.get::<RigidBody2d>(UPPER)
                && body.kind == BodyKind2d::Kinematic
            {
                let mut body = body.clone();
                body.velocity = [
                    context.input.action("platform_x") * 100.,
                    context.input.action("platform_y") * 100.,
                ];
                world.insert(UPPER, body)?;
            }
            Ok(())
        },
    )?;
    Ok(builder)
}

pub fn input(movement: f32, jump: bool, drop: bool, velocity: [f32; 2]) -> InputState {
    InputState {
        actions: BTreeMap::from([
            ("move".into(), movement),
            ("jump".into(), if jump { 1. } else { 0. }),
            ("drop".into(), if drop { 1. } else { 0. }),
            ("platform_x".into(), velocity[0] / 100.),
            ("platform_y".into(), velocity[1] / 100.),
        ]),
        messages: Vec::new(),
    }
}

pub fn position(run: &Engine, id: &str) -> [f32; 3] {
    run.world().get::<Transform>(id).unwrap().translation
}

pub fn motor(run: &Engine) -> &CharacterMotor2d {
    run.world().get::<CharacterMotor2d>(PLAYER).unwrap()
}

fn require(condition: bool, message: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn sample(run: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?}))
}

fn blocked_carry_conformance() -> Result<Vec<Value>, String> {
    let mut results = Vec::new();
    for one_way in [false, true] {
        for speed in [1.5, 100.] {
            let mut source = scene(true);
            source
                .entities
                .get_mut(PLAYER)
                .unwrap()
                .components
                .get_mut("engine.transform3d@1")
                .unwrap()["translation"] = json!([0., 4.12, 2.]);
            source
                .entities
                .get_mut(UPPER)
                .unwrap()
                .components
                .get_mut(CHARACTER_PLATFORM2D)
                .unwrap()["one_way"] = json!(one_way);
            source.entities.insert(
                "c2d00000-0000-4000-8000-000000000005".into(),
                fixture::entity(
                    [0., 5.45, 0.],
                    [8., 0.25, 1.],
                    BodyKind2d::Fixed,
                    ColliderShape2d::Box,
                ),
            );
            let mut run = builder()?.build(source.clone(), 17)?;
            run.advance(5, InputState::default())?;
            let controls = input(0., false, false, [0., speed]);
            for _ in 0..30 {
                run.step(controls.clone())?;
                require(
                    position(&run, PLAYER)[1] + 0.9 < 5.33,
                    "Carrier forced capsule through ceiling",
                )?;
                if motor(&run).carry_blocked {
                    break;
                }
            }
            require(
                motor(&run).carry_blocked && motor(&run).blocked_platform.as_deref() == Some(UPPER),
                "Fixture must retain a blocked carrier before restore",
            )?;
            let blocked_tick = run.world().tick();
            let mut samples = vec![sample(&run)?];
            let cp = serde_json::from_str(
                &serde_json::to_string(&run.checkpoint()?).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            let mut restored = builder()?.restore_checkpoint(source, cp)?;
            for step in 1..=12 {
                run.step(controls.clone())?;
                restored.step(controls.clone())?;
                require(
                    position(&run, PLAYER)[1] + 0.9 < 5.33,
                    "Later blocked carrier forced capsule through ceiling",
                )?;
                require(
                    run.checkpoint()? == restored.checkpoint()?,
                    "Blocked carrier checkpoint continuation diverged",
                )?;
                require(
                    run.snapshot()? == restored.snapshot()?,
                    "Blocked carrier snapshot continuation diverged",
                )?;
                if [1, 6, 12].contains(&step) {
                    samples.push(sample(&run)?);
                }
            }
            results.push(json!({"one_way":one_way,"speed":speed,"blocked_tick":blocked_tick,
                "samples":samples,"continuation":run.snapshot()?,"continuation_checkpoint":run.checkpoint()?,
                "restored_ticks":12,"checkpoint_roundtrip":true}));
        }
    }
    Ok(results)
}

/// Every target executes the same semantic assertions, samples complete state and
/// compares continued checkpoints after JSON restore while drop/carry is active.
pub fn run_conformance() -> Result<Value, String> {
    let mut drop_source = scene(false);
    drop_source
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([0., 1.15, 2.]);
    let mut drop = builder()?.build(drop_source.clone(), 17)?;
    let mut drop_samples = vec![sample(&drop)?];
    drop.advance(30, InputState::default())?;
    require(
        motor(&drop).support.as_deref() == Some(LOWER),
        "Platform conformance must begin on lower support",
    )?;
    drop.step(input(0., true, false, [0., 0.]))?;
    let mut peak = position(&drop, PLAYER)[1];
    for _ in 0..119 {
        drop.step(InputState::default())?;
        peak = peak.max(position(&drop, PLAYER)[1]);
        if [45, 60, 90, 120, 150].contains(&drop.world().tick()) {
            drop_samples.push(sample(&drop)?);
        }
    }
    require(
        peak > 4.5 && motor(&drop).support.as_deref() == Some(UPPER),
        "One-way rise-through must land on upper surface",
    )?;
    drop.step(input(0., false, true, [0., 0.]))?;
    require(
        !motor(&drop).drop_through && motor(&drop).ignored_platform.as_deref() == Some(UPPER),
        "Drop request must be consumed and retain ignored support",
    )?;
    drop_samples.push(sample(&drop)?);
    let checkpoint = serde_json::from_str(
        &serde_json::to_string(&drop.checkpoint()?).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut drop_restored = builder()?.restore_checkpoint(drop_source, checkpoint)?;
    for _ in 0..90 {
        drop.step(InputState::default())?;
        drop_restored.step(InputState::default())?;
        require(
            drop.checkpoint()? == drop_restored.checkpoint()?,
            "Drop-through restored checkpoint diverged",
        )?;
        require(
            drop.snapshot()? == drop_restored.snapshot()?,
            "Drop-through restored snapshot diverged",
        )?;
        if [165, 180, 210, 241].contains(&drop.world().tick()) {
            drop_samples.push(sample(&drop)?);
        }
    }
    require(
        motor(&drop).support.as_deref() == Some(LOWER) && motor(&drop).ignored_platform.is_none(),
        "Drop-through must land on the lower one-way platform and clear its ignore state",
    )?;

    let carry_source = scene(true);
    let mut carry = builder()?.build(carry_source.clone(), 17)?;
    carry.advance(30, InputState::default())?;
    require(
        motor(&carry).support.as_deref() == Some(UPPER),
        "Carry conformance must begin supported",
    )?;
    let initial_offset = [
        position(&carry, PLAYER)[0] - position(&carry, UPPER)[0],
        position(&carry, PLAYER)[1] - position(&carry, UPPER)[1],
    ];
    let controls = |tick: u64| {
        let velocity = if tick < 60 {
            [2., 0.]
        } else if tick < 90 {
            [0., 1.]
        } else if tick < 120 {
            [0., -1.]
        } else {
            [2., 0.]
        };
        input(0., tick == 120, false, velocity)
    };
    let mut carry_samples = vec![sample(&carry)?];
    for tick in 30..90 {
        carry.step(controls(tick))?;
        for (axis, offset) in initial_offset.iter().enumerate() {
            require(
                (position(&carry, PLAYER)[axis] - position(&carry, UPPER)[axis] - offset).abs()
                    < 0.015,
                "Platform carry was missed or applied twice",
            )?;
        }
        if [31, 60, 61, 90].contains(&carry.world().tick()) {
            carry_samples.push(sample(&carry)?);
        }
    }
    let checkpoint = serde_json::from_str(
        &serde_json::to_string(&carry.checkpoint()?).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut carry_restored = builder()?.restore_checkpoint(carry_source, checkpoint)?;
    let jump_x = position(&carry, PLAYER)[0];
    for tick in 90..150 {
        carry.step(controls(tick))?;
        carry_restored.step(controls(tick))?;
        require(
            carry.checkpoint()? == carry_restored.checkpoint()?,
            "Moving-support restored checkpoint diverged",
        )?;
        require(
            carry.snapshot()? == carry_restored.snapshot()?,
            "Moving-support restored snapshot diverged",
        )?;
        if tick == 120 {
            require(
                motor(&carry).support.is_none() && motor(&carry).requested_carry == [0., 0.],
                "Jump must detach without carry",
            )?;
        }
        if tick >= 120 {
            require(
                (position(&carry, PLAYER)[0] - jump_x).abs() < 0.001,
                "Jump inherited platform X velocity",
            )?;
        }
        if [91, 120, 121, 135, 150].contains(&carry.world().tick()) {
            carry_samples.push(sample(&carry)?);
        }
    }
    Ok(json!({
        "drop":{"samples":drop_samples,"continuation":drop.snapshot()?,"continuation_checkpoint":drop.checkpoint()?,"restored_ticks":90,"checkpoint_roundtrip":true},
        "carry":{"samples":carry_samples,"continuation":carry.snapshot()?,"continuation_checkpoint":carry.checkpoint()?,"restored_ticks":60,"checkpoint_roundtrip":true},
        "blocked_carry":blocked_carry_conformance()?,
        "assertions":["rise through and descend onto one-way","drop onto lower one-way","consumed drop and retained ignore","horizontal/upward/downward carry once","jump detaches without inherited carry","exact drop restore","exact moving-support restore","solid and one-way carriers cannot crush into ceilings","exact blocked-carrier restore at low and maximum speeds"]
    }))
}
