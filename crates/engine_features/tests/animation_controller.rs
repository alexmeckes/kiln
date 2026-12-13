// Shared independent fixture exports additional tape helpers used by conformance.
#[allow(dead_code)]
#[path = "../examples/support/controller_conformance.rs"]
mod fixture;
use engine_core::{EngineBuilder, InputState, SystemDescriptor, Transform};
use engine_features::*;
use glam::{Quat, Vec3};
use serde_json::json;

#[test]
fn live_fades_continue_outgoing_clocks_and_only_destination_emits_motion_and_events() {
    let mut live = fixture::builder()
        .unwrap()
        .build(fixture::live_scene(), 43)
        .unwrap();
    let mut frozen_scene = fixture::live_scene();
    for transition in frozen_scene
        .entities
        .get_mut(fixture::OWNER)
        .unwrap()
        .components
        .get_mut(ANIMATION_CONTROLLER)
        .unwrap()["transitions"]
        .as_array_mut()
        .unwrap()
    {
        transition["fade_mode"] = json!("frozen");
    }
    let mut frozen = fixture::builder().unwrap().build(frozen_scene, 43).unwrap();
    for engine in [&mut live, &mut frozen] {
        engine.advance(2, fixture::input(&[("speed", 1.)])).unwrap();
        engine
            .advance(2, fixture::input(&[("mode", 1.), ("speed", 1.)]))
            .unwrap();
    }
    let state = live
        .world()
        .get::<AnimationControllerState>(fixture::OWNER)
        .unwrap();
    let source = state.fade.as_ref().unwrap().live.as_ref().unwrap();
    assert_eq!(source.blend.clips["short"].position_ticks, 0);
    assert_eq!(source.blend.clips["short"].cycles, 1);
    assert_eq!(
        state.events,
        frozen
            .world()
            .get::<AnimationControllerState>(fixture::OWNER)
            .unwrap()
            .events
    );
    assert_eq!(
        live.world().get::<RootMotionState>(fixture::OWNER),
        frozen.world().get::<RootMotionState>(fixture::OWNER)
    );
    assert_ne!(
        live.world().get::<Transform>(fixture::UPPER),
        frozen.world().get::<Transform>(fixture::UPPER)
    );
}

#[test]
fn live_interruption_pause_sample_seek_and_save_continuation_are_exact() {
    let scene = fixture::live_scene();
    let mut engine = fixture::builder()
        .unwrap()
        .build(scene.clone(), 43)
        .unwrap();
    for input in fixture::tape() {
        engine.step(input).unwrap();
        let checkpoint =
            serde_json::from_str(&serde_json::to_string(&engine.checkpoint().unwrap()).unwrap())
                .unwrap();
        let mut restored = fixture::builder()
            .unwrap()
            .build(scene.clone(), 43)
            .unwrap();
        restored.restore(checkpoint).unwrap();
        assert_eq!(restored.snapshot().unwrap(), engine.snapshot().unwrap());
        let snapshot = engine
            .world()
            .get::<AnimationControllerState>(fixture::OWNER)
            .unwrap();
        if !engine
            .world()
            .get::<AnimationBlendState>(fixture::OWNER)
            .unwrap()
            .playing
        {
            let before = snapshot.fade.clone();
            restored.step(fixture::input(&[("mode", -1.)])).unwrap();
            assert_eq!(
                restored
                    .world()
                    .get::<AnimationControllerState>(fixture::OWNER)
                    .unwrap()
                    .fade,
                before
            );
        }
    }
}

#[test]
fn live_fades_reject_excess_interruption_history_instead_of_freezing_silently() {
    let mut engine = fixture::builder()
        .unwrap()
        .build(fixture::live_scene(), 43)
        .unwrap();
    for mode in [1., -1., 0., 1.] {
        engine.step(fixture::input(&[("mode", mode)])).unwrap();
    }
    assert!(engine.step(fixture::input(&[("mode", -1.)])).is_err());
}

#[test]
fn live_source_clock_corruption_is_rejected_on_restore() {
    let mut engine = fixture::builder()
        .unwrap()
        .build(fixture::live_scene(), 43)
        .unwrap();
    engine.step(fixture::input(&[("mode", 1.)])).unwrap();
    let mut checkpoint = engine.checkpoint().unwrap();
    checkpoint
        .scene
        .entities
        .get_mut(fixture::OWNER)
        .unwrap()
        .components
        .get_mut(ANIMATION_CONTROLLER_STATE)
        .unwrap()["fade"]["live"]["blend"]["clips"]["short"]["position_ticks"] = json!(3);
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
}

