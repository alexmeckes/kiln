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
                scene.entities.get_mut(demo::ROOT).unwrap().components.insert(ANIMATION_MACHINE.into(),json!({"initial":"idle","states":{"idle":{"clip":"idle"}},"transitions":[],"blend_ticks":0}));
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
                    json!("additive")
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
