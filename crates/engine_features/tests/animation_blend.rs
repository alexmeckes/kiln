#[path = "../examples/support/blend_demo.rs"]
mod demo;
use engine_core::{Engine, EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use serde_json::{Value, json};
fn engine() -> Engine {
    demo::builder().unwrap().build(demo::scene(), 9).unwrap()
}
fn state(engine: &Engine) -> &AnimationBlendState {
    engine
        .world()
        .get::<AnimationBlendState>(demo::ROOT)
        .unwrap()
}
fn component<'a>(scene: &'a mut engine_model::Scene, name: &str) -> &'a mut Value {
    scene
        .entities
        .get_mut(demo::ROOT)
        .unwrap()
        .components
        .get_mut(name)
        .unwrap()
}

#[test]
fn numeric_weights_blend_pose_and_mask_excludes_lower_body() {
    let mut engine = engine();
    engine
        .step(demo::input(&[("speed", 0.5), ("upper", 0.5)]))
        .unwrap();
    assert_eq!(state(&engine).weights["move"]["idle"], 0.5);
    assert_eq!(state(&engine).weights["move"]["run"], 0.5);
    assert_eq!(state(&engine).weights["output"]["action"], 0.5);
    assert_eq!(
        engine
            .world()
            .get::<Transform>(demo::HIP)
            .unwrap()
            .translation,
        [0., 1.5, 0.]
    );
    assert_eq!(
        engine
            .world()
            .get::<Transform>(demo::HAND)
            .unwrap()
            .translation,
        [2., 0., 0.]
    );
    // The strike clip's deliberately huge hip translation never escapes its hand mask.
    engine
        .step(demo::input(&[("speed", 1.), ("upper", 1.)]))
        .unwrap();
    assert_eq!(
        engine
            .world()
            .get::<Transform>(demo::HIP)
            .unwrap()
            .translation,
        [0., 3., 0.]
    );
    assert_eq!(
        engine
            .world()
            .get::<Transform>(demo::HAND)
            .unwrap()
            .translation,
        [5., 0., 0.]
    );
    assert_eq!(
        engine.world().get::<Transform>(demo::HAND).unwrap().scale,
        [1.; 3]
    );
}
#[test]
fn zero_weight_clocks_and_shared_leaves_advance_once_without_gameplay_markers() {
    let builder = demo::builder().unwrap();
    let mut scene = demo::scene();
    let graph = component(&mut scene, ANIMATION_BLEND_GRAPH);
    // The run leaf is now referenced by both the locomotion blend and the overlay.
    graph["nodes"].as_object_mut().unwrap().remove("action");
    graph["nodes"]["output"]["overlay"] = json!("run");
    let mut engine = builder.build(scene, 9).unwrap();
    engine.advance(6, InputState::default()).unwrap();
    assert_eq!(state(&engine).clips.len(), 2);
    assert_eq!(state(&engine).clips["run"].position_ticks, 2);
    assert_eq!(state(&engine).clips["run"].cycles, 1);
    assert_eq!(state(&engine).weights["move"]["run"], 0.);
    assert_eq!(state(&engine).weights["output"]["run"], 0.);
    assert!(engine.world().events().is_empty());
}
#[test]
fn paused_parameters_are_pending_until_explicit_sample_and_restore_is_exact() {
    let mut engine = engine();
    engine
        .advance(2, demo::input(&[("speed", 0.4), ("upper", 0.7)]))
        .unwrap();
    engine
        .step(demo::input(&[("pause", 1.), ("speed", 1.)]))
        .unwrap();
    let frozen = state(&engine).clone();
    let pose = engine.world().get::<Transform>(demo::HAND).unwrap().clone();
    engine.advance(4, demo::input(&[("upper", 1.)])).unwrap();
    assert_eq!(state(&engine), &frozen);
    assert_eq!(engine.world().get::<Transform>(demo::HAND), Some(&pose));
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&engine.checkpoint().unwrap()).unwrap())
            .unwrap();
    engine
        .step(demo::input(&[("seek", 1.), ("upper", 1.), ("speed", 1.)]))
        .unwrap();
    assert_eq!(state(&engine).clips["run"].position_ticks, 3);
    assert_eq!(state(&engine).clips["run"].cycles, 1);
    assert_eq!(state(&engine).clips["action"].position_ticks, 3);
    engine
        .step(demo::input(&[("restart", 1.), ("upper", 1.)]))
        .unwrap();
    assert_eq!(state(&engine).clips["action"].position_ticks, 0);
    assert_eq!(state(&engine).clips["run"].position_ticks, 3);
    engine
        .advance(
            20,
            demo::input(&[("resume", 1.), ("speed", 0.25), ("upper", 0.8)]),
        )
        .unwrap();
    let expected = engine.snapshot().unwrap();
    engine.restore(checkpoint).unwrap();
    engine
        .step(demo::input(&[("seek", 1.), ("upper", 1.), ("speed", 1.)]))
        .unwrap();
    engine
        .step(demo::input(&[("restart", 1.), ("upper", 1.)]))
        .unwrap();
    engine
        .advance(
            20,
            demo::input(&[("resume", 1.), ("speed", 0.25), ("upper", 0.8)]),
        )
        .unwrap();
    assert_eq!(engine.snapshot().unwrap(), expected);
}
#[test]
fn invalid_graphs_and_mapping_are_rejected_before_startup() {
    for case in [
        "cycle",
        "missing",
        "unreachable",
        "duplicate_position",
        "descending",
        "duplicate_child",
        "empty_mask",
        "missing_joint",
        "missing_clip",
        "wrong_parameter_type",
        "missing_parameter",
        "autoplay",
        "machine",
        "state",
        "unknown_kind",
    ] {
        let mut scene = demo::scene();
        match case {
            "cycle" => {
                component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["output"]["base"] =
                    json!("output")
            }
            "missing" => component(&mut scene, ANIMATION_BLEND_GRAPH)["root"] = json!("missing"),
            "unreachable" => {
                component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["unused"] =
                    json!({"kind":"clip","clip":"idle"})
            }
            "duplicate_position" => {
                component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["move"]["samples"][1]["position"] =
                    json!(0)
            }
            "descending" => {
                component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["move"]["samples"][1]["position"] =
                    json!(-1)
            }
            "duplicate_child" => {
                component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["move"]["samples"][1]["node"] =
                    json!("idle")
            }
            "empty_mask" => {
                component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["output"]["mask"] = json!([])
            }
            "missing_joint" => {
                component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["output"]["mask"] =
                    json!(["typo"])
            }
            "missing_clip" => {
                component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["action"]["clip"] =
                    json!("typo")
            }
            "wrong_parameter_type" => {
                component(&mut scene, ANIMATION_PARAMETERS)["values"]["speed"] = json!(true)
            }
            "missing_parameter" => {
                component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["move"]["parameter"] =
                    json!("typo")
            }
            "autoplay" => component(&mut scene, RIG)["autoplay"] = json!("idle"),
            "machine" => {
                scene
                    .entities
                    .get_mut(demo::ROOT)
                    .unwrap()
                    .components
                    .insert(
                        ANIMATION_MACHINE.into(),
                        json!({
                            "initial": "idle",
                            "states": {"idle": {"clip": "idle"}},
                            "transitions": [],
                            "blend_ticks": 0
                        }),
                    );
            }
            "state" => {
                scene
                    .entities
                    .get_mut(demo::ROOT)
                    .unwrap()
                    .components
                    .insert(RIG_STATE.into(), json!(RigState::default()));
            }
            _ => {
                component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["output"]["mode"] =
                    json!("unsupported")
            }
        }
        let builder = demo::builder().unwrap();
        assert!(
            !scene
                .validate_with_registry(builder.model_registry())
                .is_empty(),
            "{case}"
        );
        assert!(builder.build(scene, 9).is_err(), "{case}");
    }
}
#[test]
fn depth_budget_catches_long_path_through_shared_subtree_and_leaf_budget() {
    let scene = demo::scene();
    let mut graph: AnimationBlendGraph = serde_json::from_value(
        scene.entities[demo::ROOT].components[ANIMATION_BLEND_GRAPH].clone(),
    )
    .unwrap();
    let mut previous = graph.root.clone();
    for i in 0..16 {
        let id = format!("layer{i}");
        graph.nodes.insert(
            id.clone(),
            BlendNode::Layer {
                base: previous,
                overlay: "idle".into(),
                mask: vec!["hand".into()],
                weight: BlendWeight::Constant { value: 0.5 },
                mode: BlendLayerMode::Override,
            },
        );
        previous = id;
    }
    graph.root = previous;
    assert!(validate_blend_graph(&graph).unwrap_err().contains("depth"));
    graph.nodes.clear();
    for i in 0..33 {
        graph.nodes.insert(
            format!("clip{i}"),
            BlendNode::Clip {
                clip: "idle".into(),
            },
        );
    }
    graph.root = "clip0".into();
    assert!(
        validate_blend_graph(&graph)
            .unwrap_err()
            .contains("clip leaves")
    );
}
#[test]
fn legacy_playback_cannot_override_graph_and_late_pose_writes_are_detected() {
    for legacy in [true, false] {
        let mut builder = demo::builder().unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.conflict").after("features.rig"),
                if legacy {
                    |world, _| play_rig(world, demo::ROOT, "run", 0)
                } else {
                    |world, _| {
                        world.get_mut::<Transform>(demo::HAND).unwrap().translation[0] += 1.;
                        Ok(())
                    }
                },
            )
            .unwrap();
        let mut engine = builder.build(demo::scene(), 9).unwrap();
        assert!(engine.step(InputState::default()).is_err());
    }
}
#[test]
fn late_graph_spawn_can_be_checkpointed_then_initializes_identically() {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.spawn").after("features.rig"),
            |world, ctx| {
                if ctx.tick == 0 {
                    world.spawn_batch(demo::scene().entities)?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut scene = demo::scene();
    scene.entities.clear();
    let mut engine = builder.build(scene, 9).unwrap();
    engine.step(InputState::default()).unwrap();
    assert!(
        engine
            .world()
            .get::<AnimationBlendState>(demo::ROOT)
            .is_none()
    );
    let checkpoint = engine.checkpoint().unwrap();
    engine.advance(5, InputState::default()).unwrap();
    let expected = engine.snapshot().unwrap();
    engine.restore(checkpoint).unwrap();
    engine.advance(5, InputState::default()).unwrap();
    assert_eq!(engine.snapshot().unwrap(), expected);
}
#[test]
fn catalog_explains_graph_limits_and_marker_policy() {
    let catalog = demo::builder().unwrap().catalog();
    let text = serde_json::to_string(&catalog).unwrap();
    assert!(text.contains("features.animation_blend"));
    assert!(text.contains("marker_policy"));
    assert!(text.contains("blend_1d"));
}

#[test]
fn resigned_state_and_pose_tampering_is_rejected_atomically() {
    let mut engine = engine();
    engine
        .advance(2, demo::input(&[("speed", 0.5), ("upper", 0.8)]))
        .unwrap();
    let original = engine.snapshot().unwrap();
    for case in [
        "weights",
        "parameters",
        "clock",
        "missing_leaf",
        "future_tick",
        "pose",
    ] {
        let mut checkpoint = engine.checkpoint().unwrap();
        let state = component(&mut checkpoint.scene, ANIMATION_BLEND_STATE);
        match case {
            "weights" => state["weights"]["move"]["run"] = json!(0.9),
            "parameters" => state["sampled_parameters"]["speed"] = json!(0.9),
            "clock" => state["clips"]["run"]["position_ticks"] = json!(3),
            "missing_leaf" => {
                state["clips"].as_object_mut().unwrap().remove("idle");
            }
            "future_tick" => state["sampled_tick"] = json!(checkpoint.tick + 1),
            _ => {
                checkpoint
                    .scene
                    .entities
                    .get_mut(demo::HAND)
                    .unwrap()
                    .components
                    .get_mut("engine.transform3d@1")
                    .unwrap()["translation"][0] = json!(42)
            }
        }
        checkpoint.checksum = engine_core::canonical_hash(&(
            checkpoint.format,
            &checkpoint.engine,
            &checkpoint.catalog_hash,
            &checkpoint.scene_revision,
            checkpoint.tick,
            checkpoint.seed,
            &checkpoint.scene,
            &checkpoint.resources,
            &checkpoint.events,
        ))
        .unwrap();
        assert!(engine.restore(checkpoint).is_err(), "{case}");
        assert_eq!(engine.snapshot().unwrap(), original, "{case}");
    }
}

#[test]
fn exact_mask_names_do_not_implicitly_mask_descendants() {
    let mut scene = demo::scene();
    component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["output"]["mask"] = json!(["hip"]);
    let mut engine = demo::builder().unwrap().build(scene, 9).unwrap();
    engine
        .step(demo::input(&[("speed", 1.), ("upper", 1.)]))
        .unwrap();
    assert_eq!(
        engine
            .world()
            .get::<Transform>(demo::HIP)
            .unwrap()
            .translation,
        [100.; 3]
    );
    // Hand is a descendant of hip; its local channels still come from locomotion.
    let hand = engine.world().get::<Transform>(demo::HAND).unwrap();
    assert_eq!(hand.translation, [1., 0., 0.]);
    assert_eq!(hand.scale, [1.25; 3]);
    assert_ne!(hand.rotation, [0., 0., 0., 1.]);
}

#[test]
fn untracked_channels_and_constant_layer_endpoints_preserve_exact_pose() {
    let mut scene = demo::scene();
    component(&mut scene, ANIMATION_BLEND_GRAPH)["nodes"]["output"]["weight"] =
        json!({"kind":"constant","value":0});
    let mut engine = demo::builder().unwrap().build(scene, 9).unwrap();
    engine
        .step(demo::input(&[("speed", -1.), ("upper", 1.)]))
        .unwrap();
    assert_eq!(
        engine.world().get::<Transform>(demo::HAND).unwrap(),
        &Transform {
            translation: [1., 0., 0.],
            ..Default::default()
        }
    );
    assert_eq!(state(&engine).weights["move"]["idle"], 1.);
    assert_eq!(state(&engine).weights["output"]["action"], 0.);
    assert!(!state(&engine).sampled_parameters.contains_key("upper"));
}

fn static_additive_scene(
    rest: Transform,
    base: Transform,
    overlay: Transform,
    weight: f32,
) -> engine_model::Scene {
    let mut scene = demo::scene();
    let hand = scene.entities.get_mut(demo::HAND).unwrap();
    hand.components
        .insert("engine.transform3d@1".into(), json!(rest));
    hand.components.get_mut(JOINT).unwrap()["rest"] = json!(rest);
    let clip = |pose: Transform| {
        json!({
            "duration_ticks": 4,
            "tracks": [
                {"joint": "hand", "property": "translation", "keys": [{"tick": 0, "value": pose.translation}]},
                {"joint": "hand", "property": "rotation", "keys": [{"tick": 0, "value": pose.rotation}]},
                {"joint": "hand", "property": "scale", "keys": [{"tick": 0, "value": pose.scale}]}
            ]
        })
    };
    *component(&mut scene, RIG) = json!({"clips": {"base": clip(base), "overlay": clip(overlay)}});
    *component(&mut scene, ANIMATION_BLEND_GRAPH) = json!({
        "root": "output",
        "nodes": {
            "base": {"kind": "clip", "clip": "base"},
            "overlay": {"kind": "clip", "clip": "overlay"},
            "output": {
                "kind": "layer", "base": "base", "overlay": "overlay",
                "mask": ["hand"], "mode": "additive",
                "weight": {"kind": "constant", "value": weight}
            }
        }
    });
    scene
}
fn hand_pose(scene: engine_model::Scene) -> Transform {
    demo::builder()
        .unwrap()
        .build(scene, 9)
        .unwrap()
        .world()
        .get::<Transform>(demo::HAND)
        .unwrap()
        .clone()
}
#[test]
fn additive_translation_scale_and_local_rotation_use_nonidentity_rest() {
    let rest_rotation = glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
    let rest = Transform {
        translation: [2., 3., 4.],
        rotation: rest_rotation.to_array(),
        scale: [2., 4., 8.],
    };
    let base = Transform {
        translation: [10., 20., 30.],
        rotation: glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2).to_array(),
        scale: [3., 6., 12.],
    };
    let overlay = Transform {
        translation: [4., 1., 8.],
        rotation: (rest_rotation * glam::Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))
            .to_array(),
        scale: [4., 2., 16.],
    };
    let scene = static_additive_scene(rest, base, overlay, 0.5);
    let engine = demo::builder().unwrap().build(scene, 9).unwrap();
    let hand = engine.world().get::<Transform>(demo::HAND).unwrap();
    assert_eq!(hand.translation, [11., 19., 32.]);
    assert_eq!(hand.scale, [4.5, 4.5, 18.]);
    // Local +Z first turns 45° about local X, then 90° about base Y. A
    // premultiplied/world-space delta would produce a different direction.
    let direction = glam::Quat::from_array(hand.rotation) * glam::Vec3::Z;
    let expected = glam::Vec3::new(
        std::f32::consts::FRAC_1_SQRT_2,
        -std::f32::consts::FRAC_1_SQRT_2,
        0.,
    );
    assert!((direction - expected).length() < 1e-6, "{direction:?}");
    assert_eq!(state(&engine).weights["output"]["base"], 1.);
    assert_eq!(state(&engine).weights["output"]["overlay"], 0.5);
    assert_eq!(
        engine
            .world()
            .get::<Transform>(demo::HIP)
            .unwrap()
            .translation,
        [0., 1., 0.]
    );
}
#[test]
fn additive_zero_and_neutral_overlays_preserve_base_exactly() {
    let base = Transform {
        translation: [-0., 1.25, -3.5],
        rotation: [0., 0., 0., 0.99999],
        scale: [0.1, 12., 3.],
    };
    let rest = Transform {
        rotation: glam::Quat::from_rotation_y(1.).to_array(),
        scale: [2., 3., 4.],
        ..Default::default()
    };
    let overlay = Transform {
        translation: [42.; 3],
        scale: [100.; 3],
        ..Default::default()
    };
    let zero = hand_pose(static_additive_scene(
        rest.clone(),
        base.clone(),
        overlay,
        0.,
    ));
    // Compare floating-point bits, not only PartialEq (which equates ±0).
    for (actual, expected) in zero
        .translation
        .into_iter()
        .chain(zero.rotation)
        .chain(zero.scale)
        .zip(
            base.translation
                .into_iter()
                .chain(base.rotation)
                .chain(base.scale),
        )
    {
        assert_eq!(actual.to_bits(), expected.to_bits());
    }
    let mut neutral = rest.clone();
    neutral.rotation = neutral.rotation.map(|value| -value);
    assert_eq!(
        hand_pose(static_additive_scene(rest, base.clone(), neutral, 1.)),
        base
    );
}
#[test]
fn additive_antipodal_quaternions_and_half_turn_tie_have_identical_results() {
    for rest_rotation in [
        [0., 0., 0., 1.],
        glam::Quat::from_rotation_z(0.8).to_array(),
    ] {
        for delta in [
            [1., 0., 0., 0.],
            glam::Quat::from_rotation_x(0.7).to_array(),
        ] {
            let rest = Transform {
                rotation: rest_rotation,
                ..Default::default()
            };
            let overlay = Transform {
                rotation: (glam::Quat::from_array(rest_rotation) * glam::Quat::from_array(delta))
                    .to_array(),
                ..Default::default()
            };
            let mut negated = overlay.clone();
            negated.rotation = negated.rotation.map(|v| -v);
            let base = Transform {
                rotation: glam::Quat::from_rotation_y(0.9).to_array(),
                ..Default::default()
            };
            let expected = hand_pose(static_additive_scene(
                rest.clone(),
                base.clone(),
                overlay,
                0.5,
            ));
            assert_eq!(
                hand_pose(static_additive_scene(
                    rest.clone(),
                    base.clone(),
                    negated.clone(),
                    0.5
                )),
                expected
            );
            let mut negative_rest = rest;
            negative_rest.rotation = negative_rest.rotation.map(|v| -v);
            assert_eq!(
                hand_pose(static_additive_scene(negative_rest, base, negated, 0.5)),
                expected
            );
            assert!(expected.rotation.into_iter().all(f32::is_finite));
        }
    }
}
#[test]
fn additive_pose_bounds_reject_amplification_instead_of_clamping() {
    for (rest, base, overlay) in [
        (
            Transform {
                scale: [0.001; 3],
                ..Default::default()
            },
            Transform {
                scale: [1000.; 3],
                ..Default::default()
            },
            Transform {
                scale: [1000.; 3],
                ..Default::default()
            },
        ),
        (
            Transform {
                translation: [-100000.; 3],
                ..Default::default()
            },
            Transform {
                translation: [100000.; 3],
                ..Default::default()
            },
            Transform {
                translation: [100000.; 3],
                ..Default::default()
            },
        ),
        (
            Transform {
                scale: [1000.; 3],
                ..Default::default()
            },
            Transform {
                scale: [0.001; 3],
                ..Default::default()
            },
            Transform {
                scale: [0.001; 3],
                ..Default::default()
            },
        ),
    ] {
        assert!(
            demo::builder()
                .unwrap()
                .build(
                    static_additive_scene(rest.clone(), base.clone(), overlay.clone(), 1.),
                    9
                )
                .is_err()
        );
        assert!(
            demo::builder()
                .unwrap()
                .build(static_additive_scene(rest, base, overlay, 0.), 9)
                .is_ok()
        );
    }
}
#[test]
fn nested_additive_override_pause_and_restore_have_exact_continuation() {
    let mut engine = demo::builder()
        .unwrap()
        .build(demo::additive_scene(), 29)
        .unwrap();
    engine
        .advance(
            7,
            demo::input(&[("speed", 0.7), ("upper", 0.25), ("additive", 0.9)]),
        )
        .unwrap();
    engine.step(demo::input(&[("pause", 1.)])).unwrap();
    let paused = state(&engine).clone();
    engine.advance(3, demo::input(&[("additive", 1.)])).unwrap();
    assert_eq!(state(&engine), &paused);
    let checkpoint =
        serde_json::from_str(&serde_json::to_string(&engine.checkpoint().unwrap()).unwrap())
            .unwrap();
    let finish = |engine: &mut Engine| {
        engine
            .step(demo::input(&[("sample", 1.), ("additive", 0.3)]))
            .unwrap();
        engine
            .step(demo::input(&[("seek", 1.), ("additive", 0.75)]))
            .unwrap();
        engine
            .advance(
                13,
                demo::input(&[
                    ("resume", 1.),
                    ("restart", 1.),
                    ("speed", 0.6),
                    ("upper", 0.8),
                    ("additive", 0.4),
                ]),
            )
            .unwrap();
    };
    finish(&mut engine);
    let expected = engine.snapshot().unwrap();
    engine.restore(checkpoint).unwrap();
    finish(&mut engine);
    assert_eq!(engine.snapshot().unwrap(), expected);
    assert!(engine.world().events().is_empty());
}
#[test]
fn additive_checkpoint_rejects_forged_base_coefficient_and_rotation() {
    let mut engine = demo::builder()
        .unwrap()
        .build(demo::additive_scene(), 29)
        .unwrap();
    engine
        .advance(
            3,
            demo::input(&[("speed", 0.7), ("upper", 0.25), ("additive", 0.6)]),
        )
        .unwrap();
    let original = engine.snapshot().unwrap();
    for change_weight in [true, false] {
        let mut checkpoint = engine.checkpoint().unwrap();
        if change_weight {
            component(&mut checkpoint.scene, ANIMATION_BLEND_STATE)["weights"]["additive_output"]
                ["output"] = json!(0.4);
        } else {
            checkpoint
                .scene
                .entities
                .get_mut(demo::HAND)
                .unwrap()
                .components
                .get_mut("engine.transform3d@1")
                .unwrap()["rotation"] = json!([0, 0, 0, 1]);
        }
        checkpoint.checksum = engine_core::canonical_hash(&(
            checkpoint.format,
            &checkpoint.engine,
            &checkpoint.catalog_hash,
            &checkpoint.scene_revision,
            checkpoint.tick,
            checkpoint.seed,
            &checkpoint.scene,
            &checkpoint.resources,
            &checkpoint.events,
        ))
        .unwrap();
        assert!(engine.restore(checkpoint).is_err());
        assert_eq!(engine.snapshot().unwrap(), original);
    }
}