#[test]
fn matching_current_state_blocks_lower_priority_fallback_and_explains_false_conditions() {
    let mut scene = fixture::scene();
    let c = &mut scene
        .entities
        .get_mut(fixture::OWNER)
        .unwrap()
        .components
        .get_mut(ANIMATION_CONTROLLER)
        .unwrap();
    c["transitions"].as_array_mut().unwrap().push(json!({"from":"*","to":"move","priority":-1,"conditions":[],"blend_ticks":0,"sync":{"kind":"restart"}}));
    let mut engine = fixture::builder().unwrap().build(scene, 43).unwrap();
    engine.advance(8, fixture::input(&[("mode", 1.)])).unwrap();
    let state = engine
        .world()
        .get::<AnimationControllerState>(fixture::OWNER)
        .unwrap();
    assert_eq!(state.state, "action");
    assert_eq!(state.decision.selected, Some(0));
    assert!(!state.decision.taken);
    assert_eq!(state.decision.matched, vec![0, 3]);
    assert_eq!(state.decision.condition_results[&0], vec![true]);
    assert_eq!(state.decision.condition_results[&1], vec![false]);
    assert!(!state.decision.condition_results.contains_key(&2));
    assert!(
        state
            .decision
            .reason
            .contains("lower priorities suppressed")
    );
}

#[test]
fn synchronized_curved_yaw_composes_travel_in_the_interval_start_frame() {
    let mut scene = fixture::scene();
    let clip = &mut scene
        .entities
        .get_mut(fixture::OWNER)
        .unwrap()
        .components
        .get_mut(RIG)
        .unwrap()["clips"]["long"];
    clip["tracks"] = json!([
        {"joint":"hip","property":"translation","keys":[{"tick":0,"value":[0,0,0]},{"tick":12,"value":[1.2,0,-1.2]}]},
        {"joint":"hip","property":"rotation","keys":[{"tick":0,"value":Quat::from_rotation_y(0.4).to_array()},{"tick":12,"value":Quat::from_rotation_y(1.6).to_array()}]}
    ]);
    let mut engine = fixture::builder().unwrap().build(scene, 43).unwrap();
    engine.step(fixture::input(&[("speed", 1.)])).unwrap();
    let output = engine
        .world()
        .get::<RootMotionState>(fixture::OWNER)
        .unwrap();
    let expected = Quat::from_rotation_y(-0.4) * Vec3::new(0.3, 0., -0.3);
    assert!(
        (Vec3::from_array(output.delta) - expected).length() < 1e-6,
        "{:?} vs {expected:?}",
        output.delta
    );
    assert!(output.delta_yaw > 0.28 && output.delta_yaw < 0.31);
    assert_eq!(
        engine
            .world()
            .get::<Transform>(fixture::OWNER)
            .unwrap()
            .translation,
        output.delta
    );
    let checkpoint = engine.checkpoint().unwrap();
    engine.advance(9, fixture::input(&[("speed", 1.)])).unwrap();
    let expected = engine.snapshot().unwrap();
    engine.restore(checkpoint).unwrap();
    engine.advance(9, fixture::input(&[("speed", 1.)])).unwrap();
    assert_eq!(engine.snapshot().unwrap(), expected);
}

#[test]
fn short_follower_can_hold_for_a_tick_without_emitting_motion_or_events() {
    let mut scene = fixture::scene();
    let clip = &mut scene
        .entities
        .get_mut(fixture::OWNER)
        .unwrap()
        .components
        .get_mut(RIG)
        .unwrap()["clips"]["long"];
    clip["duration_ticks"] = json!(2);
    clip["tracks"][0]["keys"][1]["tick"] = json!(2);
    clip["markers"] = json!([]);
    let mut engine = fixture::builder().unwrap().build(scene, 43).unwrap();
    engine.step(fixture::input(&[("speed", 1.)])).unwrap();
    let clock = &engine
        .world()
        .get::<AnimationBlendState>(fixture::OWNER)
        .unwrap()
        .clips["long"];
    assert_eq!(clock.position_ticks, 0);
    assert_eq!(
        engine
            .world()
            .get::<RootMotionState>(fixture::OWNER)
            .unwrap()
            .delta,
        [0.; 3]
    );
    assert!(
        engine
            .world()
            .get::<AnimationControllerState>(fixture::OWNER)
            .unwrap()
            .events
            .is_empty()
    );
}

