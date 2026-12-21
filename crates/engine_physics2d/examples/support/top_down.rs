//! Engine-only workload shared by native tests and the exact Wasm proof.
#![allow(dead_code)]
use engine_core::{Engine, EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics2d::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const PLAYER: &str = "d2d00000-0000-4000-8000-000000000001";
pub const WALL: &str = "d2d00000-0000-4000-8000-000000000002";
pub const CORNER: &str = "d2d00000-0000-4000-8000-000000000003";
pub const ANCHOR: &str = "d2d00000-0000-4000-8000-000000000005";

pub fn body(position: [f32; 3], scale: [f32; 3], circle: bool) -> EntityDef {
    EntityDef {
        label: "Top-down fixture body".into(),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: position,
                    scale,
                    ..Default::default()
                }),
            ),
            (
                RIGID_BODY2D.into(),
                json!(RigidBody2d {
                    kind: if circle {
                        BodyKind2d::Kinematic
                    } else {
                        BodyKind2d::Fixed
                    },
                    lock_rotation: true,
                    ..Default::default()
                }),
            ),
            (
                COLLIDER2D.into(),
                json!(Collider2d {
                    shape: if circle {
                        ColliderShape2d::Circle
                    } else {
                        ColliderShape2d::Box
                    },
                    ..Default::default()
                }),
            ),
        ]),
    }
}

pub fn scene() -> Scene {
    let mut player = body([0., 0., 2.], [1.; 3], true);
    player.components.insert(
        TOP_DOWN_CONTROLLER2D.into(),
        json!(TopDownController2d {
            max_speed: 100.,
            ..Default::default()
        }),
    );
    player
        .components
        .insert(TOP_DOWN_MOTOR2D.into(), json!(TopDownMotor2d::default()));
    Scene {
        schema_version: 1,
        id: "d2d00000-0000-4000-8000-000000000000".into(),
        label: "Top-down circle movement".into(),
        entities: BTreeMap::from([
            (PLAYER.into(), player),
            (WALL.into(), body([2., 0., 0.], [0.2, 20., 1.], false)),
        ]),
    }
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(Physics2dPlugin)?;
    builder.register_action("top_down.x", "Normalized world X velocity", -1., 1.)?;
    builder.register_action("top_down.y", "Normalized world Y velocity", -1., 1.)?;
    builder.register_action("top_down.write", "Write held velocity", 0., 1.)?;
    builder.add_system(
        SystemDescriptor::new("top_down_fixture.controls")
            .before("physics2d.step")
            .writes(TOP_DOWN_MOTOR2D),
        |world, context| {
            if context.input.action("top_down.write") > 0. {
                set_top_down_velocity(
                    world,
                    PLAYER,
                    [
                        context.input.action("top_down.x") * 1000.,
                        context.input.action("top_down.y") * 1000.,
                    ],
                )?;
            }
            Ok(())
        },
    )?;
    Ok(builder)
}

pub fn input(velocity: [f32; 2]) -> InputState {
    InputState {
        actions: BTreeMap::from([
            ("top_down.x".into(), velocity[0] / 1000.),
            ("top_down.y".into(), velocity[1] / 1000.),
            ("top_down.write".into(), 1.),
        ]),
        messages: vec![],
    }
}

pub fn receipt(engine: &Engine) -> &TopDownReceipt2d {
    engine
        .world()
        .get::<TopDownMotor2d>(PLAYER)
        .unwrap()
        .receipt
        .as_ref()
        .unwrap()
}

