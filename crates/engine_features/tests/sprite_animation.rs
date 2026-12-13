#[path = "../examples/support/sprite_animation.rs"]
mod demo;
use engine_core::{Engine, InputState, Sprite};
use engine_features::*;
use serde_json::json;
fn engine() -> Engine {
    demo::builder().unwrap().build(demo::scene(), 7).unwrap()
}
fn state(engine: &Engine) -> &SpriteAnimationState {
    engine
        .world()
        .get::<SpriteAnimationState>(demo::ACTOR)
        .unwrap()
}
fn checksum(cp: &mut engine_core::Checkpoint) {
    cp.checksum = engine_core::canonical_hash(&(
        cp.format,
        &cp.engine,
        &cp.catalog_hash,
        &cp.scene_revision,
        cp.tick,
        cp.seed,
        &cp.scene,
        &cp.resources,
        &cp.events,
    ))
    .unwrap();
}
#[test]
fn frame_boundaries_pivots_flips_and_loops_are_exact_without_authored_mutation() {
    let mut run = engine();
    let authored = run.world().get::<Sprite>(demo::ACTOR).unwrap().clone();
    assert_eq!(run.presentation()[0].id, demo::ACTOR);
    assert_eq!(
        run.presentation()[0].sprite.as_ref().unwrap().anchor,
        [0.25, 0.]
    );
    run.advance(2, InputState::default()).unwrap();
    let sprite = run.presentation()[0].sprite.clone().unwrap();
    assert_eq!(sprite.uv_rect, [0.25, 0., 0.75, 0.5]);
    assert_eq!(sprite.anchor, [0.75, 0.25]);
    assert_eq!(sprite.size, [3., 2.]);
    assert!(sprite.flip_x);
    assert_eq!(run.world().get::<Sprite>(demo::ACTOR), Some(&authored));
    run.advance(3, InputState::default()).unwrap();
    assert_eq!((state(&run).position_ticks, state(&run).cycles), (0, 1));
    let snapshot = run.snapshot().unwrap();
    assert!(
        snapshot
            .events
            .iter()
            .any(|event| event.kind == "sprite.loop")
    );
    assert!(
        snapshot
            .events
            .iter()
            .any(|event| event.kind == "sprite.marker" && event.message.contains("left"))
    );
}
#[test]
fn controls_retain_clocks_and_do_not_restart_unchanged_clips() {
    let mut run = engine();
    run.advance(2, InputState::default()).unwrap();
    run.step(demo::input("walk")).unwrap();
    assert_eq!(state(&run).position_ticks, 3);
    run.step(demo::input("pause")).unwrap();
    assert_eq!(state(&run).position_ticks, 3);
    assert!(!state(&run).playing);
    run.step(demo::input("flip")).unwrap();
    assert_eq!(state(&run).position_ticks, 3);
    let sprite = run.presentation()[0].sprite.clone().unwrap();
    assert!(!sprite.flip_x);
    assert!(sprite.flip_y);
    run.step(demo::input("seek")).unwrap();
    assert_eq!(state(&run).position_ticks, 2);
    assert!(!state(&run).playing);
    assert!(
        run.snapshot()
            .unwrap()
            .events
            .iter()
            .all(|event| event.tick + 1 != run.tick() || !event.kind.starts_with("sprite."))
    );
    run.step(demo::input("play")).unwrap();
    assert_eq!(state(&run).position_ticks, 3);
}
#[test]
fn nonloop_completion_holds_last_frame_once_and_restart_replays() {
    let mut run = engine();
    run.step(demo::input("attack")).unwrap();
    run.advance(2, InputState::default()).unwrap();
    assert_eq!(state(&run).position_ticks, 3);
    assert!(!state(&run).playing);
    assert!(
        run.snapshot()
            .unwrap()
            .events
            .iter()
            .any(|e| e.kind == "sprite.finished")
    );
    run.step(demo::input("play")).unwrap();
    assert!(!state(&run).playing);
    assert!(
        run.snapshot()
            .unwrap()
            .events
            .iter()
            .all(|event| event.tick + 1 != run.tick() || !event.kind.starts_with("sprite."))
    );
    run.step(demo::input("restart")).unwrap();
    assert!(state(&run).playing);
    assert_eq!(state(&run).position_ticks, 1);
}
#[test]
fn save_continuation_is_complete_and_invalid_restores_are_rejected_atomically() {
    let mut run = engine();
    run.advance(8, InputState::default()).unwrap();
    run.step(demo::input("flip")).unwrap();
    let cp = run.checkpoint().unwrap();
    run.advance(17, InputState::default()).unwrap();
    let expected = run.snapshot().unwrap();
    run.restore(cp.clone()).unwrap();
    run.advance(17, InputState::default()).unwrap();
    assert_eq!(run.snapshot().unwrap(), expected);
    for (field, value) in [
        ("source_hash", json!("b".repeat(64))),
        ("clip", json!("missing")),
        ("position_ticks", json!(5)),
        ("cycles", json!(1000)),
    ] {
        let mut bad = cp.clone();
        bad.scene
            .entities
            .get_mut(demo::ACTOR)
            .unwrap()
            .components
            .get_mut(SPRITE_ANIMATION_STATE)
            .unwrap()[field] = value;
        checksum(&mut bad);
        let before = run.snapshot().unwrap();
        assert!(run.restore(bad).is_err());
        assert_eq!(run.snapshot().unwrap(), before);
    }
}
#[test]
fn authoring_projection_and_preview_do_not_start_or_mutate_the_game() {
    let original = demo::scene();
    let before = original.clone();
    let preview = preview_sprite_animation(&original, demo::ACTOR, Some("attack"), 2).unwrap();
    assert_eq!(original, before);
    assert_eq!(preview.frame, "idle");
    assert_eq!(preview.state.clip, "attack");
    let components = &preview.scene.entities[demo::ACTOR].components;
    assert!(!components.contains_key(SPRITE_ANIMATION));
    assert!(!components.contains_key(SPRITE_ANIMATION_STATE));
    assert_eq!(preview.presentation[0].translation, [2., 3., 0.]);
    let run = demo::builder()
        .unwrap()
        .for_preview()
        .build(original, 0)
        .unwrap();
    assert!(
        run.world()
            .get::<SpriteAnimationState>(demo::ACTOR)
            .is_none()
    );
    assert_eq!(
        run.presentation()[0].sprite.as_ref().unwrap().anchor,
        [0.25, 0.]
    );
    assert!(preview_sprite_animation(&before, demo::ACTOR, None, 601).is_err());
}
#[test]
fn source_and_dependency_validation_are_bounded() {
    let mut source = demo::source();
    source.clips.get_mut("walk").unwrap().frames[0].duration_ticks = 0;
    assert!(validate_sprite_animation(&source).is_err());
    source = demo::source();
    source.frames.get_mut("idle").unwrap().uv_rect = [0.4, 0., 0.2, 1.];
    assert!(validate_sprite_animation(&source).is_err());
    source = demo::source();
    source.clips.get_mut("walk").unwrap().frames[0].frame = "missing".into();
    assert!(validate_sprite_animation(&source).is_err());
    let mut scene = demo::scene();
    scene
        .entities
        .get_mut(demo::ACTOR)
        .unwrap()
        .components
        .remove("engine.sprite@1");
    assert!(demo::builder().unwrap().build(scene, 0).is_err());
}

