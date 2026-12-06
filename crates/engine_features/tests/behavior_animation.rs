#[path = "../examples/support/behavior_animation.rs"]
mod fixture;
use engine_core::InputState;
use engine_features::*;
use serde_json::json;

#[test]
fn all_three_producers_drive_behaviors_despite_diagnostic_history_overflow() {
    let report = fixture::report().unwrap();
    assert_eq!(report["continued"]["events"].as_array().unwrap().len(), 256);
    let mut run = fixture::engine().unwrap();
    run.step(InputState::default()).unwrap();
    for id in [
        fixture::SPRITE,
        fixture::RIG_OWNER,
        fixture::CONTROLLER,
        fixture::OBSERVER,
    ] {
        assert_eq!(
            run.world().get::<BehaviorState>(id).unwrap().state,
            "waiting"
        );
    }
    run.step(InputState::default()).unwrap();
    for id in [
        fixture::SPRITE,
        fixture::RIG_OWNER,
        fixture::CONTROLLER,
        fixture::OBSERVER,
    ] {
        assert_eq!(
            run.world().get::<BehaviorState>(id).unwrap().state,
            "marked"
        );
    }
    run.step(InputState::default()).unwrap();
    for id in [
        fixture::SPRITE,
        fixture::RIG_OWNER,
        fixture::CONTROLLER,
        fixture::OBSERVER,
    ] {
        assert_eq!(run.world().get::<BehaviorState>(id).unwrap().state, "done");
    }
}
#[test]
fn same_tick_restart_preserves_prior_frame_and_occurrences_expire_while_paused() {
    let mut run = fixture::engine().unwrap();
    run.step(InputState::default()).unwrap();
    run = run
        .edited_candidate(|world| {
            sprite_restart(world, fixture::SPRITE)?;
            sprite_pause(world, fixture::SPRITE)
        })
        .unwrap();
    assert!(animation_occurred(
        run.world(),
        fixture::SPRITE,
        AnimationProducer::Sprite,
        "strike",
        AnimationOccurrenceKind::Marker,
        Some("hit"),
        run.tick()
    ));
    run.step(InputState::default()).unwrap();
    assert_eq!(
        run.world()
            .get::<BehaviorState>(fixture::SPRITE)
            .unwrap()
            .state,
        "marked"
    );
    assert_eq!(
        run.world()
            .get::<BehaviorState>(fixture::OBSERVER)
            .unwrap()
            .state,
        "marked"
    );
    let checkpoint = run.checkpoint().unwrap();
    run.advance(3, InputState::default()).unwrap();
    assert!(!animation_occurred(
        run.world(),
        fixture::SPRITE,
        AnimationProducer::Sprite,
        "strike",
        AnimationOccurrenceKind::Marker,
        Some("start"),
        run.tick()
    ));
    let expected = run.snapshot().unwrap();
    run.restore(checkpoint).unwrap();
    run.advance(3, InputState::default()).unwrap();
    assert_eq!(run.snapshot().unwrap(), expected);
}
#[test]
fn invalid_clip_marker_and_controller_event_authority_fail_before_startup() {
    for (id, capability, args) in [
        (
            fixture::SPRITE,
            "sprite.marker",
            vec![("clip", json!("absent")), ("marker", json!("hit"))],
        ),
        (
            fixture::SPRITE,
            "sprite.marker",
            vec![("clip", json!("strike")), ("marker", json!("absent"))],
        ),
        (
            fixture::CONTROLLER,
            "rig.marker",
            vec![("clip", json!("idle")), ("marker", json!("hit"))],
        ),
    ] {
        let mut scene = fixture::scene();
        scene
            .entities
            .get_mut(id)
            .unwrap()
            .components
            .get_mut(BEHAVIOR)
            .unwrap()["states"][0]["transitions"][0]["conditions"][0] =
            fixture::call(capability, &args);
        assert!(fixture::builder().unwrap().build(scene, 42).is_err());
    }
}
#[test]
fn direct_playback_is_rejected_for_controller_and_standalone_graph_owners() {
    for controller in [true, false] {
        let mut scene = fixture::scene();
        let components = &mut scene
            .entities
            .get_mut(fixture::CONTROLLER)
            .unwrap()
            .components;
        if !controller {
            components.remove(ANIMATION_CONTROLLER);
            components.insert(
                ANIMATION_BLEND_GRAPH.into(),
                json!({"root":"clip","nodes":{"clip":{"kind":"clip","clip":"idle"}}}),
            );
        }
        components.insert(BEHAVIOR.into(),json!({"initial":"play","states":[{"name":"play","enter":[fixture::call("rig.set_clip",&[("clip",json!("strike")),("restart",json!(true)),("fade_ticks",json!(0))])]}]}));
        let error = fixture::builder().unwrap().build(scene, 42).err().unwrap();
        assert!(error.contains("authority"), "{error}");
    }
}
#[test]
fn forged_observation_source_marker_future_frame_or_omission_is_rejected_atomically() {
    let mut run = fixture::engine().unwrap();
    run.step(InputState::default()).unwrap();
    let original = run.snapshot().unwrap();
    for mode in 0..5 {
        let mut checkpoint = run.checkpoint().unwrap();
        let observations = checkpoint
            .scene
            .entities
            .get_mut(fixture::SPRITE)
            .unwrap()
            .components
            .get_mut(ANIMATION_OBSERVATIONS)
            .unwrap();
        match mode {
            0 => observations["streams"]["sprite"]["source_hash"] = json!("0".repeat(64)),
            1 => {
                observations["streams"]["sprite"]["frames"][0]["occurrences"][0]["marker"] =
                    json!("forged")
            }
            2 => observations["streams"]["sprite"]["frames"][0]["tick"] = json!(100),
            3 => observations["streams"] = json!({}),
            _ => {
                let event =
                    observations["streams"]["sprite"]["frames"][0]["occurrences"][0].clone();
                observations["streams"]["sprite"]["frames"][0]["occurrences"]
                    .as_array_mut()
                    .unwrap()
                    .push(event);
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
        assert!(run.restore(checkpoint).is_err(), "mode {mode}");
        assert_eq!(run.snapshot().unwrap(), original);
    }
}
#[test]
fn terminal_play_and_seek_do_not_reemit_completion_and_restart_is_explicit() {
    let mut run = fixture::engine().unwrap();
    run.advance(3, InputState::default()).unwrap();
    run = run
        .edited_candidate(|world| {
            sprite_play(world, fixture::SPRITE)?;
            sprite_seek(world, fixture::SPRITE, 2)
        })
        .unwrap();
    run.step(InputState::default()).unwrap();
    assert!(!animation_occurred(
        run.world(),
        fixture::SPRITE,
        AnimationProducer::Sprite,
        "strike",
        AnimationOccurrenceKind::Finished,
        None,
        run.tick()
    ));
    run = run
        .edited_candidate(|world| sprite_restart(world, fixture::SPRITE))
        .unwrap();
    run.advance(2, InputState::default()).unwrap();
    assert!(animation_occurred(
        run.world(),
        fixture::SPRITE,
        AnimationProducer::Sprite,
        "strike",
        AnimationOccurrenceKind::Finished,
        None,
        run.tick()
    ));
}

#[test]
fn behavior_play_pause_restart_commands_preserve_clock_and_terminal_semantics() {
    for (id, prefix) in [(fixture::SPRITE, "sprite"), (fixture::RIG_OWNER, "rig")] {
        let mut scene = fixture::scene();
        let select = if prefix == "sprite" {
            fixture::call(
                "sprite.set_clip",
                &[("clip", json!("strike")), ("restart", json!(true))],
            )
        } else {
            fixture::call(
                "rig.set_clip",
                &[
                    ("clip", json!("strike")),
                    ("restart", json!(true)),
                    ("fade_ticks", json!(0)),
                ],
            )
        };
        let commands = [
            fixture::call(&format!("{prefix}.pause"), &[]),
            fixture::call(&format!("{prefix}.play"), &[]),
            select,
            fixture::call(&format!("{prefix}.pause"), &[]),
            fixture::call(&format!("{prefix}.restart"), &[]),
        ];
        let mut states = Vec::new();
        for (index, command) in commands.into_iter().enumerate() {
            let trigger = if index == 0 {
                json!({"kind":"after","ticks":fixture::literal(json!(1))})
            } else {
                json!({"kind":"always"})
            };
            states.push(json!({"name":format!("s{index}"),"enter":[command],"transitions":[{"to":format!("s{}",index+1),"trigger":trigger}]}));
        }
        states.push(json!({"name":"s5","transitions":[{"to":"s6","trigger":{"kind":"always"}}]}));
        states.push(json!({"name":"s6","enter":[fixture::call(&format!("{prefix}.play"),&[])]}));
        scene
            .entities
            .get_mut(id)
            .unwrap()
            .components
            .insert(BEHAVIOR.into(), json!({"initial":"s0","states":states}));
        let mut run = fixture::builder().unwrap().build(scene, 42).unwrap();
        for (position, playing) in [
            (0, false),
            (1, true),
            (1, true),
            (1, false),
            (1, true),
            (2, false),
            (2, false),
        ] {
            run.step(InputState::default()).unwrap();
            if prefix == "sprite" {
                let state = run.world().get::<SpriteAnimationState>(id).unwrap();
                assert_eq!((state.position_ticks, state.playing), (position, playing));
            } else {
                let state = run.world().get::<RigState>(id).unwrap();
                assert_eq!((state.position_ticks, state.playing), (position, playing));
            }
        }
        assert!(!animation_occurred(
            run.world(),
            id,
            if prefix == "sprite" {
                AnimationProducer::Sprite
            } else {
                AnimationProducer::Rig
            },
            "strike",
            AnimationOccurrenceKind::Finished,
            None,
            run.tick()
        ));
    }
}
#[test]
fn text_parameters_drive_controller_selection_without_taking_its_playback_authority() {
    let mut scene = fixture::scene();
    let components = &mut scene
        .entities
        .get_mut(fixture::CONTROLLER)
        .unwrap()
        .components;
    components.get_mut(ANIMATION_PARAMETERS).unwrap()["values"]["mood"] = json!("idle");
    components.get_mut(ANIMATION_CONTROLLER).unwrap()["transitions"][0]["conditions"] =
        json!([{"parameter":"mood","op":"eq","value":"attack"}]);
    components.get_mut(BEHAVIOR).unwrap()["states"][0]["enter"] = json!([fixture::call(
        "animation.text",
        &[("name", json!("mood")), ("value", json!("attack"))]
    )]);
    let mut run = fixture::builder().unwrap().build(scene, 42).unwrap();
    run.advance(3, InputState::default()).unwrap();
    assert_eq!(
        run.world()
            .get::<AnimationControllerState>(fixture::CONTROLLER)
            .unwrap()
            .state,
        "strike"
    );
    assert_eq!(
        run.world()
            .get::<BehaviorState>(fixture::CONTROLLER)
            .unwrap()
            .state,
        "done"
    );
}
#[test]
fn loop_occurrences_are_visible_for_one_completed_frame() {
    let mut scene = fixture::scene();
    for entity in scene.entities.values_mut() {
        entity.components.remove(BEHAVIOR);
    }
    let mut run = fixture::builder().unwrap().build(scene, 42).unwrap();
    run.advance(4, InputState::default()).unwrap();
    for (id, producer) in [
        (fixture::SPRITE, AnimationProducer::Sprite),
        (fixture::RIG_OWNER, AnimationProducer::Rig),
    ] {
        assert!(animation_occurred(
            run.world(),
            id,
            producer,
            "idle",
            AnimationOccurrenceKind::Looped,
            None,
            run.tick()
        ));
    }
    run.step(InputState::default()).unwrap();
    for (id, producer) in [
        (fixture::SPRITE, AnimationProducer::Sprite),
        (fixture::RIG_OWNER, AnimationProducer::Rig),
    ] {
        assert!(!animation_occurred(
            run.world(),
            id,
            producer,
            "idle",
            AnimationOccurrenceKind::Looped,
            None,
            run.tick()
        ));
    }
}

#[test]
fn controller_clip_conditions_follow_explicit_event_sources_not_zero_weight_clocks() {
    for capability in ["rig.clip", "rig.finished"] {
        let mut scene = fixture::scene();
        let components = &mut scene
            .entities
            .get_mut(fixture::CONTROLLER)
            .unwrap()
            .components;
        components.get_mut(ANIMATION_PARAMETERS).unwrap()["values"]["gate"] = json!(false);
        components.get_mut(ANIMATION_PARAMETERS).unwrap()["values"]["weight"] = json!(0.0);
        let controller = components.get_mut(ANIMATION_CONTROLLER).unwrap();
        controller["initial"] = json!("strike");
        controller["graphs"]["strike"] = json!({"root":"mix","nodes":{"idle":{"kind":"clip","clip":"idle"},"clip":{"kind":"clip","clip":"strike"},"mix":{"kind":"blend_1d","parameter":"weight","samples":[{"position":0,"node":"idle"},{"position":1,"node":"clip"}]}}});
        controller["states"]["strike"]["events"] = json!({"kind":"sources","sources":[{"leaf":"clip","condition":{"parameter":"gate","op":"eq","value":true}}]});
        components.insert(BEHAVIOR.into(),json!({"initial":"waiting","states":[{"name":"waiting","transitions":[{"to":"admitted","trigger":{"kind":"always"},"conditions":[fixture::call(capability,&[("clip",json!("strike"))])]}]},{"name":"admitted"}]}));
        let mut run = fixture::builder().unwrap().build(scene, 42).unwrap();
        run.advance(3, InputState::default()).unwrap();
        assert_eq!(
            run.world()
                .get::<AnimationBlendState>(fixture::CONTROLLER)
                .unwrap()
                .clips["clip"]
                .position_ticks,
            2
        );
        assert_eq!(
            run.world()
                .get::<BehaviorState>(fixture::CONTROLLER)
                .unwrap()
                .state,
            "waiting"
        );
        run = run
            .edited_candidate(|world| {
                world
                    .get_mut::<AnimationParameters>(fixture::CONTROLLER)
                    .unwrap()
                    .values
                    .insert("gate".into(), AnimationParameter::Bool(true));
                Ok(())
            })
            .unwrap();
        run.step(InputState::default()).unwrap();
        assert_eq!(
            run.world()
                .get::<BehaviorState>(fixture::CONTROLLER)
                .unwrap()
                .state,
            "waiting",
            "conditions use sampled parameter admission"
        );
        run.step(InputState::default()).unwrap();
        assert_eq!(
            run.world()
                .get::<BehaviorState>(fixture::CONTROLLER)
                .unwrap()
                .state,
            "admitted",
            "explicit event-source admission is independent of visual weight"
        );
    }
}

#[test]
fn restarted_rig_discards_observations_older_than_the_previous_tick() {
    let saved = fixture::engine()
        .unwrap()
        .world()
        .get::<AnimationObservations>(fixture::RIG_OWNER)
        .unwrap()
        .clone();
    let mut builder = fixture::builder().unwrap();
    builder
        .register_resource("test.saved_observations@1", saved, |_| Ok(()))
        .unwrap()
        .add_system(
            engine_core::SystemDescriptor::new("test.restart_rig").before("features.rig"),
            |world, context| {
                if context.tick == 4 {
                    let saved = world.resource::<AnimationObservations>().unwrap().clone();
                    world.insert(fixture::RIG_OWNER, saved)?;
                }
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.clone().build(fixture::scene(), 42).unwrap();
    engine.advance(5, InputState::default()).unwrap();
    let ticks = |engine: &engine_core::Engine| {
        engine
            .world()
            .get::<AnimationObservations>(fixture::RIG_OWNER)
            .unwrap()
            .streams[&AnimationProducer::Rig]
            .frames
            .iter()
            .map(|frame| frame.tick)
            .collect::<Vec<_>>()
    };
    assert_eq!(ticks(&engine), [4]);
    let mut restored = builder
        .restore_checkpoint(fixture::scene(), engine.checkpoint().unwrap())
        .unwrap();
    engine.step(InputState::default()).unwrap();
    restored.step(InputState::default()).unwrap();
    assert_eq!(ticks(&engine), [4, 5]);
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
}

#[test]
fn zero_delta_admission_preserves_retained_sprite_rig_and_controller_observations() {
    let mut run = fixture::engine().unwrap();
    run.advance(3, InputState::default()).unwrap();
    let before = run.snapshot().unwrap();
    let candidate = run.edited_candidate(|_| Ok(())).unwrap();
    for id in [fixture::SPRITE, fixture::RIG_OWNER, fixture::CONTROLLER] {
        assert_eq!(
            candidate.world().get::<AnimationObservations>(id),
            run.world().get::<AnimationObservations>(id)
        );
    }
    assert_eq!(candidate.snapshot().unwrap(), before);
}

#[test]
fn shared_observation_decoding_keeps_each_owners_producer_and_parse_errors() {
    let mut scene = fixture::scene();
    scene.entities.retain(|id, _| id == fixture::SPRITE);
    let owner = scene.entities.get_mut(fixture::SPRITE).unwrap();
    owner.parent = None;
    owner.components.clear();
    owner.components.insert(
        ANIMATION_OBSERVATIONS.into(),
        json!({
            "streams": {"sprite": {"source_hash": "0".repeat(64),
                "frames": [{"tick": 0, "occurrences": []}]}}
        }),
    );
    let second = owner.clone();
    scene.entities.insert(fixture::OBSERVER.into(), second);
    let builder = fixture::builder().unwrap();
    let errors = scene.validate_with_registry(builder.model_registry());
    assert_eq!(errors.len(), 2);
    for (error, id) in errors.iter().zip(scene.entities.keys()) {
        assert_eq!(error.code, "animation_observations");
        assert_eq!(error.message, "Animation observation producer is missing");
        assert_eq!(
            error.path,
            format!("/entities/{id}/components/{ANIMATION_OBSERVATIONS}")
        );
    }
    let producer = fixture::scene().entities[fixture::SPRITE].clone();
    for name in ["engine.transform3d@1", "engine.sprite@1", SPRITE_ANIMATION] {
        scene
            .entities
            .get_mut(fixture::SPRITE)
            .unwrap()
            .components
            .insert(name.into(), producer.components[name].clone());
    }
    let errors = scene.validate_with_registry(builder.model_registry());
    assert_eq!(
        errors.len(),
        1,
        "Only the owner without its producer must fail"
    );
    assert_eq!(
        errors[0].path,
        format!(
            "/entities/{}/components/{ANIMATION_OBSERVATIONS}",
            fixture::OBSERVER
        )
    );
    for entity in scene.entities.values_mut() {
        entity
            .components
            .insert(ANIMATION_OBSERVATIONS.into(), json!({"streams": false}));
    }
    let errors = scene.validate_with_registry(builder.model_registry());
    assert_eq!(
        errors.len(),
        4,
        "Both component and cross-validation retain parse diagnostics"
    );
    for (index, error) in errors.iter().enumerate() {
        assert_eq!(
            error.code,
            if index < 2 {
                "invalid_component"
            } else {
                "animation_observations"
            }
        );
        assert_eq!(
            error.message,
            "invalid type: boolean `false`, expected a map"
        );
        let id = scene.entities.keys().nth(index % 2).unwrap();
        assert_eq!(
            error.path,
            format!("/entities/{id}/components/{ANIMATION_OBSERVATIONS}")
        );
    }
}