#[test]
fn malformed_live_inputs_return_errors_before_sampler_or_clock_arithmetic() {
    fn corrupt(
        world: &mut engine_core::EngineWorld,
        context: &engine_core::TickContext,
    ) -> Result<(), String> {
        match (context.input.action("corrupt") * 10.).round() as u32 {
            1 => {
                world
                    .get_mut::<Rig>(demo::ROOT)
                    .unwrap()
                    .clips
                    .get_mut("run")
                    .unwrap()
                    .duration_ticks = 0
            }
            2 => world
                .get_mut::<Rig>(demo::ROOT)
                .unwrap()
                .clips
                .get_mut("run")
                .unwrap()
                .tracks[0]
                .keys
                .clear(),
            3 => {
                world
                    .get_mut::<Rig>(demo::ROOT)
                    .unwrap()
                    .clips
                    .get_mut("run")
                    .unwrap()
                    .tracks[0]
                    .keys[0]
                    .value = vec![1., 2.]
            }
            4 => {
                world
                    .get_mut::<AnimationBlendState>(demo::ROOT)
                    .unwrap()
                    .clips
                    .get_mut("run")
                    .unwrap()
                    .position_ticks = u32::MAX
            }
            5 => world.get_mut::<Joint>(demo::HAND).unwrap().rest.scale = [0.; 3],
            _ => unreachable!(),
        }
        Ok(())
    }
    for (corruption, control) in [
        (0.1, "seek"),
        (0.2, "sample"),
        (0.3, "sample"),
        (0.4, "speed"),
        (0.5, "sample"),
    ] {
        let mut builder = demo::builder().unwrap();
        builder
            .register_action("corrupt", "Deliberately corrupt live data", 0., 1.)
            .unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.corrupt").before("blend_demo.controls"),
                corrupt,
            )
            .unwrap();
        let mut engine = builder.build(demo::additive_scene(), 29).unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.step(demo::input(&[("corrupt", corruption), (control, 1.)]))
        }));
        assert!(result.is_ok(), "corruption {corruption} panicked");
        assert!(
            result.unwrap().is_err(),
            "corruption {corruption} was accepted"
        );
        assert!(
            engine.step(InputState::default()).is_err(),
            "fault must quarantine runtime"
        );
    }
}