#[test]
fn malformed_new_source_returns_an_error_and_quarantines_instead_of_panicking() {
    fn spawn_invalid(
        world: &mut engine_core::EngineWorld,
        _: &engine_core::TickContext,
    ) -> Result<(), String> {
        let entity = demo::scene().entities.remove(demo::ACTOR).unwrap();
        world.spawn(demo::ACTOR, entity)?;
        world
            .get_mut::<SpriteAnimation>(demo::ACTOR)
            .unwrap()
            .initial_clip = "missing".into();
        Ok(())
    }
    let mut scene = demo::scene();
    scene.entities.remove(demo::ACTOR);
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            engine_core::SystemDescriptor::new("sprite_fixture.invalid_spawn")
                .before("features.sprite_animation"),
            spawn_invalid,
        )
        .unwrap();
    let mut run = builder.build(scene, 0).unwrap();
    let error = run.step(InputState::default()).unwrap_err();
    assert!(error.contains("initial_clip"));
    assert!(
        run.step(InputState::default())
            .unwrap_err()
            .contains("faulted")
    );
}

#[test]
fn equal_source_reuse_still_checks_each_actor_and_detects_source_changes() {
    const SECOND: &str = "99000000-0000-4000-8000-000000000003";
    fn corrupt(
        world: &mut engine_core::EngineWorld,
        context: &engine_core::TickContext,
    ) -> Result<(), String> {
        if context.input.action("bad_source") > 0. {
            world
                .get_mut::<SpriteAnimation>(SECOND)
                .unwrap()
                .frames
                .get_mut("idle")
                .unwrap()
                .pivot = [0.5, 0.5];
        } else {
            world.get_mut::<SpriteAnimationState>(SECOND).unwrap().clip = "missing".into();
        }
        Ok(())
    }
    for action in ["bad_source", "bad_state"] {
        let mut scene = demo::scene();
        scene
            .entities
            .insert(SECOND.into(), scene.entities[demo::ACTOR].clone());
        let mut builder = demo::builder().unwrap();
        builder
            .register_action("bad_source", "Corrupt source fixture", 0., 1.)
            .unwrap();
        builder
            .register_action("bad_state", "Corrupt state fixture", 0., 1.)
            .unwrap();
        builder
            .add_system(
                engine_core::SystemDescriptor::new("sprite_fixture.corrupt")
                    .before("features.sprite_animation"),
                corrupt,
            )
            .unwrap();
        let mut run = builder.build(scene, 0).unwrap();
        let error = run.step(demo::input(action)).unwrap_err();
        assert!(
            error.contains(if action == "bad_source" {
                "source changed"
            } else {
                "missing clip"
            }),
            "{error}"
        );
    }
}