pub fn run_conformance() -> Result<Value, String> {
    let mut trials = Vec::new();
    for kind in [
        "slide", "sensor", "masked", "one_way", "corner", "parented", "overlap",
    ] {
        let mut source = scene();
        match kind {
            "sensor" => {
                source
                    .entities
                    .get_mut(WALL)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["sensor"] = json!(true)
            }
            "masked" => {
                source
                    .entities
                    .get_mut(WALL)
                    .unwrap()
                    .components
                    .get_mut(COLLIDER2D)
                    .unwrap()["filter"] = json!(0)
            }
            "one_way" => {
                source.entities.get_mut(WALL).unwrap().components.insert(
                    CHARACTER_PLATFORM2D.into(),
                    json!(CharacterPlatform2d {
                        one_way: true,
                        ..Default::default()
                    }),
                );
            }
            "corner" => {
                source
                    .entities
                    .insert(CORNER.into(), body([0., 3., 0.], [20., 0.2, 1.], false));
            }
            "parented" => {
                source.entities.insert(
                    ANCHOR.into(),
                    EntityDef {
                        label: "Planar parent".into(),
                        parent: None,
                        components: BTreeMap::from([(
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                rotation: glam::Quat::from_rotation_z(0.37).to_array(),
                                scale: [2., 2., 1.],
                                ..Default::default()
                            }),
                        )]),
                    },
                );
                source.entities.get_mut(PLAYER).unwrap().parent = Some(ANCHOR.into());
                source
                    .entities
                    .get_mut(PLAYER)
                    .unwrap()
                    .components
                    .get_mut("engine.transform3d@1")
                    .unwrap()["scale"] = json!([0.5, 0.5, 1.]);
            }
            "overlap" => {
                source
                    .entities
                    .get_mut(WALL)
                    .unwrap()
                    .components
                    .get_mut("engine.transform3d@1")
                    .unwrap()["translation"] = json!([0., 0., 0.])
            }
            _ => {}
        }
        let mut run = builder()?.build(source.clone(), 27)?;
        let initial = run.checkpoint()?;
        run.step(input([30., 15.]))?;
        run.advance(6, InputState::default())?;
        let checkpoint = run.checkpoint()?;
        let observed = receipt(&run);
        let blocked_expected = !matches!(kind, "sensor" | "masked");
        if observed.blocked != blocked_expected
            || observed.started_overlapping != (kind == "overlap")
        {
            return Err(format!(
                "Top-down {kind} did not exercise the expected obstruction: {observed:?}"
            ));
        }
        if kind == "slide" && observed.end_position[1] < 1.7 {
            return Err("Top-down wall collision prevented tangent sliding".into());
        }
        let parsed =
            serde_json::from_str(&serde_json::to_string(&checkpoint).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        let mut restored = builder()?.restore_checkpoint(source, parsed)?;
        for tick in 0..32 {
            let control = if tick == 0 {
                input([-12., -6.])
            } else if tick == 12 {
                input([0.; 2])
            } else {
                InputState::default()
            };
            run.step(control.clone())?;
            restored.step(control)?;
            if run.snapshot()? != restored.snapshot()?
                || run.checkpoint()? != restored.checkpoint()?
            {
                return Err(format!(
                    "Top-down {kind} restored continuation differs at step {tick}"
                ));
            }
        }
        if receipt(&run).applied_translation != [0.; 2] {
            return Err("Stopped top-down intent kept moving".into());
        }
        trials.push(json!({"kind":kind,"initial":initial,"checkpoint":checkpoint,"final_snapshot":run.snapshot()?,"final_checkpoint":run.checkpoint()?,"restored_ticks":32}));
    }
    Ok(
        json!({"trials":trials,"one_shot":one_shot()?,"checkpoint_roundtrip":true,"assertions":["isotropic XY sliding", "solid one-way geometry", "sensor and mutual mask filtering", "held intent and explicit stop", "uniform parent scale", "initial overlap receipt", "exact restored continuation"]}),
    )
}

fn one_shot() -> Result<Value, String> {
    let mut source = scene();
    source.entities.remove(WALL);
    let run = builder()?.build(source.clone(), 27)?;
    let mut queued =
        run.edited_candidate(|world| submit_top_down_velocity_once(world, PLAYER, [12., 0.]))?;
    let saved = queued.checkpoint()?;
    let mut restored = builder()?.restore_checkpoint(source, saved.clone())?;
    let mut samples = Vec::new();
    for _ in 0..5 {
        queued.step(InputState::default())?;
        restored.step(InputState::default())?;
        if queued.checkpoint()? != restored.checkpoint()? {
            return Err("Queued one-shot top-down restore mismatch".into());
        }
        samples.push(json!({"snapshot":queued.snapshot()?,"checkpoint":queued.checkpoint()?}));
    }
    if receipt(&queued).applied_translation != [0.; 2] || receipt(&queued).end_position[0] == 0. {
        return Err("Top-down one-shot intent failed to move exactly one tick".into());
    }
    Ok(json!({"queued_checkpoint":saved,"samples":samples,"restored_ticks":5}))
}