#[test]
fn bounds_and_exclusive_authority_are_rejected_by_authoring() {
    for case in [
        "graphs",
        "states",
        "transitions",
        "groups",
        "ratio",
        "cycle",
        "legacy",
        "missing_events",
    ] {
        let mut scene = fixture::scene();
        let components = &mut scene.entities.get_mut(fixture::OWNER).unwrap().components;
        let mut controller = components[ANIMATION_CONTROLLER].clone();
        match case {
            "graphs" => {
                for index in 0..17 {
                    let graph = controller["graphs"]["action"].clone();
                    controller["graphs"][format!("graph{index}")] = graph;
                }
            }
            "states" => {
                for index in 0..33 {
                    let node = controller["states"]["action"].clone();
                    controller["states"][format!("state{index}")] = node;
                }
            }
            "transitions" => {
                let value = controller["transitions"][0].clone();
                controller["transitions"] = json!(vec![value; 129]);
            }
            "groups" => {
                let group = controller["states"]["move"]["sync_groups"][0].clone();
                controller["states"]["move"]["sync_groups"] = json!([group.clone(), group]);
            }
            "ratio" => {
                components.get_mut(RIG).unwrap()["clips"]["long"]["duration_ticks"] = json!(65);
                components.get_mut(RIG).unwrap()["clips"]["long"]["tracks"][0]["keys"][1]["tick"] =
                    json!(65);
            }
            "cycle" => {
                controller["graphs"]["gait"]["nodes"]["mix"]["samples"][0]["node"] = json!("mix")
            }
            "legacy" => {
                components.insert(
                    ANIMATION_BLEND_GRAPH.into(),
                    controller["graphs"]["action"].clone(),
                );
            }
            _ => {
                controller["states"]["move"]
                    .as_object_mut()
                    .unwrap()
                    .remove("events");
            }
        }
        components.insert(ANIMATION_CONTROLLER.into(), controller);
        let builder = fixture::builder().unwrap();
        assert!(
            !scene
                .validate_with_registry(builder.model_registry())
                .is_empty(),
            "{case}"
        );
        assert!(builder.build(scene, 43).is_err(), "{case}");
    }
}