#[test]
fn frame_geometry_keeps_sprite_bounds_and_error_precedence() {
    let size_error = "2D dimensions must be finite within [0.001,1000]";
    let anchor_error = "Sprite anchor must be within [0,1]";
    let uv_error = "UV rectangle must be [left,top,right,bottom] within [0,1] with positive area";
    let unit = [1., 1.];
    let anchor = [0.5, 0.5];
    let uv = [0., 0., 1., 1.];
    for (size, pivot, rect, error) in [
        ([0.001, 1000.], [-0.0, 1.], [-0.0, 0., 1., 1.], None),
        ([0., 1.], [-1., 0.], [0.; 4], Some(size_error)),
        ([1001., 1.], anchor, uv, Some(size_error)),
        ([f32::NAN, 1.], anchor, uv, Some(size_error)),
        ([f32::INFINITY, 1.], anchor, uv, Some(size_error)),
        (unit, [-0.001, 0.], [0.; 4], Some(anchor_error)),
        (unit, [1.001, 0.], uv, Some(anchor_error)),
        (unit, [f32::NAN, 0.], uv, Some(anchor_error)),
        (unit, anchor, [0.; 4], Some(uv_error)),
        (unit, anchor, [0., 0., 1.001, 1.], Some(uv_error)),
        (unit, anchor, [0., 0., f32::NAN, 1.], Some(uv_error)),
    ] {
        let sprite = engine_model::Sprite {
            texture: "0".repeat(64),
            size,
            anchor: pivot,
            uv_rect: rect,
            ..Default::default()
        };
        assert_eq!(
            sprite.validate(),
            error.map_or(Ok(()), |message| Err(message.into()))
        );
        let mut source = demo::source();
        let frame = source.frames.get_mut("idle").unwrap();
        frame.size = Some(size);
        frame.pivot = pivot;
        frame.uv_rect = rect;
        assert_eq!(
            validate_sprite_animation(&source),
            error.map_or(Ok(()), |message| Err(format!("Frame idle: {message}")))
        );
    }
    let invalid_sprite = engine_model::Sprite {
        size: [0.; 2],
        ..Default::default()
    };
    assert_eq!(
        invalid_sprite.validate().unwrap_err(),
        "Texture must be a lowercase SHA256 content ID"
    );
}

#[test]
fn runtime_validation_matches_json_for_finite_and_nonfinite_mutations() {
    fn compare(
        world: &mut engine_core::EngineWorld,
        _: &engine_core::TickContext,
    ) -> Result<(), String> {
        let registry = demo::builder()?.model_registry().clone();
        let original = world.get::<SpriteAnimation>(demo::ACTOR).unwrap().clone();
        let frame = original.frames.keys().next().unwrap().clone();
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, -0.0, 0.5] {
            world
                .get_mut::<SpriteAnimation>(demo::ACTOR)
                .unwrap()
                .frames
                .get_mut(&frame)
                .unwrap()
                .pivot[0] = value;
            let errors = world.scene()?.validate_with_registry(&registry);
            let expected = if errors.is_empty() {
                Ok(())
            } else {
                Err(serde_json::to_string(&errors).unwrap())
            };
            assert_eq!(
                world.validate(),
                expected,
                "Exact diagnostics for pivot {value}"
            );
        }
        *world.get_mut::<SpriteAnimation>(demo::ACTOR).unwrap() = original;
        Ok(())
    }
    let mut builder = demo::builder().unwrap();
    builder
        .add_system(
            engine_core::SystemDescriptor::new("test.validation_equivalence"),
            compare,
        )
        .unwrap();
    let mut run = builder.build(demo::scene(), 7).unwrap();
    run.step(InputState::default()).unwrap();
}