#[test]
fn direct_graph_and_rig_controls_cannot_bypass_controller_authority() {
    let mut builder = fixture::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.controller_authority").before("controller_probe.controls"),
            |world, _| {
                assert!(pause_blend_graph(world, fixture::OWNER).is_err());
                assert!(seek_blend_graph(world, fixture::OWNER, 2).is_err());
                assert!(reset_blend_graph(world, fixture::OWNER).is_err());
                assert!(play_rig(world, fixture::OWNER, "short", 0).is_err());
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(fixture::scene(), 43).unwrap();
    engine.step(InputState::default()).unwrap();
}

#[test]
fn late_controller_group_has_exact_pending_checkpoint_then_initializes() {
    let definition = fixture::scene();
    let mut empty = definition;
    empty.entities.clear();
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin).unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.late_controller").after("features.animation_blend"),
            |world, context| {
                if context.tick == 0 {
                    world.spawn_batch(fixture::scene().entities)?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(empty, 43).unwrap();
    engine.step(InputState::default()).unwrap();
    assert!(
        engine
            .world()
            .get::<AnimationControllerState>(fixture::OWNER)
            .is_none()
    );
    let checkpoint = engine.checkpoint().unwrap();
    engine.step(InputState::default()).unwrap();
    let expected = engine.snapshot().unwrap();
    engine.restore(checkpoint).unwrap();
    engine.step(InputState::default()).unwrap();
    assert_eq!(engine.snapshot().unwrap(), expected);
}

#[test]
fn malformed_live_clip_fails_before_sync_arithmetic_and_quarantines() {
    let mut builder = fixture::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.zero_duration").before("controller_probe.controls"),
            |world, context| {
                if context.tick == 0 {
                    return Ok(());
                }
                world
                    .get_mut::<Rig>(fixture::OWNER)
                    .unwrap()
                    .clips
                    .get_mut("short")
                    .unwrap()
                    .duration_ticks = 0;
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(fixture::scene(), 43).unwrap();
    engine.step(InputState::default()).unwrap();
    engine.checkpoint().unwrap();
    assert!(engine.step(InputState::default()).is_err());
    assert!(engine.checkpoint().is_err());
}

#[test]
fn explicit_blended_event_sources_gate_and_deduplicate_without_pose_weight_heuristics() {
    for deduplicate in [false, true] {
        let mut scene = fixture::scene();
        scene
            .entities
            .get_mut(fixture::OWNER)
            .unwrap()
            .components
            .get_mut(ANIMATION_CONTROLLER)
            .unwrap()["states"]["move"]["events"] = json!({
            "kind":"sources","deduplicate_markers":deduplicate,
            "sources":[{"leaf":"short","condition":null},{"leaf":"long","condition":{"parameter":"speed","op":"gt","value":0.5}}]
        });
        let mut e = fixture::builder()
            .unwrap()
            .build(scene.clone(), 23)
            .unwrap();
        e.advance(2, fixture::input(&[("speed", 1.)])).unwrap();
        let state = e
            .world()
            .get::<AnimationControllerState>(fixture::OWNER)
            .unwrap();
        let steps: Vec<_> = state
            .events
            .iter()
            .filter(|e| e.marker.as_deref() == Some("footstep"))
            .map(|e| e.leaf.as_str())
            .collect();
        assert_eq!(
            steps,
            if deduplicate {
                vec!["short"]
            } else {
                vec!["short", "long"]
            }
        );
        let checkpoint = e.checkpoint().unwrap();
        let mut restored = fixture::builder()
            .unwrap()
            .restore_checkpoint(scene, checkpoint)
            .unwrap();
        for _ in 0..12 {
            e.step(fixture::input(&[("speed", 0.)])).unwrap();
            restored.step(fixture::input(&[("speed", 0.)])).unwrap();
            assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
            assert!(
                e.world()
                    .get::<AnimationControllerState>(fixture::OWNER)
                    .unwrap()
                    .events
                    .iter()
                    .all(|event| event.leaf == "short")
            );
        }
    }
}

#[test]
fn restore_checks_saved_parameters_for_inactive_controller_graphs() {
    let mut scene = fixture::scene();
    scene
        .entities
        .get_mut(fixture::OWNER)
        .unwrap()
        .components
        .get_mut(ANIMATION_CONTROLLER)
        .unwrap()["initial"] = json!("action");
    let mut engine = fixture::builder().unwrap().build(scene, 43).unwrap();
    let mut checkpoint = engine.checkpoint().unwrap();
    let components = &mut checkpoint
        .scene
        .entities
        .get_mut(fixture::OWNER)
        .unwrap()
        .components;
    assert_eq!(components[ANIMATION_CONTROLLER_STATE]["state"], "action");
    assert!(components[ANIMATION_PARAMETERS]["values"]["speed"].is_number());
    // Only the inactive gait graph reads speed. The current input still has it.
    assert!(
        components.get_mut(ANIMATION_CONTROLLER_STATE).unwrap()["sampled_parameters"]["values"]
            .as_object_mut()
            .unwrap()
            .remove("speed")
            .is_some()
    );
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
    let error = engine.restore(checkpoint).unwrap_err();
    assert!(error.contains("Blend parameter speed"), "{error}");
}

#[test]
fn partial_controller_initialization_reports_invalid_definitions_first() {
    let mut builder = fixture::builder().unwrap();
    builder
        .add_system(
            SystemDescriptor::new("test.partial_controller").before("controller_probe.controls"),
            |world, _| {
                assert!(world.remove_component::<AnimationBlendState>(fixture::OWNER)?);
                assert!(world.remove_component::<AnimationParameters>(fixture::OWNER)?);
                sample_animation_controller(world, fixture::OWNER)
            },
        )
        .unwrap();
    let mut engine = builder.build(fixture::scene(), 43).unwrap();
    let error = engine.step(InputState::default()).unwrap_err();
    assert!(error.contains("Controller requires parameters"), "{error}");
}