#[test]
fn gated_feature_modifiers_skip_plain_moving_sprites_and_partition_mixed_worlds() {
    use engine_core::{EngineBuilder, PresentationMode, SystemDescriptor, Transform};
    use engine_features::FeaturesPlugin;
    use engine_model::{EntityDef, Scene, Sprite};
    use std::collections::BTreeMap;

    let texture = "a".repeat(64);
    let plain_ids: Vec<String> = (0..10)
        .map(|i| format!("9a000000-0000-4000-8000-{i:012}"))
        .collect();

    let make_plain_entities = || -> BTreeMap<String, EntityDef> {
        plain_ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                (
                    id.clone(),
                    EntityDef {
                        label: format!("Plain sprite {i}"),
                        parent: None,
                        components: BTreeMap::from([
                            (
                                "engine.transform3d@1".into(),
                                serde_json::to_value(Transform::default()).unwrap(),
                            ),
                            (
                                "engine.sprite@1".into(),
                                serde_json::to_value(Sprite {
                                    texture: texture.clone(),
                                    ..Sprite::default()
                                })
                                .unwrap(),
                            ),
                        ]),
                    },
                )
            })
            .collect()
    };

    fn move_plain_sprites(
        world: &mut engine_core::EngineWorld,
        _: &engine_core::TickContext,
    ) -> Result<(), String> {
        for i in 0..10 {
            let id = format!("9a000000-0000-4000-8000-{i:012}");
            world.get_mut::<Transform>(&id).unwrap().translation[0] += 0.25;
        }
        Ok(())
    }
    let make_builder = || {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(FeaturesPlugin).unwrap();
        builder
            .add_system(
                SystemDescriptor::new("test.move_plain_sprites").writes("engine.transform3d@1"),
                move_plain_sprites,
            )
            .unwrap();
        builder
    };

    // 1. Plain moving sprites with full FeaturesPlugin: 0 modifiers run, all 10 take TransformPatch.
    let plain_scene = Scene {
        schema_version: 1,
        id: "99000000-0000-4000-9000-000000000011".into(),
        label: "Plain sprite horde".into(),
        entities: make_plain_entities(),
    };
    let mut plain_engine = make_builder().build(plain_scene, 7).unwrap();
    plain_engine.set_presentation_mode(PresentationMode::DirtyRows);
    plain_engine.step(InputState::default()).unwrap();
    plain_engine.step(InputState::default()).unwrap();
    let receipt = plain_engine.presentation_receipt();
    assert_eq!(receipt.rows, 10);
    assert_eq!(receipt.modifiers_run_last_step, 0);
    assert_eq!(receipt.full_rebuilt_last_step, 0);
    assert_eq!(receipt.transform_patched_last_step, 10);

    // 2. Mixed world (10 plain moving sprites + 1 SpriteAnimation): the 10 plain sprites
    // stay on TransformPatch while the animated sprite runs its modifier and matches PerTick.
    let mut mixed_entities = make_plain_entities();
    let animated_id = demo::ACTOR.to_owned();
    let mut animated_entity = demo::scene().entities.remove(&animated_id).unwrap();
    animated_entity.parent = None;
    mixed_entities.insert(animated_id, animated_entity);
    let mixed_scene = Scene {
        schema_version: 1,
        id: "99000000-0000-4000-9000-000000000012".into(),
        label: "Mixed plain + animated sprites".into(),
        entities: mixed_entities,
    };
    let mut dirty = make_builder().build(mixed_scene.clone(), 7).unwrap();
    let mut per_tick = make_builder().build(mixed_scene, 7).unwrap();
    dirty.set_presentation_mode(PresentationMode::DirtyRows);
    per_tick.set_presentation_mode(PresentationMode::PerTick);
    for _ in 0..4 {
        dirty.step(InputState::default()).unwrap();
        per_tick.step(InputState::default()).unwrap();
        assert_eq!(dirty.presentation_ref(), per_tick.presentation_ref());
    }
    let mixed_receipt = dirty.presentation_receipt();
    assert_eq!(mixed_receipt.rows, 11);
    assert_eq!(mixed_receipt.transform_patched_last_step, 10);
    assert_eq!(mixed_receipt.modifiers_run_last_step, 1);
}
